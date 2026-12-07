// SPDX-License-Identifier: GPL-3.0-only
//! Snapshot audit: summarize row counts, distinguish repeated keys, and check one watched key.
#![no_std]

extern crate alloc;

#[path = "../src/guest_runtime.rs"]
mod guest_runtime;

use alloc::{collections::BTreeSet, format, string::String};
use core::cell::RefCell;

wit_bindgen::generate!({
    world: "sco:plugin/plugin@1.0.0",
    with: {
        "game:inventory/read@2.0.0": generate,
        "sco:plugin/output@1.0.0": generate,
    },
});

use game::inventory::read::{Container, open};
use sco::plugin::output::emit;

const BAD_ARGUMENT: u32 = 5;
const CLOSED: u32 = 13;

struct Audit {
    snapshot: Container,
    container: String,
    watch: String,
}

struct Instance(RefCell<Option<Audit>>);
// SAFETY: the target has unshared linear memory and the host never reenters a store.
unsafe impl Sync for Instance {}
static AUDIT: Instance = Instance(RefCell::new(None));

struct InventoryAudit;

impl Guest for InventoryAudit {
    fn activate(settings: alloc::vec::Vec<(String, String)>) -> Result<(), u32> {
        let (mut container, mut watch) = (None, None);
        for (name, value) in settings {
            let slot = match name.as_str() {
                "container" => &mut container,
                "watch" => &mut watch,
                _ => return Err(BAD_ARGUMENT),
            };
            if slot.replace(value).is_some() {
                return Err(BAD_ARGUMENT);
            }
        }
        let container = container.ok_or(BAD_ARGUMENT)?;
        let watch = watch
            .filter(|key: &String| (1..=256).contains(&key.len()) && !key.contains('\0'))
            .ok_or(BAD_ARGUMENT)?;
        let mut current = AUDIT.0.borrow_mut();
        if current.is_some() {
            return Err(CLOSED);
        }
        let snapshot = open(&container).map_err(|failure| failure.code)?;
        *current = Some(Audit {
            snapshot,
            container,
            watch,
        });
        Ok(())
    }

    fn ready() -> Result<(), u32> {
        let Audit {
            snapshot,
            container,
            watch,
        } = AUDIT.0.take().ok_or(CLOSED)?;
        let rows = snapshot.count().map_err(|failure| failure.code)?;
        let mut distinct = BTreeSet::new();
        let mut matches = 0;
        for index in 0..rows {
            let item = snapshot.read(index).map_err(|failure| failure.code)?;
            matches += u32::from(item == watch);
            distinct.insert(item);
        }
        snapshot.close().map_err(|failure| failure.code)?;
        let distinct = distinct.len();
        let repeated = rows as usize - distinct;
        // Escape control characters in operator-supplied keys; these are catalogue rows, not quantities.
        emit(&format!(
            "Inventory audit {container:?}: {rows} rows, {distinct} distinct keys, {repeated} repeated rows; matches for {watch:?}: {matches}"
        ))
    }
}

export!(InventoryAudit);
