// SPDX-License-Identifier: GPL-3.0-only
use core::ffi::c_void;

use sco_abi::{Bytes, InterfaceCallFn, InterfaceRequest, LeaseInfo};
use sco_contracts::{Contract, Handle, ResultCode, OK};
use sco_kernel::Kernel;

#[derive(Debug)]
pub struct AcquireError(pub ResultCode, &'static str);

impl core::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} acquisition returned {}", self.1, self.0)
    }
}
impl core::error::Error for AcquireError {}

pub(super) struct Lease {
    owner: Handle,
    lease: Handle,
    dispatch: InterfaceCallFn,
}

impl Lease {
    pub(super) fn acquire(
        kernel: &Kernel,
        owner: Handle,
        contract: &Contract,
    ) -> Result<Self, AcquireError> {
        let table = kernel.host_table();
        let acquire = table.interface_acquire.expect("complete base table");
        let request = InterfaceRequest {
            size: size_of::<InterfaceRequest>() as u32,
            major: contract.major,
            min_minor: contract.minor,
            id: Bytes::new(contract.id.as_bytes()),
        };
        let mut info = LeaseInfo {
            size: size_of::<LeaseInfo>() as u32,
            major: 0,
            minor: 0,
            lease: 0,
        };
        // SAFETY: host-owned owner and exact, initialized ABI input and output extents.
        let code = unsafe { acquire(owner, &request, &mut info) };
        if code != OK {
            return Err(AcquireError(code, contract.id));
        }
        Ok(Self {
            owner,
            lease: info.lease,
            dispatch: table.interface_call.expect("complete base table"),
        })
    }

    pub(super) fn owner(&self) -> Handle {
        self.owner
    }

    // SAFETY: callers supply live records with the declared extent or the declared null.
    pub(super) unsafe fn call(
        &self,
        ordinal: u32,
        req: *const c_void,
        out: *mut c_void,
    ) -> ResultCode {
        unsafe { (self.dispatch)(self.owner, self.lease, ordinal, req, out) }
    }
}
