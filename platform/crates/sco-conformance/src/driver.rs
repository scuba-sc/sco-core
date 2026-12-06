// SPDX-License-Identifier: GPL-3.0-only
//! Typed cases use the checked ABI table for consumer operations. Host actions do not
//! participate in the oracle and can be supplied by a separate composition crate.

use std::ffi::c_void;
use std::fmt::Debug;
use std::mem::size_of;
use std::ptr;

use sco_abi::{Bytes, HostApi, InterfaceRequest, LeaseInfo};
use sco_contracts::{Contract, Handle, ResultCode, OK};

pub type HostResult<T = ()> = Result<T, String>;

/// Controls for one fresh conformance host with a live publication. Acquisition, release,
/// method calls and diagnostics are deliberately absent: cases exercise the public ABI.
///
/// # Safety
/// `host_table` must supply the checked base ABI table. The implementation must keep all
/// owning state and provider backing valid until retirement; `turn` runs the supplied action
/// once on the host lane before it returns success. Returned owner handles are opaque.
pub unsafe trait Host {
    fn host_table(&self) -> &'static HostApi;
    fn turn<T>(&self, action: impl FnOnce() -> T) -> HostResult<T>;
    fn owner(&mut self, id: &str, grants: &[&str]) -> HostResult<Handle>;
    fn withdraw(&self) -> HostResult;
    fn tick(&self) -> HostResult;
    fn retire(&mut self, owner: Handle) -> HostResult;
    fn deny_method(&self, owner: Handle, contract: &'static Contract, ordinal: u32) -> HostResult;
    /// Live lease and resource counts, in that order.
    fn live_counts(&self, owner: Handle) -> (usize, usize);
    fn disposed_resources(&self, owner: Handle) -> usize;
    fn finish(&mut self) -> HostResult;
}

pub(super) type Check<T = ()> = HostResult<T>;

pub(super) fn equal<T: PartialEq + Debug>(where_: &str, actual: T, expected: T) -> Check {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{where_}: expected {expected:?}, got {actual:?}"))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Client {
    pub owner: Handle,
    pub lease: Handle,
}

pub(super) struct Rig<H> {
    pub host: H,
    contract: &'static Contract,
}

impl<H: Host> Rig<H> {
    pub fn owner(&mut self, id: &str, grants: &[&str]) -> Check<Handle> {
        self.host.owner(id, grants)
    }

    pub fn acquire(&self, owner: Handle, expected: ResultCode) -> Check<Client> {
        let req = InterfaceRequest {
            size: size_of::<InterfaceRequest>() as u32,
            major: self.contract.major,
            min_minor: self.contract.minor,
            id: Bytes::new(self.contract.id.as_bytes()),
        };
        let mut res = LeaseInfo {
            size: size_of::<LeaseInfo>() as u32,
            major: 0xee,
            minor: 0xff,
            lease: 0,
        };
        let acquire = self
            .host
            .host_table()
            .interface_acquire
            .ok_or("missing interface_acquire")?;
        let code = self
            .host
            .turn(|| unsafe { acquire(owner, &req, &mut res) })?;
        equal("interface_acquire", code, expected)?;
        if code == OK {
            equal(
                "negotiated interface",
                (res.major, res.minor),
                (self.contract.major, self.contract.minor),
            )?;
            if res.lease == 0 {
                return Err("successful acquisition returned a null lease".into());
            }
        } else {
            equal(
                "failed acquire output",
                (res.lease, res.major, res.minor),
                (0, 0xee, 0xff),
            )?;
        }
        Ok(Client {
            owner,
            lease: res.lease,
        })
    }

    pub fn client(&mut self, id: &str) -> Check<Client> {
        let owner = self.owner(id, &[self.contract.id])?;
        self.acquire(owner, OK)
    }

    // The caller must supply live backing allocations for both raw ABI records.
    pub unsafe fn raw(
        &self,
        c: Client,
        ordinal: u32,
        req: *const c_void,
        res: *mut c_void,
    ) -> Check<ResultCode> {
        let call = self
            .host
            .host_table()
            .interface_call
            .ok_or("missing interface_call")?;
        self.host
            .turn(|| unsafe { call(c.owner, c.lease, ordinal, req, res) })
    }

    pub fn release(&self, c: Client) -> Check {
        let release = self
            .host
            .host_table()
            .interface_release
            .ok_or("missing interface_release")?;
        let code = self.host.turn(|| unsafe { release(c.owner, c.lease) })?;
        equal("interface_release", code, OK)
    }
}

pub(super) fn run<H: Host, T>(
    host: Check<H>,
    contract: &'static Contract,
    case: impl FnOnce(&mut Rig<H>) -> Check<T>,
) -> Check<T> {
    let mut rig = Rig {
        host: host?,
        contract,
    };
    let result = case(&mut rig);
    match (result, rig.host.finish()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(fail), Ok(())) => Err(fail),
        (Ok(_), Err(clean)) => Err(format!("teardown: {clean}")),
        (Err(fail), Err(clean)) => Err(format!("{fail}; teardown: {clean}")),
    }
}

pub(super) fn input<T>(value: &T) -> *const c_void {
    ptr::from_ref(value).cast()
}

pub(super) fn output<T>(value: &mut T) -> *mut c_void {
    ptr::from_mut(value).cast()
}
