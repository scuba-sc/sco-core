// SPDX-License-Identifier: GPL-3.0-only
//! Qualification only: abandon one real snapshot, then trap or exhaust the guest entry budget.
#![no_std]

extern crate alloc;

#[path = "../src/guest_runtime.rs"]
mod guest_runtime;

use alloc::{string::String, vec::Vec};
use core::{cell::Cell, hint::black_box, mem};

wit_bindgen::generate!({
    world: "sco:plugin/plugin@1.0.0",
    with: {
        "game:inventory/read@2.0.0": generate,
        "sco:plugin/output@1.0.0": generate,
    },
});

struct Mode(Cell<bool>);
// SAFETY: unshared, single-threaded linear memory; the host does not reenter a store.
unsafe impl Sync for Mode {}
static FUEL: Mode = Mode(Cell::new(false));

struct Fault;
impl Guest for Fault {
    fn activate(settings: Vec<(String, String)>) -> Result<(), u32> {
        FUEL.0.set(
            settings
                .iter()
                .any(|(key, value)| key == "fault" && value == "fuel"),
        );
        mem::forget(game::inventory::read::open("starter").map_err(|failure| failure.code)?);
        Ok(())
    }

    fn ready() -> Result<(), u32> {
        if FUEL.0.get() {
            loop {
                black_box(1);
            }
        }
        core::arch::wasm32::unreachable()
    }
}

export!(Fault);
