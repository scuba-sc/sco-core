// SPDX-License-Identifier: GPL-3.0-only

use sco_sdk::{
    BUFFER_TOO_SMALL, Error, Event, EventKind, Host, NOT_FOUND, Plugin, Report, Result, ResultCode,
    export_plugin,
};

mod inventory;

use inventory::Inventory;

#[derive(Default)]
struct Hello;

fn expect_refusal<T>(result: Result<T>, expected: ResultCode, bytes: Option<usize>) -> Result<()> {
    match result {
        Err(error) if error.code() == expected && error.required_bytes() == bytes => Ok(()),
        Err(error) => Err(Error::failure(format!(
            "expected {expected} with length {bytes:?}, got {error} with {:?}",
            error.required_bytes()
        ))),
        Ok(_) => Err(Error::failure(format!(
            "expected result {expected}, got success"
        ))),
    }
}

fn check_kv(host: &Host<'_>) -> Result<()> {
    let kv = host.kv()?;
    kv.set(host, "hello.ready", b"ready")?;
    let mut short = [0xa5; 4];
    expect_refusal(
        kv.get_into(host, "hello.ready", &mut short),
        BUFFER_TOO_SMALL,
        Some(5),
    )?;
    if short != [0xa5; 4] {
        return Err(Error::failure("short KV read changed the buffer"));
    }
    kv.set(host, "hello.binary", &[0, 0xff])?;
    let mut bytes = [0xa5; 3];
    if kv.get_into(host, "hello.binary", &mut bytes)? != Some(&[0, 0xff][..]) || bytes[2] != 0xa5 {
        return Err(Error::failure(
            "binary KV copy changed the bytes or the tail",
        ));
    }
    kv.set(host, "hello.binary", &[])?;
    if kv.get_into(host, "hello.binary", &mut [])? != Some(&[][..]) {
        return Err(Error::failure("stored empty KV value was not present"));
    }
    kv.delete(host, "hello.binary")?;
    if kv.get_into(host, "hello.binary", &mut [])?.is_some() {
        return Err(Error::failure("deleted KV value still exists"));
    }
    expect_refusal(kv.delete(host, "hello.binary"), NOT_FOUND, None)?;
    kv.release(host)?;

    let kv = host.kv()?;
    let mut ready = [0; 5];
    if kv.get_into(host, "hello.ready", &mut ready)? != Some(&b"ready"[..]) {
        return Err(Error::failure(
            "KV readiness did not survive lease replacement",
        ));
    }
    kv.release(host)
}

fn check_inventory(host: &Host<'_>) -> Result<()> {
    let inventory = host.acquire::<Inventory>()?;
    let mut empty = inventory::Snapshot::open(&inventory, host, "empty")?;
    if empty.count(host)? != 0 {
        return Err(Error::failure("empty container had rows"));
    }
    expect_refusal(empty.read_into(host, 0, &mut []), NOT_FOUND, None)?;
    empty.close(host)?;

    let mut first = inventory::Snapshot::open(&inventory, host, "starter")?;
    let mut second = inventory::Snapshot::open(&inventory, host, "starter")?;
    if first.count(host)? != 2 {
        return Err(Error::failure(
            "starter snapshot did not contain exactly two rows",
        ));
    }
    expect_refusal(first.read_into(host, 0, &mut []), BUFFER_TOO_SMALL, Some(5))?;
    let mut short = [0x5a; 4];
    expect_refusal(
        first.read_into(host, 0, &mut short),
        BUFFER_TOO_SMALL,
        Some(5),
    )?;
    if short != [0x5a; 4] {
        return Err(Error::failure("short inventory read changed the buffer"));
    }
    let mut item = [0xa5; 6];
    if first.read_into(host, 0, &mut item)? != "amber" || item[5] != 0xa5 {
        return Err(Error::failure("first item was not exactly amber"));
    }
    if first.read_into(host, 1, &mut item)? != "flint" {
        return Err(Error::failure("second item was not flint"));
    }
    expect_refusal(first.read_into(host, 2, &mut item), NOT_FOUND, None)?;
    first.close(host)?;
    expect_refusal(first.close(host), sco_sdk::RETIRED, None)?;
    expect_refusal(first.count(host), sco_sdk::RETIRED, None)?;
    expect_refusal(first.read_into(host, 0, &mut item), sco_sdk::RETIRED, None)?;
    if second.count(host)? != 2 || second.read_into(host, 1, &mut item)? != "flint" {
        return Err(Error::failure("closing one open invalidated its sibling"));
    }
    second.close(host)?;
    inventory.release(host)
}

impl Plugin for Hello {
    const EVENTS: &'static [EventKind] = &[EventKind::Tick];

    fn activate(&mut self, host: &Host<'_>) -> Result<()> {
        check_kv(host)?;
        check_inventory(host)?;
        host.report(Report::Info, "hello:kv=ready;inventory=amber,flint")
    }

    fn event(&mut self, host: &Host<'_>, event: Event) -> Result<()> {
        if let Event::Tick { .. } = event {
            host.report(Report::Info, "hello:tick")?;
        }
        Ok(())
    }
}

export_plugin!(id = "hello-rust", plugin = Hello);
