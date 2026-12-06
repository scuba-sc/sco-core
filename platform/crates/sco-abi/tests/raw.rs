// SPDX-License-Identifier: GPL-3.0-only
use core::ffi::c_void;
use core::ptr::{from_ref, null, null_mut};
use sco_abi::*;
use sco_contracts::{BAD_ARGUMENT, BUFFER_TOO_SMALL, LIMIT_EXCEEDED, OK, VERSION_INCOMPATIBLE};

#[test]
fn prefix_reads_only_the_advertised_size_word() {
    let short = Box::new([4_u64]); // genuinely shorter than any Out
    let p = short.as_ptr().cast();
    unsafe {
        assert!(has_prefix(p, 4, 4));
        assert!(!has_prefix(p, 24, 8));
        assert!(!has_prefix(p.byte_add(1), 4, 4));
        assert!(!has_prefix(null(), 4, 4));
        assert_eq!(validate_out(p.cast_mut().cast()), Err(BAD_ARGUMENT));
        assert_eq!(validate_out(null_mut()), Err(BAD_ARGUMENT));
    }
}

#[test]
fn span_checks_null_reserved_and_both_limits_before_borrowing() {
    let mut span = Bytes {
        ptr: null(),
        len: 0,
        reserved: 0,
    };
    unsafe {
        assert_eq!(read_bytes(&span, 0), Ok(&[][..]));
        span.len = 1;
        assert_eq!(read_bytes(&span, 1), Err(BAD_ARGUMENT));
        span.len = 0;
        span.reserved = 1;
        assert_eq!(read_bytes(&span, 0), Err(BAD_ARGUMENT));
        let raw = [0x80, 0, 1];
        let good = Bytes::new(&raw);
        assert_eq!(read_bytes(&good, 3), Ok(&raw[..]));
        assert_eq!(read_bytes(&good, 2), Err(BAD_ARGUMENT));
        let too_long = Bytes {
            len: MAX_BYTES as u32 + 1,
            ..good
        };
        assert_eq!(read_bytes(&too_long, usize::MAX), Err(BAD_ARGUMENT));
    }
}

#[test]
fn copy_and_probe_preserve_unknown_record_and_destination_tails() {
    #[repr(C)]
    struct Future {
        out: Out,
        tail: [u64; 2],
    }
    let mut storage = [0xa7; 8];
    let mut future = Future {
        out: Out {
            size: size_of::<Future>() as u32,
            ..Out::new(&mut storage[1..7])
        },
        tail: [0x5a5a; 2],
    };
    let out = &mut future.out;
    unsafe {
        out.capacity = 2;
        assert_eq!(copy_out(out, b"a\0b"), Err(BUFFER_TOO_SMALL));
        assert_eq!(out.len, 3);
        assert_eq!(storage, [0xa7; 8]);
        out.capacity = 6;
        assert_eq!(copy_out(out, b"a\0b"), Ok(()));
        assert_eq!(out.len, 3);
        assert_eq!(storage, [0xa7, b'a', 0, b'b', 0xa7, 0xa7, 0xa7, 0xa7]);
        assert_eq!(copy_out(out, &[]), Ok(()));
        assert_eq!(out.len, 0);
        assert_eq!(out.size, size_of::<Future>() as u32);
        assert_eq!(future.tail, [0x5a5a; 2]);
        let mut probe = Out::new(&mut []);
        assert_eq!(copy_out(&mut probe, b"amber"), Err(BUFFER_TOO_SMALL));
        assert_eq!(probe.len, 5);
        assert_eq!(copy_out(&mut probe, &[]), Ok(()));
        assert_eq!(probe.len, 0);
    }
}

#[test]
fn malformed_or_unrepresentable_outputs_do_not_publish_bytes_or_a_length() {
    let mut storage = [0x83; 2];
    let good = Out {
        len: 0xcafe,
        ..Out::new(&mut storage)
    };
    for mut out in [
        Out {
            size: good.size - 1,
            ..good
        },
        Out {
            reserved: 1,
            ..good
        },
        Out {
            ptr: null_mut(),
            ..good
        },
        Out {
            capacity: 0,
            ..good
        },
        Out {
            capacity: MAX_BYTES as u32 + 1,
            ..good
        },
    ] {
        assert_eq!(unsafe { copy_out(&mut out, b"x") }, Err(BAD_ARGUMENT));
        assert_eq!(out.len, 0xcafe);
        assert_eq!(storage, [0x83; 2]);
    }
    let mut out = good;
    assert_eq!(
        unsafe { copy_out(&mut out, &vec![0; MAX_BYTES + 1]) },
        Err(LIMIT_EXCEEDED)
    );
    assert_eq!(out.len, 0xcafe);
    assert_eq!(storage, [0x83; 2]);
}

#[test]
fn checked_slot_and_operations_reads_require_covered_compatible_members() {
    unsafe extern "C" fn call(
        owner: Handle,
        lease: Handle,
        ordinal: u32,
        _request: *const c_void,
        _response: *mut c_void,
    ) -> ResultCode {
        if (owner, lease, ordinal) == (1, 2, 3) {
            OK
        } else {
            BAD_ARGUMENT
        }
    }
    unsafe extern "C" fn submit(
        _owner: Handle,
        _desc: *const OperationDesc,
        _operation: *mut Handle,
    ) -> ResultCode {
        LIMIT_EXCEEDED
    }
    unsafe extern "C" fn poll(
        _owner: Handle,
        _operation: Handle,
        _status: *mut OperationStatus,
        _payload: *mut Out,
    ) -> ResultCode {
        BAD_ARGUMENT
    }
    unsafe extern "C" fn cancel_or_release(_owner: Handle, _operation: Handle) -> ResultCode {
        BAD_ARGUMENT
    }

    // HostApi consists only of integers and nullable extern "C" function pointers.
    let mut base: HostApi = unsafe { core::mem::zeroed() };
    base.size = HOST_BASE_SIZE;
    base.major = ABI_MAJOR;
    base.interface_call = Some(call);
    unsafe {
        let slot = HostApi::interface_call(&base, 0).unwrap();
        assert_eq!(slot(1, 2, 3, null(), null_mut()), OK);
        assert!(HostApiOps::checked(&base, 0).is_none());
        assert!(HostApi::interface_call(&base, 1).is_none());
        assert!(HostApi::diagnostic_read(&base, 0).is_none());
        base.size = 55; // byte 55 of the slot is not advertised
        assert!(HostApi::interface_call(&base, 0).is_none());
        base.size = HOST_BASE_SIZE;
        base.major += 1;
        assert!(HostApi::interface_call(&base, 0).is_none());
    }
    let mut ops = HostApiOps {
        base: HostApi {
            size: HOST_OPS_SIZE,
            major: ABI_MAJOR,
            ..base
        },
        operation_submit: Some(submit),
        operation_poll: Some(poll),
        operation_cancel: Some(cancel_or_release),
        operation_release: None,
    };
    assert!(unsafe { HostApiOps::checked(from_ref(&ops).cast(), 0) }.is_none());
    ops.operation_release = Some(cancel_or_release);
    let full = from_ref(&ops);
    assert_eq!(unsafe { HostApiOps::checked(full.cast(), 0) }, Some(full));
}

#[test]
fn tick_reads_only_an_exact_little_endian_payload() {
    #[repr(align(8))]
    struct Aligned([u8; 9]);
    let bytes = Aligned([0xff, 17, 0, 0, 0, 0, 0, 0, 128]);
    let event = Event {
        size: size_of::<Event>() as u32,
        major: 1,
        minor: 0,
        id: Bytes::new(b"sco.runtime.tick"),
        payload: Bytes::new(&bytes.0[1..]),
    };
    unsafe {
        assert_eq!(read_tick_ns(&event), Ok(0x8000_0000_0000_0011));
        assert_eq!(
            read_tick_ns(&Event { minor: 1, ..event }),
            Err(VERSION_INCOMPATIBLE)
        );
        assert_eq!(read_tick_ns(&Event { size: 8, ..event }), Err(BAD_ARGUMENT));
        assert_eq!(
            read_tick_ns(&Event {
                id: Bytes::new(b"sco.runtime.tock"),
                ..event
            }),
            Err(BAD_ARGUMENT)
        );
        assert_eq!(
            read_tick_ns(&Event {
                payload: Bytes::new(&bytes.0[1..8]),
                ..event
            }),
            Err(BAD_ARGUMENT)
        );
    }
}
