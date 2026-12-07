// SPDX-License-Identifier: GPL-3.0-only

#![no_std]

#[path = "guest_runtime.rs"]
mod guest_runtime;

use core::{cell::OnceCell, hint::black_box, mem};

wit_bindgen::generate!({
    world: "benchmark",
    with: { "game:inventory/read@2.0.0": generate },
});

use game::inventory::read::{Container, Failure, open};

// WIT failures carry ABI 2 result numbers, without depending on the native ABI crate.
const RETIRED: u32 = 3;
const EXTENSION_FAILED: u32 = 4;
const NOT_FOUND: u32 = 6;
const LIMIT_EXCEEDED: u32 = 10;
const CLOSED: u32 = 13;

// Changing just this key exercises a guest-only rebuild; either witness container can be dropped.
const DROP_WITNESS_KEY: &str = "empty";

struct InstanceStarter(OnceCell<Container>);
// SAFETY: only the thread running this instance can access its unshared linear memory.
unsafe impl Sync for InstanceStarter {}
static STARTER: InstanceStarter = InstanceStarter(OnceCell::new());

struct Benchmark;

impl Guest for Benchmark {
    fn activate() -> Result<(), u32> {
        if STARTER.0.get().is_some() {
            return Err(CLOSED);
        }
        STARTER.0.set(witness()?).map_err(|_| CLOSED)
    }

    fn batch(iterations: u32, service: bool) -> Result<u32, u32> {
        let starter = STARTER.0.get().ok_or(CLOSED)?;
        if service {
            sum_counts(iterations, || starter.count().map_err(code))
        } else {
            sum_counts(iterations, || Ok(black_box(2)))
        }
    }
}

fn witness() -> Result<Container, u32> {
    expect_error(open("missing"), NOT_FOUND)?;

    let empty = open("empty").map_err(code)?;
    require(empty.count().map_err(code)? == 0)?;
    expect_error(empty.read(0), NOT_FOUND)?;
    empty.close().map_err(code)?;
    drop(empty);

    let first = open("starter").map_err(code)?;
    let starter = open("starter").map_err(code)?;
    require(first.count().map_err(code)? == 2)?;
    // WIT read returns the full string rather than exposing native buffer negotiation.
    require(first.read(0).map_err(code)? == "amber")?;
    require(first.read(1).map_err(code)? == "flint")?;
    expect_error(first.read(2), NOT_FOUND)?;
    first.close().map_err(code)?;
    expect_error(first.count(), RETIRED)?;
    drop(first);
    require(starter.count().map_err(code)? == 2)?;
    require(starter.read(1).map_err(code)? == "flint")?;

    // Dropping a live wrapper is distinct from dropping either closed wrapper above.
    drop(open(DROP_WITNESS_KEY).map_err(code)?);
    // Leave a separate live wrapper for the host to sweep even if guest state is never dropped.
    mem::forget(open("empty").map_err(code)?);
    Ok(starter)
}

fn code(failure: Failure) -> u32 {
    failure.code
}

fn require(condition: bool) -> Result<(), u32> {
    condition.then_some(()).ok_or(EXTENSION_FAILED)
}

fn expect_error<T>(result: Result<T, Failure>, expected: u32) -> Result<(), u32> {
    require(matches!(result, Err(failure) if failure.code == expected))
}

fn sum_counts(iterations: u32, mut count: impl FnMut() -> Result<u32, u32>) -> Result<u32, u32> {
    let mut sum = 0_u32;
    for _ in 0..iterations {
        sum = sum.checked_add(count()?).ok_or(LIMIT_EXCEEDED)?;
    }
    Ok(sum)
}

export!(Benchmark);
