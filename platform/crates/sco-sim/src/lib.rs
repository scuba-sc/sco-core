// SPDX-License-Identifier: GPL-3.0-only
//! Synthetic `game.inventory.read` providers; neither requires a game or a process clock.

use std::borrow::Cow;
use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Arc;

use sco_abi::{
    self as abi, Bytes, HostApi, InventoryContainer, InventoryCountResult, InventoryIndex,
    InventoryOpenRequest, ProviderDesc, ProviderMethod,
};
use sco_contracts::{
    inventory, Contract, Handle, ResultCode, BAD_ARGUMENT, EXTENSION_FAILED, INVENTORY, NOT_FOUND,
    OK, VERSION_INCOMPATIBLE,
};
use sco_provider_api::{BuiltinProvider, ProviderHost};
use sha2::{Digest, Sha256};

pub const COMPARISON_SEED: u64 = 290;
pub const SECOND_SEED: u64 = 9_007_199_254_740_993;
pub const FIXTURE_ID: &str = "inventory-fixed-v1";
pub const RECIPE_ID: &str = "inventory-splitmix64-v1";

const CONTAINER: u32 = 1;
const FIXTURE: [(&str, &[&str]); 2] = [("empty", &[]), ("starter", &["amber", "flint"])];
const WORDS: [&str; 8] = [
    "amber", "birch", "cinder", "drift", "flint", "glass", "moss", "silt",
];

type Snapshot = Cow<'static, [&'static str]>;
type Container = (&'static str, Arc<Snapshot>);

/// All arithmetic is unsigned 64-bit, modulo 2^64. SplitMix64 advances before each draw.
/// The first draw's top two bits select 2..=5 starter rows. Each following draw's top
/// three bits select one word from WORDS, in order, with replacement. Empty has no draws.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

pub struct Inventory {
    seed: Option<u64>,
    containers: [Container; 2],
    host: Option<&'static HostApi>,
}

impl Inventory {
    #[must_use]
    pub fn fixture() -> Self {
        Self::new(
            None,
            FIXTURE.map(|(name, rows)| (name, Arc::new(Cow::Borrowed(rows)))),
        )
    }

    #[must_use]
    pub fn seeded(seed: u64) -> Self {
        let mut rng = SplitMix64(seed);
        let n = 2 + (rng.next() >> 62);
        let rows = (0..n).map(|_| WORDS[(rng.next() >> 61) as usize]).collect();
        Self::new(
            Some(seed),
            [
                ("empty", Arc::new(Cow::Borrowed(&[]))),
                ("starter", Arc::new(Cow::Owned(rows))),
            ],
        )
    }

    fn new(seed: Option<u64>, containers: [Container; 2]) -> Self {
        Self {
            seed,
            containers,
            host: None,
        }
    }

    pub fn seed(&self) -> Option<u64> {
        self.seed
    }

    pub fn recipe_id(&self) -> &'static str {
        if self.seed.is_some() {
            RECIPE_ID
        } else {
            FIXTURE_ID
        }
    }

    /// SHA-256 of the canonical public initial contents: containers in key order, each
    /// as key, LE u32 row count, then rows in snapshot order. Strings are LE u32 byte
    /// length plus UTF-8 bytes. The provider and seed are separate evidence coordinates.
    pub fn initial_state_digest(&self) -> String {
        fn text(hash: &mut Sha256, s: &str) {
            hash.update((s.len() as u32).to_le_bytes());
            hash.update(s.as_bytes());
        }
        let mut hash = Sha256::new();
        for (key, rows) in &self.containers {
            text(&mut hash, key);
            hash.update((rows.len() as u32).to_le_bytes());
            for row in rows.iter() {
                text(&mut hash, row);
            }
        }
        format!("{:x}", hash.finalize())
    }

    fn host(&self) -> &HostApi {
        self.host.expect("host bound before publication")
    }

    fn open(&self, provider: Handle, key: &str) -> Result<Handle, ResultCode> {
        let (_, snapshot) = self
            .containers
            .iter()
            .find(|(name, _)| *name == key)
            .ok_or(NOT_FOUND)?;
        let create = self.host().resource_create.ok_or(VERSION_INCOMPATIBLE)?;
        // Each open lends the host one strong reference. Sharing an immutable snapshot
        // does not share its handles: only the registry mints them, charges the contract's
        // live quota against the admitted owner/publication, and pins them on access.
        let raw = Arc::into_raw(Arc::clone(snapshot));
        let cookie = raw.expose_provenance() as u64;
        let mut handle = 0;
        let code = unsafe { create(provider, CONTAINER, cookie, &mut handle) };
        if code != OK {
            // Refusal transfers no ownership. No host disposer will run for this cookie.
            unsafe { drop(Arc::from_raw(raw)) };
            return Err(code);
        }
        Ok(handle)
    }

    fn with_snapshot<T>(
        &self,
        provider: Handle,
        handle: Handle,
        f: impl FnOnce(&Snapshot) -> Result<T, ResultCode>,
    ) -> Result<T, ResultCode> {
        let get = self.host().resource_get.ok_or(VERSION_INCOMPATIBLE)?;
        let mut cookie = 0;
        let code = unsafe { get(provider, CONTAINER, handle, &mut cookie) };
        if code != OK {
            return Err(code);
        }
        // SAFETY: only this publication creates cookies of type CONTAINER, and the host
        // pins this exact resource through return from the invoking provider frame.
        f(unsafe { &*ptr::with_exposed_provenance::<Snapshot>(cookie as usize) })
    }

    unsafe fn dispatch(
        &self,
        provider: Handle,
        ordinal: u32,
        req: *const c_void,
        res: *mut c_void,
    ) -> Result<(), ResultCode> {
        match ordinal {
            inventory::OPEN => {
                let req = unsafe { &*record::<InventoryOpenRequest>(req)? };
                let out = unsafe { record::<InventoryContainer>(res)? }.cast_mut();
                if req.reserved != 0 {
                    return Err(BAD_ARGUMENT);
                }
                let bytes = unsafe { abi::read_bytes(&req.key, 127) }?;
                let key = std::str::from_utf8(bytes).map_err(|_| BAD_ARGUMENT)?;
                if key.is_empty() || bytes.contains(&0) {
                    return Err(BAD_ARGUMENT);
                }
                // Validate all input and output before committing a child to the host.
                // Pure output fields need not be initialized: write only the defined result.
                let handle = self.open(provider, key)?;
                unsafe { (&raw mut (*out).container).write(handle) };
                Ok(())
            }
            inventory::COUNT => {
                let req = unsafe { &*record::<InventoryContainer>(req)? };
                let out = unsafe { record::<InventoryCountResult>(res)? }.cast_mut();
                if req.reserved != 0 {
                    return Err(BAD_ARGUMENT);
                }
                let count =
                    self.with_snapshot(provider, req.container, |rows| Ok(rows.len() as u32))?;
                unsafe { (&raw mut (*out).count).write(count) };
                Ok(())
            }
            inventory::READ => {
                let req = unsafe { &*record::<InventoryIndex>(req)? };
                let out = res.cast();
                unsafe { abi::validate_out(out) }?;
                self.with_snapshot(provider, req.container, |rows| {
                    let item = rows.get(req.index as usize).ok_or(NOT_FOUND)?;
                    unsafe { abi::copy_out(out, item.as_bytes()) }
                })
            }
            inventory::CLOSE if res.is_null() => {
                let req = unsafe { &*record::<InventoryContainer>(req)? };
                if req.reserved != 0 {
                    return Err(BAD_ARGUMENT);
                }
                let close = self.host().resource_close.ok_or(VERSION_INCOMPATIBLE)?;
                match unsafe { close(provider, CONTAINER, req.container) } {
                    OK => Ok(()),
                    code => Err(code),
                }
            }
            _ => Err(BAD_ARGUMENT),
        }
    }
}

unsafe fn record<T>(raw: *const c_void) -> Result<*const T, ResultCode> {
    if unsafe { abi::has_prefix(raw, size_of::<T>() as u32, align_of::<T>()) } {
        Ok(raw.cast())
    } else {
        Err(BAD_ARGUMENT)
    }
}

static METHODS: [ProviderMethod; 4] = [
    ProviderMethod::from_method(&INVENTORY.methods[0]),
    ProviderMethod::from_method(&INVENTORY.methods[1]),
    ProviderMethod::from_method(&INVENTORY.methods[2]),
    ProviderMethod::from_method(&INVENTORY.methods[3]),
];

// SAFETY: immutable static method metadata, boxed ctx retained by the caller until
// verified retirement. Cookies hold their own Arc references until host-directed disposal.
unsafe impl BuiltinProvider for Inventory {
    fn id(&self) -> &'static str {
        if self.seed.is_some() {
            "sim-seeded"
        } else {
            "sim-fixture"
        }
    }

    fn contract(&self) -> &'static Contract {
        &INVENTORY
    }

    fn descriptor(&mut self, host: &ProviderHost) -> ProviderDesc {
        self.host = Some(host.host_table());
        ProviderDesc {
            size: size_of::<ProviderDesc>() as u32,
            major: INVENTORY.major,
            minor: INVENTORY.minor,
            id: Bytes::new(INVENTORY.id.as_bytes()),
            methods: METHODS.as_ptr(),
            method_count: METHODS.len() as u32,
            method_stride: size_of::<ProviderMethod>() as u32,
            ctx: ptr::from_mut(self).cast(),
            invoke: Some(invoke),
            drop_resource: Some(drop_resource),
        }
    }
}

fn guarded(f: impl FnOnce() -> Result<(), ResultCode>) -> ResultCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => OK,
        Ok(Err(code)) => code,
        Err(payload) => {
            // An unrecognized panic payload may itself unwind in Drop.
            std::mem::forget(payload);
            EXTENSION_FAILED
        }
    }
}

unsafe extern "C" fn invoke(
    provider: Handle,
    ctx: *mut c_void,
    _consumer: Handle,
    ordinal: u32,
    req: *const c_void,
    res: *mut c_void,
) -> ResultCode {
    guarded(|| unsafe { (&*ctx.cast::<Inventory>()).dispatch(provider, ordinal, req, res) })
}

unsafe extern "C" fn drop_resource(
    _provider: Handle,
    _ctx: *mut c_void,
    _consumer: Handle,
    resource_type: u32,
    cookie: u64,
) -> ResultCode {
    guarded(|| {
        if resource_type != CONTAINER || cookie == 0 {
            return Err(BAD_ARGUMENT);
        }
        // SAFETY: the host sends the original cookie once, after its last pin has left.
        unsafe {
            drop(Arc::from_raw(ptr::with_exposed_provenance::<Snapshot>(
                cookie as usize,
            )))
        };
        Ok(())
    })
}
