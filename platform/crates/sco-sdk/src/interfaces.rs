// SPDX-License-Identifier: GPL-3.0-only

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr;
use std::rc::Rc;

use sco_abi::{KvEntry, KvKey};
use sco_contracts::{kv, Contract, Handle, KV};

use crate::host::{input, output};
use crate::{Error, Host, Result, ResultCode, CAPABILITY_MISSING, NOT_FOUND, RETIRED};

/// The version returned by acquisition, not the version requested by the DLL.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

/// Marker for the exact major of a public interface contract.
pub trait Interface {
    const CONTRACT: &'static Contract;
}

/// Owner-bound lease. Dropping it performs no host call; the host sweeps any
/// registrations not explicitly released.
#[must_use = "explicitly release the lease when done or leave it for owner teardown"]
pub struct Lease<I: Interface> {
    owner: Handle,
    lease: Handle,
    version: Version,
    _host_lane: PhantomData<(I, Rc<()>)>,
}

impl<I: Interface> Lease<I> {
    pub fn version(&self) -> Version {
        self.version
    }

    fn check_owner(&self, host: &Host<'_>) -> Result<()> {
        if self.owner == host.owner() {
            Ok(())
        } else {
            Err(Error::new(RETIRED))
        }
    }

    unsafe fn invoke<R>(
        &self,
        host: &Host<'_>,
        ordinal: u32,
        request: &R,
        response: *mut c_void,
    ) -> Result<ResultCode> {
        self.check_owner(host)?;
        unsafe { host.invoke(self.lease, ordinal, ptr::from_ref(request).cast(), response) }
    }

    /// Dispatch a projected operation through the host. Failure includes the
    /// diagnostic copied in the same frame, before cleanup can replace it.
    ///
    /// # Safety
    /// The request and optional response must be the ABI records for this
    /// interface, acquired version and ordinal, with valid disjoint storage
    /// for the records and their spans for the duration of the call.
    pub unsafe fn call<R, T>(
        &self,
        host: &Host<'_>,
        ordinal: u32,
        request: &R,
        response: Option<&mut T>,
    ) -> Result<()> {
        let response = response.map_or(ptr::null_mut(), |out| ptr::from_mut(out).cast());
        let code = unsafe { self.invoke(host, ordinal, request, response) }?;
        host.check(code)
    }

    /// Dispatch a projected operation whose response is caller-owned bytes.
    ///
    /// # Safety
    /// The request must be the ABI record for this lease and ordinal, with
    /// valid borrowed spans that do not overlap the output. That method's
    /// response must be `sco_abi::Out`.
    pub unsafe fn read_into<'buffer, R>(
        &self,
        host: &Host<'_>,
        ordinal: u32,
        request: &R,
        buffer: &'buffer mut [u8],
    ) -> Result<&'buffer [u8]> {
        let mut out = output(buffer)?;
        let code = unsafe { self.invoke(host, ordinal, request, ptr::from_mut(&mut out).cast()) }?;
        host.read_result(code, &out, buffer)
    }

    /// Invalidate this lease and its resources; a refusal leaves cleanup to the host.
    pub fn release(self, host: &Host<'_>) -> Result<()> {
        self.check_owner(host)?;
        host.release(self.lease)
    }
}

impl Host<'_> {
    pub fn acquire<I: Interface>(&self) -> Result<Lease<I>> {
        let info = self.acquire_info(I::CONTRACT)?;
        Ok(Lease {
            owner: self.owner(),
            lease: info.lease,
            version: Version {
                major: info.major,
                minor: info.minor,
            },
            _host_lane: PhantomData,
        })
    }

    pub fn kv(&self) -> Result<Kv> {
        self.acquire::<KvInterface>().map(Kv)
    }

    /// Absence alone maps to `None`. Every other refusal preserves its result.
    pub fn optional<I: Interface>(&self) -> Result<Option<Lease<I>>> {
        match self.acquire() {
            Err(error) if error.code() == CAPABILITY_MISSING => Ok(None),
            result => result.map(Some),
        }
    }
}

struct KvInterface;

impl Interface for KvInterface {
    const CONTRACT: &'static Contract = &KV;
}

/// A private, owner-bound lease for `sco.kv`. Explicit release is fallible.
/// Dropping a token does not call the host in an unknown phase; owner teardown
/// authoritatively sweeps any registrations the extension did not release.
#[must_use = "explicitly release the lease when done or leave it for owner teardown"]
pub struct Kv(Lease<KvInterface>);

impl Kv {
    pub fn version(&self) -> Version {
        self.0.version()
    }

    pub fn set(&self, host: &Host<'_>, key: &str, value: &[u8]) -> Result<()> {
        let request = KvEntry {
            size: size_of::<KvEntry>() as u32,
            reserved: 0,
            key: input(key.as_bytes())?,
            value: input(value)?,
        };
        // SAFETY: KV SET takes a KvEntry with borrowed key/value and no response.
        unsafe { self.0.call::<_, ()>(host, kv::SET, &request, None) }
    }

    /// `None` means absent; `Some(&[])` is a stored empty value. On a short
    /// buffer `Error::required_bytes()` contains the host's required capacity.
    pub fn get_into<'buffer>(
        &self,
        host: &Host<'_>,
        key: &str,
        buffer: &'buffer mut [u8],
    ) -> Result<Option<&'buffer [u8]>> {
        let request = kv_key(key)?;
        let mut out = output(buffer)?;
        // SAFETY: KV GET takes a KvKey and a caller-owned Out record.
        let code = unsafe {
            self.0
                .invoke(host, kv::GET, &request, ptr::from_mut(&mut out).cast())
        }?;
        match code {
            NOT_FOUND => Ok(None),
            code => host.read_result(code, &out, buffer).map(Some),
        }
    }

    pub fn delete(&self, host: &Host<'_>, key: &str) -> Result<()> {
        // SAFETY: KV DELETE takes a KvKey with a borrowed key and no response.
        unsafe { self.0.call::<_, ()>(host, kv::DELETE, &kv_key(key)?, None) }
    }

    pub fn release(self, host: &Host<'_>) -> Result<()> {
        self.0.release(host)
    }
}

fn kv_key(key: &str) -> Result<KvKey> {
    Ok(KvKey {
        size: size_of::<KvKey>() as u32,
        reserved: 0,
        key: input(key.as_bytes())?,
    })
}
