// SPDX-License-Identifier: GPL-3.0-only

//! The fixture's game contract projection. No provider code is linked into the extension.

use std::borrow::Borrow;

use sco_sdk::abi::{Bytes, Handle, InventoryContainer, InventoryCountResult, InventoryIndex, InventoryOpenRequest, MAX_BYTES};
use sco_sdk::contracts::{inventory, Contract, INVENTORY};
use sco_sdk::{Error, Host, Interface, Lease, Result, BAD_ARGUMENT};

pub(super) struct Inventory;

impl Interface for Inventory {
    const CONTRACT: &'static Contract = &INVENTORY;
}

/// An opaque snapshot whose lease can be borrowed for one callback or owned across callbacks.
/// Drop never calls the host.
#[must_use = "explicitly close the snapshot or leave it for host cleanup"]
pub(super) struct Snapshot<L> {
    lease: L,
    token: Handle,
}

impl<L: Borrow<Lease<Inventory>>> Snapshot<L> {
    pub(super) fn open(lease: L, host: &Host<'_>, key: &str) -> Result<Self> {
        if key.len() > MAX_BYTES {
            return Err(Error::from_code(BAD_ARGUMENT));
        }
        let request = InventoryOpenRequest {
            size: size_of::<InventoryOpenRequest>() as u32,
            reserved: 0,
            key: Bytes::new(key.as_bytes()),
        };
        let mut response = Self::container(0);
        // SAFETY: INVENTORY OPEN takes these sized, disjoint records and a live key span.
        unsafe { lease.borrow().call(host, inventory::OPEN, &request, Some(&mut response)) }?;
        if response.container == 0 {
            return Err(Error::from_code(BAD_ARGUMENT));
        }
        Ok(Self { lease, token: response.container })
    }

    fn container(container: Handle) -> InventoryContainer {
        InventoryContainer { size: size_of::<InventoryContainer>() as u32, reserved: 0, container }
    }

    pub(super) fn count(&self, host: &Host<'_>) -> Result<u32> {
        let mut response = InventoryCountResult { size: size_of::<InventoryCountResult>() as u32, count: 0 };
        // SAFETY: INVENTORY COUNT takes a container request and a separate count result.
        unsafe { self.lease.borrow().call(host, inventory::COUNT, &Self::container(self.token), Some(&mut response)) }?;
        Ok(response.count)
    }

    pub(super) fn read_into<'buffer>(&self, host: &Host<'_>, index: u32, buffer: &'buffer mut [u8]) -> Result<&'buffer str> {
        let request = InventoryIndex { size: size_of::<InventoryIndex>() as u32, index, container: self.token };
        // SAFETY: INVENTORY READ takes an InventoryIndex and a separate caller-owned output span.
        let bytes = unsafe { self.lease.borrow().read_into(host, inventory::READ, &request, buffer) }?;
        if bytes.is_empty() || bytes.len() > 256 || bytes.contains(&0) {
            return Err(Error::from_code(BAD_ARGUMENT));
        }
        std::str::from_utf8(bytes).map_err(|_| Error::from_code(BAD_ARGUMENT))
    }

    pub(super) fn close(&mut self, host: &Host<'_>) -> Result<()> {
        // SAFETY: INVENTORY CLOSE takes a container request with no response. Later uses of
        // the same handle observe the host's stale-handle refusal instead of hiding it.
        unsafe { self.lease.borrow().call::<_, ()>(host, inventory::CLOSE, &Self::container(self.token), None) }
    }
}
