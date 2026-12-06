// SPDX-License-Identifier: GPL-3.0-only
//! Session-local KV vectors. Hosts supply either independent stores or a shared store
//! across fresh publications; keys, binary values and quota expectations are suite-owned.

use std::mem::size_of;
use std::ptr;

use sco_abi::{Bytes, KvEntry, KvKey, Out};
use sco_contracts::{
    kv, Contract, ResultCode, BAD_ARGUMENT, BUFFER_TOO_SMALL, KV, LIMIT_EXCEEDED, NOT_FOUND, OK,
    RETIRED,
};

use super::{CaseResult, Host, HostResult, SENTINEL};
use crate::driver::{equal, input, output, run, Check, Client, Rig};

/// Run package-scoping, replacement, bounds and typed-request vectors through a fresh host.
/// The second factory should attach each publication to the same durable session-local store.
#[must_use]
pub fn kv<H: Host>(
    mut fresh: impl FnMut(&'static Contract) -> HostResult<H>,
    mut shared: impl FnMut(&'static Contract) -> HostResult<H>,
) -> Vec<CaseResult> {
    vec![
        CaseResult::new(
            "kv-1/01-isolation-reload-copy-delete",
            isolation(&mut fresh, &mut shared),
        ),
        CaseResult::new("kv-1/02-namespace-bytes", byte_limit(fresh(&KV))),
        CaseResult::new("kv-1/03-namespace-keys", key_limit(fresh(&KV))),
        CaseResult::new("kv-1/04-typed-inputs-any-worker", typed_inputs(fresh(&KV))),
    ]
}

fn kv_key(key: &[u8]) -> KvKey {
    KvKey {
        size: size_of::<KvKey>() as u32,
        reserved: 0,
        key: Bytes::new(key),
    }
}

fn kv_set(r: &Rig<impl Host>, c: Client, k: &[u8], v: &[u8]) -> Check<ResultCode> {
    let req = KvEntry {
        size: size_of::<KvEntry>() as u32,
        reserved: 0,
        key: Bytes::new(k),
        value: Bytes::new(v),
    };
    unsafe { r.raw(c, kv::SET, input(&req), ptr::null_mut()) }
}

fn kv_get(r: &Rig<impl Host>, c: Client, key: &[u8], out: &mut Out) -> Check<ResultCode> {
    let req = kv_key(key);
    unsafe { r.raw(c, kv::GET, input(&req), output(out)) }
}

fn kv_delete(r: &Rig<impl Host>, c: Client, key: &[u8]) -> Check<ResultCode> {
    unsafe { r.raw(c, kv::DELETE, input(&kv_key(key)), ptr::null_mut()) }
}

fn expect_value(r: &Rig<impl Host>, c: Client, key: &[u8], want: &[u8]) -> Check {
    let mut buf = vec![0xab; want.len() + 1];
    let mut out = Out::new(&mut buf[..want.len()]);
    equal("kv exact get", kv_get(r, c, key, &mut out)?, OK)?;
    equal("kv length", out.len as usize, want.len())?;
    equal("kv bytes", &buf[..want.len()], want)?;
    equal("kv does not terminate or overrun", buf[want.len()], 0xab)
}

fn isolation<H: Host>(
    fresh: &mut impl FnMut(&'static Contract) -> HostResult<H>,
    shared: &mut impl FnMut(&'static Contract) -> HostResult<H>,
) -> Check<String> {
    run(shared(&KV), &KV, |r| {
        let a = r.client("example-a")?;
        let b = r.client("example-b")?;
        let key = "xx/É".as_bytes();
        let mut value = [0, 255, 3, 0, 1];
        equal("binary set", kv_set(r, a, key, &value)?, OK)?;
        value.fill(8);
        let mut short = [0xaa; 4];
        let mut out = Out::new(&mut short);
        equal(
            "short and atomic",
            (kv_get(r, a, key, &mut out)?, out.len, short),
            (BUFFER_TOO_SMALL, 5, [0xaa; 4]),
        )?;
        let mut probe = Out::probe();
        equal(
            "binary size probe",
            (kv_get(r, a, key, &mut probe)?, probe.len),
            (BUFFER_TOO_SMALL, 5),
        )?;
        probe.len = SENTINEL;
        equal(
            "no cross-package lookup",
            (kv_get(r, b, key, &mut probe)?, probe.len),
            (NOT_FOUND, SENTINEL),
        )?;
        equal("missing delete", kv_delete(r, b, key)?, NOT_FOUND)?;
        equal("empty value", kv_set(r, b, key, &[])?, OK)?;
        expect_value(r, b, key, &[])?;
        equal(
            "case-sensitive",
            kv_get(r, a, "xx/é".as_bytes(), &mut probe)?,
            NOT_FOUND,
        )?;
        equal(
            "no normalization",
            kv_get(r, a, "xx/E\u{301}".as_bytes(), &mut probe)?,
            NOT_FOUND,
        )?;
        r.release(a)?;
        let new_lease = r.acquire(a.owner, OK)?;
        expect_value(r, new_lease, key, &[0, 255, 3, 0, 1])?;
        r.host.retire(a.owner)?;
        let reload = r.client("example-a")?;
        expect_value(r, reload, key, &[0, 255, 3, 0, 1])?;
        equal("delete empty", kv_delete(r, b, key)?, OK)?;
        equal("delete absent", kv_delete(r, b, key)?, NOT_FOUND)?;
        r.host.withdraw()?;
        equal(
            "withdrawn lease",
            kv_get(r, reload, key, &mut probe)?,
            RETIRED,
        )
    })?;
    // A replacement attached to the same store sees committed data, with entirely new
    // owner/publication/lease tokens. An independently selected store sees no such key.
    run(shared(&KV), &KV, |r| {
        let a = r.client("example-a")?;
        expect_value(r, a, "xx/É".as_bytes(), &[0, 255, 3, 0, 1])
    })?;
    run(fresh(&KV), &KV, |r| {
        let a = r.client("example-a")?;
        equal(
            "separate store",
            kv_get(r, a, "xx/É".as_bytes(), &mut Out::probe())?,
            NOT_FOUND,
        )
    })?;
    Ok(
        "binary copy and exact UTF-8 keys; package isolation; delete, reload and replacement"
            .into(),
    )
}

fn byte_limit(host: HostResult<impl Host>) -> Check<String> {
    run(host, &KV, |r| {
        let c = r.client("reader")?;
        let page = vec![0x77; 1 << 20];
        for i in 0..15 {
            equal(
                "fill namespace",
                kv_set(r, c, format!("{i:02x}").as_bytes(), &page)?,
                OK,
            )?;
        }
        // 16 two-byte keys + 15 full pages + this shortened page = exactly 16 MiB.
        let n = page.len() - 32;
        equal(
            "exact namespace limit",
            kv_set(r, c, b"0f", &page[..n])?,
            OK,
        )?;
        equal(
            "replacing charges only delta",
            kv_set(r, c, b"00", &page)?,
            OK,
        )?;
        equal(
            "one byte over",
            kv_set(r, c, b"0f", &page[..=n])?,
            LIMIT_EXCEEDED,
        )?;
        expect_value(r, c, b"0f", &page[..n])?;
        equal(
            "even empty value charges key",
            kv_set(r, c, b"x", &[])?,
            LIMIT_EXCEEDED,
        )?;
        equal("delete frees key and value", kv_delete(r, c, b"0f")?, OK)?;
        equal("recovered space", kv_set(r, c, b"x", &page[..=n])?, OK)
    })?;
    Ok(format!(
        "namespace accepts exactly 16 MiB; one byte over={LIMIT_EXCEEDED}; delete restores space"
    ))
}

fn key_limit(host: HostResult<impl Host>) -> Check<String> {
    run(host, &KV, |r| {
        let a = r.client("reader-a")?;
        let b = r.client("reader-b")?;
        for i in 0..4096 {
            equal(
                "fill key quota",
                kv_set(r, a, format!("{i:04x}").as_bytes(), &[])?,
                OK,
            )?;
        }
        equal("4097th key", kv_set(r, a, b"new", &[])?, LIMIT_EXCEEDED)?;
        equal("other owner not full", kv_set(r, b, b"new", b"b")?, OK)?;
        equal("replace at key limit", kv_set(r, a, b"0000", b"new")?, OK)?;
        equal("delete first key", kv_delete(r, a, b"0fff")?, OK)?;
        equal("reused quota slot", kv_set(r, a, b"new", b"a")?, OK)?;
        expect_value(r, a, b"new", b"a")?;
        expect_value(r, b, b"new", b"b")
    })?;
    Ok(format!(
        "4096 keys per package; 4097th={LIMIT_EXCEEDED}; replacement and delete preserve unrelated namespaces"
    ))
}

fn typed_inputs(host: HostResult<impl Host>) -> Check<String> {
    run(host, &KV, |r| {
        let c = r.client("reader")?;
        equal("longest valid key", kv_set(r, c, &[b'k'; 255], &[])?, OK)?;
        for key in [&b""[..], b"a\0b", &[0xff], &[b'k'; 256]] {
            equal("invalid key", kv_set(r, c, key, b"x")?, BAD_ARGUMENT)?;
        }
        equal(
            "oversize value",
            kv_set(r, c, b"k", &vec![1; (1 << 20) + 1])?,
            BAD_ARGUMENT,
        )?;
        let mut entry = KvEntry {
            size: size_of::<KvEntry>() as u32,
            reserved: 1,
            key: Bytes::new(b"k"),
            value: Bytes::new(b"x"),
        };
        equal(
            "reserved request",
            unsafe { r.raw(c, kv::SET, input(&entry), ptr::null_mut()) }?,
            BAD_ARGUMENT,
        )?;
        entry.reserved = 0;
        entry.value.reserved = 1;
        equal(
            "reserved span",
            unsafe { r.raw(c, kv::SET, input(&entry), ptr::null_mut()) }?,
            BAD_ARGUMENT,
        )?;
        entry.value.reserved = 0;
        let mut bad = Out::probe();
        equal(
            "set forbids output",
            unsafe { r.raw(c, kv::SET, input(&entry), output(&mut bad)) }?,
            BAD_ARGUMENT,
        )?;
        bad.reserved = 1;
        bad.len = SENTINEL;
        equal(
            "invalid output before absent lookup",
            (kv_get(r, c, b"k", &mut bad)?, bad.len),
            (BAD_ARGUMENT, SENTINEL),
        )?;
        let call = r
            .host
            .host_table()
            .interface_call
            .ok_or("missing interface_call")?;
        let worker_result = std::thread::spawn(move || {
            let req = KvEntry {
                size: size_of::<KvEntry>() as u32,
                reserved: 0,
                key: Bytes::new(b"k"),
                value: Bytes::new(b"worker"),
            };
            unsafe { call(c.owner, c.lease, kv::SET, input(&req), ptr::null_mut()) }
        })
        .join()
        .map_err(|_| "KV worker panicked")?;
        equal("ANY admits worker", worker_result, OK)?;
        expect_value(r, c, b"k", b"worker")
    })?;
    Ok(format!(
        "malformed input/output={BAD_ARGUMENT}; admitted worker set=a verified copy"
    ))
}
