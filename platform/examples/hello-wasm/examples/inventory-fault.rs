// SPDX-License-Identifier: GPL-3.0-only
//! Qualification only: exercise a guest trap, exhausted budget, or provider failure in ready.
#![no_std]

extern crate alloc;

#[path = "../src/guest_runtime.rs"]
mod guest_runtime;

use alloc::{string::String, vec::Vec};
use core::{cell::RefCell, hint::black_box};

wit_bindgen::generate!({
    world: "sco:plugin/plugin@1.0.0",
    with: {
        "game:inventory/read@2.0.0": generate,
        "sco:plugin/output@1.0.0": generate,
    },
});

use game::inventory::read::{open, Container};
use sco::plugin::output::emit;

#[derive(Clone, Copy)]
enum Mode {
    Trap,
    Fuel,
    Provider,
    Report,
}

struct State(RefCell<Option<(Mode, Container)>>);
// SAFETY: unshared, single-threaded linear memory; the host does not reenter a store.
unsafe impl Sync for State {}
static STATE: State = State(RefCell::new(None));

struct Fault;
impl Guest for Fault {
    fn activate(settings: Vec<(String, String)>) -> Result<(), u32> {
        let mode = settings
            .iter()
            .find(|(key, _)| key == "fault")
            .map_or("trap", |(_, value)| value.as_str());
        let mode = match mode {
            "trap" => Mode::Trap,
            "fuel" => Mode::Fuel,
            "provider" => Mode::Provider,
            "report" => Mode::Report,
            _ => return Err(5), // BAD_ARGUMENT
        };
        let snapshot = open("starter").map_err(|failure| failure.code)?;
        *STATE.0.borrow_mut() = Some((mode, snapshot));
        Ok(())
    }

    fn ready() -> Result<(), u32> {
        let state = STATE.0.borrow();
        let (mode, snapshot) = state.as_ref().ok_or(13_u32)?; // CLOSED
        match mode {
            Mode::Trap => core::arch::wasm32::unreachable(),
            Mode::Fuel => loop {
                black_box(1);
            },
            Mode::Provider => match snapshot.count() {
                Err(failure) if failure.code == 4 => Err(5), // Preserve our own BAD_ARGUMENT.
                Err(failure) => Err(failure.code),
                Ok(_) => Err(13),
            },
            Mode::Report => emit("unexpected ready after required provider failed"),
        }
    }
}

export!(Fault);
