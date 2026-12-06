// SPDX-License-Identifier: GPL-3.0-only
//! Portable synthetic inventory and KV cases with expected values independent of providers.
//! Host and provider implementations are supplied by the caller.

mod driver;
mod kv;

pub use driver::{Host, HostResult};
pub use kv::kv;

use std::mem::size_of;
use std::ptr;

use driver::{equal, input, output, run, Check, Client, Rig};
use sco_abi::{
    Bytes, Diagnostic, InventoryContainer, InventoryCountResult, InventoryIndex,
    InventoryOpenRequest, Out,
};
use sco_contracts::{
    inventory as method, Contract, Handle, ResultCode, BAD_ARGUMENT, BUFFER_TOO_SMALL,
    CAPABILITY_MISSING, INVENTORY, LIMIT_EXCEEDED, NOT_FOUND, OK, PERMISSION_DENIED, RETIRED,
    WRONG_CONTEXT,
};
use serde::Serialize;

pub const INVENTORY_SUITE: &str = "inventory-2/v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CaseResult {
    pub id: &'static str,
    pub pass: bool,
    pub detail: String,
}

impl CaseResult {
    fn new(id: &'static str, r: Check<String>) -> Self {
        match r {
            Ok(detail) => Self {
                id,
                pass: true,
                detail,
            },
            Err(detail) => Self {
                id,
                pass: false,
                detail,
            },
        }
    }
}

const COMMON: &[&str] = &["amber", "flint"];
const SENTINEL: u32 = 0xabad_cafe;
const INVALID_HANDLE: Handle = u64::MAX;

type InventoryCase<H> = fn(&mut Rig<H>) -> Check<String>;

enum Vector<H> {
    Single(&'static str, InventoryCase<H>),
    ForeignOwner,
}

/// Run separately authored common fixture cases against fresh, selected live hosts.
#[must_use]
pub fn inventory<H: Host>(
    mut factory: impl FnMut(&'static Contract) -> HostResult<H>,
) -> Vec<CaseResult> {
    let vectors: [Vector<H>; 11] = [
        Vector::Single("inventory-2/01-open-count-read", |rig| trace(rig, COMMON)),
        Vector::Single("inventory-2/02-absent", absent),
        Vector::Single("inventory-2/03-copy-out", short_output),
        Vector::Single("inventory-2/04-lifetime", lifetime),
        Vector::ForeignOwner,
        Vector::Single("inventory-2/04-foreign-lease", foreign_lease),
        Vector::Single("inventory-2/04-live-quota", quota),
        Vector::Single("inventory-2/04-withdrawal", withdrawal),
        Vector::Single("inventory-2/05-context-permission", context),
        Vector::Single("inventory-2/05-no-grant", no_grant),
        Vector::Single("inventory-2/06-record-validation", records),
    ];
    let mut cases = Vec::with_capacity(vectors.len() + 1);
    for vector in vectors {
        cases.push(match vector {
            Vector::Single(id, case) => {
                CaseResult::new(id, run(factory(&INVENTORY), &INVENTORY, case))
            }
            Vector::ForeignOwner => inventory_foreign_owner(&mut factory),
        });
    }
    cases.push(CaseResult::new(
        "inventory-2/07-deterministic-replay",
        replay(&mut factory, COMMON),
    ));
    cases
}

/// Focused ownership witness with independent live runtimes that serve the same fixture.
#[must_use]
pub fn inventory_foreign_owner<H: Host>(
    mut factory: impl FnMut(&'static Contract) -> HostResult<H>,
) -> CaseResult {
    let result = run(factory(&INVENTORY), &INVENTORY, |left| {
        run(factory(&INVENTORY), &INVENTORY, |right| {
            foreign_owner(left, right)
        })
    });
    CaseResult::new("inventory-2/04-foreign-owner", result)
}

/// Additional seed-specific case. The full-precision input and expected rows are fixed
/// by this suite, not computed from provider metadata.
#[must_use]
pub fn inventory_second_seed<H: Host>(
    mut factory: impl FnMut(&'static Contract, u64) -> HostResult<H>,
) -> CaseResult {
    CaseResult::new(
        "inventory-2/08-second-seed",
        replay(
            &mut |contract| factory(contract, 9_007_199_254_740_993),
            &["glass", "cinder"],
        ),
    )
}

fn replay<H: Host>(
    factory: &mut impl FnMut(&'static Contract) -> HostResult<H>,
    expected: &[&str],
) -> Check<String> {
    let first = run(factory(&INVENTORY), &INVENTORY, |rig| trace(rig, expected))?;
    let second = run(factory(&INVENTORY), &INVENTORY, |rig| trace(rig, expected))?;
    // Compare public data and order; leave out opaque run-local handles.
    let mut a = first.split(';');
    let mut b = second.split(';');
    for i in 0.. {
        match (a.next(), b.next()) {
            (None, None) => break,
            (x, y) if x != y => return Err(format!("replay step {i}: expected {x:?}, got {y:?}")),
            _ => {}
        }
    }
    Ok(format!("two fresh runs: {first}"))
}

fn container(h: Handle) -> InventoryContainer {
    InventoryContainer {
        size: size_of::<InventoryContainer>() as u32,
        reserved: 0,
        container: h,
    }
}

fn open_req(key: &[u8]) -> InventoryOpenRequest {
    InventoryOpenRequest {
        size: size_of::<InventoryOpenRequest>() as u32,
        reserved: 0,
        key: Bytes::new(key),
    }
}

fn open(r: &Rig<impl Host>, c: Client, key: &[u8], expected: ResultCode) -> Check<Handle> {
    let req = open_req(key);
    let mut out = container(INVALID_HANDLE);
    // This pure output's reserved and future bytes are caller-owned, not provider inputs.
    out.reserved = SENTINEL;
    let code = unsafe { r.raw(c, method::OPEN, input(&req), output(&mut out)) }?;
    equal("open", code, expected)?;
    equal(
        "open output metadata",
        (out.size, out.reserved),
        (size_of::<InventoryContainer>() as u32, SENTINEL),
    )?;
    if code == OK {
        if out.container == 0 || out.container == INVALID_HANDLE {
            return Err("open returned no fresh resource".into());
        }
    } else {
        equal("refused open handle", out.container, INVALID_HANDLE)?;
    }
    Ok(out.container)
}

fn count(r: &Rig<impl Host>, c: Client, h: Handle, expected: ResultCode) -> Check<u32> {
    let req = container(h);
    let mut out = InventoryCountResult {
        size: size_of::<InventoryCountResult>() as u32,
        count: SENTINEL,
    };
    let code = unsafe { r.raw(c, method::COUNT, input(&req), output(&mut out)) }?;
    equal("count", code, expected)?;
    if code != OK {
        equal("refused count output", out.count, SENTINEL)?;
    }
    Ok(out.count)
}

fn read(r: &Rig<impl Host>, c: Client, h: Handle, index: u32, out: &mut Out) -> Check<ResultCode> {
    let req = InventoryIndex {
        size: size_of::<InventoryIndex>() as u32,
        index,
        container: h,
    };
    unsafe { r.raw(c, method::READ, input(&req), output(out)) }
}

fn row(r: &Rig<impl Host>, c: Client, h: Handle, index: u32) -> Check<String> {
    let mut buf = [0xee; 257];
    let mut out = Out::new(&mut buf[..256]);
    let code = read(r, c, h, index, &mut out)?;
    equal("read item", code, OK)?;
    let n = out.len as usize;
    if !(1..=256).contains(&n) {
        return Err(format!("read item: invalid byte length {n}"));
    }
    if buf[n..].iter().any(|&b| b != 0xee) {
        return Err(format!(
            "read item {index} wrote a terminator or other trailing bytes"
        ));
    }
    String::from_utf8(buf[..n].to_vec()).map_err(|e| format!("read item {index}: {e}"))
}

fn close(r: &Rig<impl Host>, c: Client, h: Handle, expected: ResultCode) -> Check<ResultCode> {
    let req = container(h);
    let code = unsafe { r.raw(c, method::CLOSE, input(&req), ptr::null_mut()) }?;
    equal("close", code, expected)?;
    Ok(code)
}

fn diagnostic(r: &Rig<impl Host>, owner: Handle, expected: ResultCode) -> Check {
    let diag_read = r
        .host
        .host_table()
        .diagnostic_read
        .ok_or("missing diagnostic_read")?;
    let mut bytes = [0; 4096];
    let mut text = Out::new(&mut bytes);
    let mut diag = Diagnostic {
        size: size_of::<Diagnostic>() as u32,
        code: OK,
    };
    let code = unsafe { diag_read(owner, &mut diag, &mut text) };
    equal("diagnostic_read", (code, diag.code), (OK, expected))?;
    let message = bytes
        .get(..text.len as usize)
        .and_then(|b| std::str::from_utf8(b).ok())
        .filter(|s| !s.is_empty() && !s.contains('\0'));
    if message.is_none() {
        return Err("diagnostic is not a bounded, nonempty UTF-8 message".into());
    }
    Ok(())
}

fn trace(r: &mut Rig<impl Host>, expected: &[&str]) -> Check<String> {
    let c = r.client("reader")?;
    let empty = open(r, c, b"empty", OK)?;
    let n_empty = count(r, c, empty, OK)?;
    equal("empty row count", n_empty, 0)?;
    let empty_closed = close(r, c, empty, OK)?;
    let h = open(r, c, b"starter", OK)?;
    let n = count(r, c, h, OK)?;
    equal("starter row count", n as usize, expected.len())?;
    let mut observed = vec![format!(
        "open(empty)=0;count(empty)={n_empty};close(empty)={empty_closed};open(starter)=0;count(starter)={n}"
    )];
    for after_tick in [false, true] {
        if after_tick {
            r.host.tick()?;
            observed.push("tick=1".into());
        }
        for (i, &want) in expected.iter().enumerate() {
            let got = row(r, c, h, i as u32)?;
            equal(
                &format!("starter row {i}, after_tick={after_tick}"),
                got.as_str(),
                want,
            )?;
            observed.push(format!("read({i})={got}"));
        }
    }
    let mut absent_out = Out::probe();
    absent_out.len = SENTINEL;
    let absent = read(r, c, h, n, &mut absent_out)?;
    equal(
        "read(count)",
        (absent, absent_out.len),
        (NOT_FOUND, SENTINEL),
    )?;
    let closed = close(r, c, h, OK)?;
    count(r, c, h, RETIRED)?;
    diagnostic(r, c.owner, RETIRED)?;
    observed.push(format!(
        "read({n})={absent};close(starter)={closed};count(closed)={RETIRED}"
    ));
    Ok(observed.join(";"))
}

fn absent(r: &mut Rig<impl Host>) -> Check<String> {
    let c = r.client("reader")?;
    for key in [&b"unknown"[..], b"Starter", b"starter ", b"x", &[b'x'; 127]] {
        open(r, c, key, NOT_FOUND)?;
    }
    diagnostic(r, c.owner, NOT_FOUND)?;
    for key in [&[0xff][..], b"", b"starter\0", &[b'x'; 128]] {
        open(r, c, key, BAD_ARGUMENT)?;
    }
    for (key, index) in [(b"empty".as_slice(), 0), (b"starter".as_slice(), 2)] {
        let h = open(r, c, key, OK)?;
        let mut buf = [0xca; 8];
        let mut out = Out::new(&mut buf);
        out.len = SENTINEL;
        let result = read(r, c, h, index, &mut out)?;
        equal(
            "index == count",
            (result, out.len, buf),
            (NOT_FOUND, SENTINEL, [0xca; 8]),
        )?;
        close(r, c, h, OK)?;
    }
    Ok(format!(
        "absent/1- and 127-byte keys={NOT_FOUND};invalid={BAD_ARGUMENT};empty read(0)/starter read(2)={NOT_FOUND};outputs unchanged"
    ))
}

fn short_output(r: &mut Rig<impl Host>) -> Check<String> {
    let c = r.client("reader")?;
    let h = open(r, c, b"starter", OK)?;
    let mut probe = Out::probe();
    let probed = read(r, c, h, 0, &mut probe)?;
    equal(
        "zero-capacity probe",
        (probed, probe.len),
        (BUFFER_TOO_SMALL, 5),
    )?;
    #[repr(C)]
    struct FutureOut {
        out: Out,
        tail: u64,
    }
    let mut bytes = [0xaa; 7];
    let mut record = FutureOut {
        out: Out::new(&mut bytes[1..5]),
        tail: INVALID_HANDLE,
    };
    record.out.size = size_of::<FutureOut>() as u32;
    let original = record.out;
    let code = read(r, c, h, 0, &mut record.out)?;
    equal(
        "short result and length",
        (code, record.out.len),
        (BUFFER_TOO_SMALL, 5),
    )?;
    equal("short buffer", bytes, [0xaa; 7])?;
    equal(
        "short output metadata",
        (
            record.out.size,
            record.out.ptr,
            record.out.capacity,
            record.out.reserved,
            record.tail,
        ),
        (
            original.size,
            original.ptr,
            original.capacity,
            original.reserved,
            INVALID_HANDLE,
        ),
    )?;
    record.out = Out::new(&mut bytes[1..6]);
    let copied = read(r, c, h, 0, &mut record.out)?;
    equal(
        "exact copy",
        (copied, record.out.len, bytes),
        (OK, 5, [0xaa, b'a', b'm', b'b', b'e', b'r', 0xaa]),
    )?;
    Ok(format!(
        "probe={probed}/{};short={code}/5;exact={copied}/{}:amber;sentinels intact",
        probe.len, record.out.len
    ))
}

fn lifetime(r: &mut Rig<impl Host>) -> Check<String> {
    let c = r.client("reader")?;
    let a = open(r, c, b"starter", OK)?;
    let b = open(r, c, b"starter", OK)?;
    if a == b {
        return Err("two opens returned the same live resource".into());
    }
    close(r, c, a, OK)?;
    close(r, c, a, RETIRED)?;
    let third = open(r, c, b"empty", OK)?;
    count(r, c, a, RETIRED)?;
    equal("surviving snapshot", count(r, c, b, OK)?, 2)?;
    equal("new snapshot", count(r, c, third, OK)?, 0)?;
    r.host.retire(c.owner)?;
    let disposed = r.host.disposed_resources(c.owner);
    equal(
        "one explicit close and two owner-swept disposals",
        disposed,
        3,
    )?;
    Ok(format!(
        "double-close={RETIRED};stale-after-reopen={RETIRED};sibling count=2;disposed={disposed}"
    ))
}

fn foreign_owner(r: &mut Rig<impl Host>, other_runtime: &mut Rig<impl Host>) -> Check<String> {
    let a = r.client("reader-a")?;
    let b = r.client("reader-b")?;
    let h = open(r, a, b"starter", OK)?;
    count(r, b, h, RETIRED)?;
    close(r, b, h, RETIRED)?;
    let mut out = Out::probe();
    out.len = SENTINEL;
    equal(
        "foreign read",
        (read(r, b, h, 0, &mut out)?, out.len),
        (RETIRED, SENTINEL),
    )?;
    equal("owner still reads", row(r, a, h, 1)?.as_str(), "flint")?;
    // A second live instance has the same package identity and policy, but belongs to a
    // different runtime. Its own lease and resource remain live throughout both refusals.
    let twin = other_runtime.client("reader-a")?;
    let twin_handle = open(other_runtime, twin, b"starter", OK)?;
    count(other_runtime, twin, h, RETIRED)?;
    close(r, a, twin_handle, RETIRED)?;
    count(
        other_runtime,
        Client {
            owner: twin.owner,
            lease: a.lease,
        },
        h,
        RETIRED,
    )?;
    equal(
        "same-ID live instance still owns its resource",
        count(other_runtime, twin, twin_handle, OK)?,
        2,
    )?;
    equal(
        "original live instance still owns its resource",
        count(r, a, h, OK)?,
        2,
    )?;

    // Reload the same package in its original runtime. Its newly acquired lease must
    // not resurrect the old instance's resource, even after it opens another snapshot.
    r.host.retire(a.owner)?;
    let reloaded = r.client("reader-a")?;
    let fresh = open(r, reloaded, b"empty", OK)?;
    count(r, reloaded, h, RETIRED)?;
    count(
        r,
        Client {
            owner: reloaded.owner,
            lease: a.lease,
        },
        fresh,
        RETIRED,
    )?;
    equal(
        "reloaded instance owns only its fresh snapshot",
        count(r, reloaded, fresh, OK)?,
        0,
    )?;
    Ok(format!(
        "foreign count/read/close={RETIRED};owner row 1=flint;same-ID live peer resource/lease={RETIRED};both live counts=2;same-ID reload old resource/lease={RETIRED};fresh count=0"
    ))
}

fn foreign_lease(r: &mut Rig<impl Host>) -> Check<String> {
    let a = r.client("reader")?;
    let b = r.acquire(a.owner, OK)?;
    let h = open(r, a, b"starter", OK)?;
    count(r, b, h, RETIRED)?;
    close(r, b, h, RETIRED)?;
    let sibling = open(r, b, b"empty", OK)?;
    r.release(a)?;
    count(r, a, h, RETIRED)?;
    count(r, b, h, RETIRED)?;
    equal("other lease still live", count(r, b, sibling, OK)?, 0)?;
    equal(
        "release disposed only its child",
        r.host.disposed_resources(a.owner),
        1,
    )?;
    Ok(format!(
        "other lease={RETIRED};released lease={RETIRED};other lease count=0;disposed=1"
    ))
}

fn quota(r: &mut Rig<impl Host>) -> Check<String> {
    let a = r.client("reader-a")?;
    let b = r.acquire(a.owner, OK)?;
    let other = r.client("reader-b")?;
    let first = open(r, a, b"empty", OK)?;
    for i in 1..64 {
        open(r, if i % 2 == 0 { a } else { b }, b"starter", OK)?;
    }
    open(r, b, b"empty", LIMIT_EXCEEDED)?;
    let foreign = open(r, other, b"starter", OK)?;
    close(r, a, first, OK)?;
    open(r, b, b"empty", OK)?;
    // ANY release invalidates 31 resources. A worker cannot run their HOST disposers.
    // The very next open must succeed even if every closed cookie still awaits disposal.
    let release = r
        .host
        .host_table()
        .interface_release
        .ok_or("missing interface_release")?;
    let released = std::thread::spawn(move || unsafe { release(a.owner, a.lease) })
        .join()
        .map_err(|_| "lease-release worker panicked")?;
    equal("worker released saturated lease", released, OK)?;
    for _ in 0..31 {
        open(r, b, b"empty", OK)?;
    }
    open(r, b, b"starter", LIMIT_EXCEEDED)?;
    equal(
        "other owner's resource survived",
        count(r, other, foreign, OK)?,
        2,
    )?;
    r.host.retire(a.owner)?;
    let disposed = r.host.disposed_resources(a.owner);
    equal(
        "all successful opens disposed, refused opens not charged",
        disposed,
        96,
    )?;
    Ok(format!(
        "shared lease quota=64;65th={LIMIT_EXCEEDED};other owner admitted;close and worker release replenish quota;disposed={disposed}"
    ))
}

fn withdrawal(r: &mut Rig<impl Host>) -> Check<String> {
    let c = r.client("reader")?;
    let h = open(r, c, b"starter", OK)?;
    r.host.withdraw()?;
    count(r, c, h, RETIRED)?;
    r.acquire(c.owner, CAPABILITY_MISSING)?;
    equal(
        "withdrawal disposed child",
        r.host.disposed_resources(c.owner),
        1,
    )?;
    Ok(format!(
        "held lease={RETIRED};new acquire={CAPABILITY_MISSING};disposed=1"
    ))
}

fn context(r: &mut Rig<impl Host>) -> Check<String> {
    let c = r.client("reader")?;
    let h = open(r, c, b"starter", OK)?;
    let call = r
        .host
        .host_table()
        .interface_call
        .ok_or("missing interface_call")?;
    let (code, observed) = std::thread::spawn(move || {
        let req = container(h);
        let mut out = InventoryCountResult {
            size: size_of::<InventoryCountResult>() as u32,
            count: SENTINEL,
        };
        let code = unsafe {
            call(
                c.owner,
                c.lease,
                method::COUNT,
                input(&req),
                output(&mut out),
            )
        };
        (code, out.count)
    })
    .join()
    .map_err(|_| "non-HOST worker panicked")?;
    equal("non-HOST call", (code, observed), (WRONG_CONTEXT, SENTINEL))?;
    equal("HOST call after refusal", count(r, c, h, OK)?, 2)?;
    // An existing lease is not blanket permission to invoke every ordinal.
    r.host.deny_method(c.owner, &INVENTORY, method::CLOSE)?;
    close(r, c, h, PERMISSION_DENIED)?;
    r.release(c)?;
    equal(
        "denied close still cleaned on release",
        r.host.disposed_resources(c.owner),
        1,
    )?;
    Ok(format!(
        "worker={code};HOST count=2;denied close={PERMISSION_DENIED};release disposed=1"
    ))
}

fn no_grant(r: &mut Rig<impl Host>) -> Check<String> {
    let owner = r.owner("ungranted", &[])?;
    r.acquire(owner, PERMISSION_DENIED)?;
    diagnostic(r, owner, PERMISSION_DENIED)?;
    equal(
        "no lease or resource on refusal",
        r.host.live_counts(owner),
        (0, 0),
    )?;
    Ok(format!(
        "fresh ungranted owner: acquire={PERMISSION_DENIED};leases=0;resources=0"
    ))
}

fn records(r: &mut Rig<impl Host>) -> Check<String> {
    let c = r.client("reader")?;
    let mut req = open_req(b"starter");
    let mut out = container(INVALID_HANDLE);
    req.reserved = 1;
    let mut invalid_open = |req: *const std::ffi::c_void| -> Check {
        equal(
            "malformed open",
            unsafe { r.raw(c, method::OPEN, req, output(&mut out)) }?,
            BAD_ARGUMENT,
        )?;
        equal("malformed open output", out.container, INVALID_HANDLE)
    };
    invalid_open(input(&req))?;
    req.reserved = 0;
    req.key.reserved = 1;
    invalid_open(input(&req))?;
    req.key.reserved = 0;
    req.key.ptr = ptr::null();
    invalid_open(input(&req))?;
    req = open_req(b"starter");
    // Each malformed record has a real backing allocation. Test native 8-byte alignment,
    // not just u32 prefix alignment. A short record is actually short, not a forged tail.
    #[repr(align(8))]
    struct Storage([u8; 64]);
    let mut storage = Storage([0; 64]);
    let misaligned = unsafe { storage.0.as_mut_ptr().add(4).cast::<InventoryOpenRequest>() };
    unsafe { misaligned.write_unaligned(req) };
    invalid_open(misaligned.cast())?;
    let short = [4u32];
    invalid_open(input(&short))?;
    let bad_out = unsafe { storage.0.as_mut_ptr().add(4).cast::<InventoryContainer>() };
    unsafe { bad_out.write_unaligned(out) };
    let before = storage.0;
    equal(
        "misaligned open response",
        unsafe { r.raw(c, method::OPEN, input(&req), bad_out.cast()) }?,
        BAD_ARGUMENT,
    )?;
    equal("misaligned output unchanged", storage.0, before)?;
    let mut short_out = [4u32];
    equal(
        "short open response",
        unsafe { r.raw(c, method::OPEN, input(&req), output(&mut short_out)) }?,
        BAD_ARGUMENT,
    )?;
    equal(
        "no hidden resource created for malformed output",
        (
            r.host.live_counts(c.owner).1,
            r.host.disposed_resources(c.owner),
        ),
        (0, 0),
    )?;
    let h = open(r, c, b"starter", OK)?;
    let mut key = container(h);
    key.reserved = 1;
    equal(
        "reserved close request",
        unsafe { r.raw(c, method::CLOSE, input(&key), ptr::null_mut()) }?,
        BAD_ARGUMENT,
    )?;
    let mut mixed = Out::probe();
    mixed.reserved = 1;
    mixed.len = SENTINEL;
    equal(
        "reserved mixed output",
        (read(r, c, h, 0, &mut mixed)?, mixed.len),
        (BAD_ARGUMENT, SENTINEL),
    )?;
    mixed.reserved = 0;
    mixed.capacity = 1;
    equal(
        "null destination with positive capacity",
        (read(r, c, h, 0, &mut mixed)?, mixed.len),
        (BAD_ARGUMENT, SENTINEL),
    )?;
    equal("invalid close did not close", count(r, c, h, OK)?, 2)?;
    Ok(format!(
        "short/misaligned/reserved/invalid spans={BAD_ARGUMENT};no hidden children;valid snapshot remained readable"
    ))
}
