// SPDX-License-Identifier: GPL-3.0-only
//! Session-local, package-scoped `sco.kv` provider.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, RwLock};

use sco_abi::{self as abi, Bytes, KvEntry, KvKey, Out, ProviderDesc, ProviderMethod};
use sco_contracts::{
    kv, Contract, Handle, ResultCode, BAD_ARGUMENT, EXTENSION_FAILED, FAILED, KV, LIMIT_EXCEEDED,
    NOT_FOUND, OK, RETIRED,
};
use sco_provider_api::{BuiltinProvider, ProviderHost};

const MAX_KEY: usize = 255;
const MAX_VALUE: usize = 1 << 20;
const MAX_KEYS: usize = 4096;
const MAX_NAMESPACE: usize = 16 << 20;

/// A selected store can outlive a particular publication. Clones refer to the same store;
/// constructing another default store starts with independently empty namespaces.
#[derive(Clone, Default)]
pub struct KvStore(Arc<RwLock<HashMap<Arc<str>, Namespace>>>);

#[derive(Default)]
struct Namespace {
    values: HashMap<Vec<u8>, Vec<u8>>,
    bytes: usize,
}

fn copy_bytes(bytes: &[u8]) -> Result<Vec<u8>, ResultCode> {
    let mut owned = Vec::new();
    owned
        .try_reserve_exact(bytes.len())
        .map_err(|_| LIMIT_EXCEEDED)?;
    owned.extend_from_slice(bytes);
    Ok(owned)
}

impl Namespace {
    fn set(&mut self, key: &[u8], value: &[u8]) -> Result<(), ResultCode> {
        if let Some(old) = self.values.get_mut(key) {
            let total = self.bytes - old.len() + value.len();
            if total > MAX_NAMESPACE {
                return Err(LIMIT_EXCEEDED);
            }
            old.try_reserve_exact(value.len().saturating_sub(old.len()))
                .map_err(|_| LIMIT_EXCEEDED)?;
            old.clear();
            old.extend_from_slice(value);
            self.bytes = total;
        } else {
            let total = self.bytes + key.len() + value.len();
            if self.values.len() >= MAX_KEYS || total > MAX_NAMESPACE {
                return Err(LIMIT_EXCEEDED);
            }
            self.values.try_reserve(1).map_err(|_| LIMIT_EXCEEDED)?;
            self.values.insert(copy_bytes(key)?, copy_bytes(value)?);
            self.bytes = total;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Kv {
    store: KvStore,
    host: Option<ProviderHost>,
}

impl Kv {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_store(store: KvStore) -> Self {
        Self { store, host: None }
    }

    pub fn store(&self) -> KvStore {
        self.store.clone()
    }

    fn run(&self, owner: Handle, command: Command<'_>) -> Result<(), ResultCode> {
        // The provider frame, never the request body, supplies the consumer instance.
        let id = self
            .host
            .as_ref()
            .and_then(|host| host.consumer_id(owner))
            .ok_or(RETIRED)?;
        match command {
            Command::Get(key, out) => {
                let namespaces = self.store.0.read().map_err(|_| FAILED)?;
                let value = namespaces
                    .get(&id)
                    .and_then(|ns| ns.values.get(key))
                    .ok_or(NOT_FOUND)?;
                // SAFETY: decode validated the output; the read guard pins the complete value.
                unsafe { abi::copy_out(out, value) }
            }
            Command::Set(key, value) => {
                let mut namespaces = self.store.0.write().map_err(|_| FAILED)?;
                if let Some(ns) = namespaces.get_mut(&id) {
                    return ns.set(key, value);
                }
                namespaces.try_reserve(1).map_err(|_| LIMIT_EXCEEDED)?;
                let mut ns = Namespace::default();
                ns.set(key, value)?;
                namespaces.insert(id, ns);
                Ok(())
            }
            Command::Delete(key) => {
                let mut namespaces = self.store.0.write().map_err(|_| FAILED)?;
                let ns = namespaces.get_mut(&id).ok_or(NOT_FOUND)?;
                let old = ns.values.remove(key).ok_or(NOT_FOUND)?;
                ns.bytes -= key.len() + old.len();
                if ns.values.is_empty() {
                    namespaces.remove(&id);
                }
                Ok(())
            }
        }
    }
}

static METHODS: [ProviderMethod; 3] = [
    ProviderMethod::from_method(&KV.methods[0]),
    ProviderMethod::from_method(&KV.methods[1]),
    ProviderMethod::from_method(&KV.methods[2]),
];

// SAFETY: metadata is static. The host keeps the described box alive and unmoved until
// withdrawal completes. ANY callbacks take shared references and synchronize their store.
unsafe impl BuiltinProvider for Kv {
    fn id(&self) -> &'static str {
        "standard-kv"
    }

    fn contract(&self) -> &'static Contract {
        &KV
    }

    fn descriptor(&mut self, host: &ProviderHost) -> ProviderDesc {
        self.host = Some(host.clone());
        ProviderDesc {
            size: size_of::<ProviderDesc>() as u32,
            major: KV.major,
            minor: KV.minor,
            id: Bytes::new(KV.id.as_bytes()),
            methods: METHODS.as_ptr(),
            method_count: METHODS.len() as u32,
            method_stride: size_of::<ProviderMethod>() as u32,
            ctx: std::ptr::from_mut(self).cast(),
            invoke: Some(invoke),
            drop_resource: None,
        }
    }
}

enum Command<'a> {
    Get(&'a [u8], *mut Out),
    Set(&'a [u8], &'a [u8]),
    Delete(&'a [u8]),
}

unsafe fn record<'a, T>(raw: *const c_void) -> Result<&'a T, ResultCode> {
    if !unsafe { abi::has_prefix(raw, size_of::<T>() as u32, align_of::<T>()) } {
        return Err(BAD_ARGUMENT);
    }
    // SAFETY: caller supplied a live input with the checked extent and native alignment.
    Ok(unsafe { &*raw.cast::<T>() })
}

unsafe fn key(span: &Bytes) -> Result<&[u8], ResultCode> {
    let bytes = unsafe { abi::read_bytes(span, MAX_KEY) }?;
    if bytes.is_empty() || bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
        return Err(BAD_ARGUMENT);
    }
    Ok(bytes)
}

unsafe fn decode<'a>(
    ordinal: u32,
    req: *const c_void,
    res: *mut c_void,
) -> Result<Command<'a>, ResultCode> {
    match ordinal {
        kv::GET | kv::DELETE => {
            let req: &KvKey = unsafe { record(req) }?;
            if req.reserved != 0 {
                return Err(BAD_ARGUMENT);
            }
            let key = unsafe { key(&req.key) }?;
            if ordinal == kv::GET {
                unsafe { abi::validate_out(res.cast()) }?;
                Ok(Command::Get(key, res.cast()))
            } else if res.is_null() {
                Ok(Command::Delete(key))
            } else {
                Err(BAD_ARGUMENT)
            }
        }
        kv::SET if res.is_null() => {
            let req: &KvEntry = unsafe { record(req) }?;
            if req.reserved != 0 {
                return Err(BAD_ARGUMENT);
            }
            Ok(Command::Set(unsafe { key(&req.key) }?, unsafe {
                abi::read_bytes(&req.value, MAX_VALUE)
            }?))
        }
        _ => Err(BAD_ARGUMENT),
    }
}

unsafe extern "C" fn invoke(
    _provider: Handle,
    ctx: *mut c_void,
    consumer: Handle,
    ordinal: u32,
    req: *const c_void,
    res: *mut c_void,
) -> ResultCode {
    // SAFETY: only the publication's own ctx is admitted; input borrows end before return.
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        (&*ctx.cast::<Kv>()).run(consumer, decode(ordinal, req, res)?)
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(code)) => code,
        Err(payload) => {
            // Unknown panic payloads may panic again in Drop. Never unwind across ABI 2.
            std::mem::forget(payload);
            EXTENSION_FAILED
        }
    }
}
