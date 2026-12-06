// SPDX-License-Identifier: GPL-3.0-only
//! Canonical-ABI lifting/lowering is generated; domain dispatch is the ordinary native table.

use std::mem::size_of;
use std::ptr;

use sco_abi::{
    Bytes, InterfaceCallFn, InterfaceRequest, InventoryContainer, InventoryCountResult,
    InventoryIndex, InventoryOpenRequest, LeaseInfo, Out,
};
use sco_contracts::{
    inventory, Handle, ResultCode, BAD_ARGUMENT, FAILED, INVENTORY, LIMIT_EXCEEDED, OK, RETIRED,
};
use sco_kernel::Kernel;
use wasmtime::component::Resource;

use crate::game::inventory::read::{Failure, Host, HostContainer};
use crate::State;

type Outcome<T> = Result<T, Failure>;
type Import<T> = wasmtime::Result<Outcome<T>>;

fn failure(code: ResultCode) -> Failure {
    // The numeric result is the contract. Diagnostic text is optional and never a discriminator.
    Failure {
        code,
        message: String::new(),
    }
}

fn result(code: ResultCode) -> Outcome<()> {
    match code {
        OK => Ok(()),
        _ => Err(failure(code)),
    }
}

// The guest sees only a store-local WIT reference, never this token or the scope in Route.
pub struct Backing {
    token: Handle,
    closed: bool,
}

#[derive(Debug)]
pub struct AcquireError(pub ResultCode);

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} acquisition returned {}", INVENTORY.id, self.0)
    }
}
impl std::error::Error for AcquireError {}

pub(super) struct Route {
    owner: Handle,
    lease: Handle,
    dispatch: InterfaceCallFn,
}

impl Route {
    pub fn acquire(kernel: &Kernel, owner: Handle) -> Result<Self, AcquireError> {
        let table = kernel.host_table();
        let acquire = table.interface_acquire.expect("complete base table");
        let request = InterfaceRequest {
            size: size_of::<InterfaceRequest>() as u32,
            major: INVENTORY.major,
            min_minor: INVENTORY.minor,
            id: Bytes::new(INVENTORY.id.as_bytes()),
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
            return Err(AcquireError(code));
        }
        Ok(Self {
            owner,
            lease: info.lease,
            dispatch: table.interface_call.expect("complete base table"),
        })
    }

    fn open(&self, key: &str) -> Outcome<Handle> {
        let req = InventoryOpenRequest {
            size: size_of::<InventoryOpenRequest>() as u32,
            reserved: 0,
            key: Bytes::new(key.as_bytes()),
        };
        let mut out = container(0);
        // SAFETY: the matching records and borrowed UTF-8 bytes live for the entire call.
        result(unsafe {
            (self.dispatch)(
                self.owner,
                self.lease,
                inventory::OPEN,
                (&raw const req).cast(),
                (&raw mut out).cast(),
            )
        })?;
        Ok(out.container)
    }

    fn count(&self, token: Handle) -> Outcome<u32> {
        let req = container(token);
        let mut out = InventoryCountResult {
            size: size_of::<InventoryCountResult>() as u32,
            count: 0,
        };
        // SAFETY: COUNT's records have the actual native extents; no guest pointer crosses this call.
        result(unsafe {
            (self.dispatch)(
                self.owner,
                self.lease,
                inventory::COUNT,
                (&raw const req).cast(),
                (&raw mut out).cast(),
            )
        })?;
        Ok(out.count)
    }

    fn read(&self, token: Handle, index: u32) -> Outcome<String> {
        let req = InventoryIndex {
            size: size_of::<InventoryIndex>() as u32,
            index,
            container: token,
        };
        let mut bytes = [0; 256];
        let mut out = Out::new(&mut bytes);
        // SAFETY: index and bounded caller-owned output follow the inventory READ contract.
        result(unsafe {
            (self.dispatch)(
                self.owner,
                self.lease,
                inventory::READ,
                (&raw const req).cast(),
                (&raw mut out).cast(),
            )
        })?;
        let row = bytes
            .get(..out.len as usize)
            .filter(|row| !row.is_empty() && !row.contains(&0))
            .ok_or_else(|| failure(FAILED))?;
        std::str::from_utf8(row)
            .map(str::to_owned)
            .map_err(|_| failure(FAILED))
    }

    fn close(&self, token: Handle) -> Outcome<()> {
        let req = container(token);
        // SAFETY: CLOSE takes this complete record and no output.
        result(unsafe {
            (self.dispatch)(
                self.owner,
                self.lease,
                inventory::CLOSE,
                (&raw const req).cast(),
                ptr::null_mut(),
            )
        })
    }
}

fn container(token: Handle) -> InventoryContainer {
    InventoryContainer {
        size: size_of::<InventoryContainer>() as u32,
        reserved: 0,
        container: token,
    }
}

impl Host for State {
    fn open(&mut self, key: String) -> Import<Resource<Backing>> {
        // Wasmtime validated Unicode; the provider checks the native byte and NUL rules on the
        // same checked dispatch as native. Bytes::new encodes oversized lengths as invalid.
        let token = match self.route.open(&key) {
            Ok(t) => t,
            Err(f) => return Ok(Err(f)),
        };
        if token == 0 {
            return Ok(Err(failure(BAD_ARGUMENT)));
        }
        match self.table.push(Backing {
            token,
            closed: false,
        }) {
            Ok(wrapper) => Ok(Ok(wrapper)),
            Err(_) => {
                self.route
                    .close(token)
                    .map_err(|f| wasmtime::format_err!("undo unpublished container: {}", f.code))?;
                Ok(Err(failure(LIMIT_EXCEEDED)))
            }
        }
    }
}

impl HostContainer for State {
    fn count(&mut self, wrapper: Resource<Backing>) -> Import<u32> {
        Ok(self.route.count(self.table.get(&wrapper)?.token))
    }
    fn read(&mut self, wrapper: Resource<Backing>, index: u32) -> Import<String> {
        Ok(self.route.read(self.table.get(&wrapper)?.token, index))
    }
    fn close(&mut self, wrapper: Resource<Backing>) -> Import<()> {
        let entry = self.table.get_mut(&wrapper)?;
        let result = self.route.close(entry.token);
        if result.is_ok() {
            entry.closed = true;
        }
        Ok(result)
    }
    fn drop(&mut self, wrapper: Resource<Backing>) -> wasmtime::Result<()> {
        let entry = self.table.delete(wrapper)?;
        if entry.closed {
            return Ok(());
        }
        match self.route.close(entry.token) {
            Ok(()) | Err(Failure { code: RETIRED, .. }) => Ok(()),
            // A refused disposer is not a successful release. Fail the entry so owner teardown
            // sweeps the remaining native obligation without requiring guest cooperation.
            Err(f) => wasmtime::bail!("drop inventory container returned {}", f.code),
        }
    }
}
