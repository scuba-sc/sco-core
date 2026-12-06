// SPDX-License-Identifier: GPL-3.0-only
use sco_abi::PhaseFn;
use sco_contracts::{Handle, ResultCode, EXTENSION_FAILED, OK};
use sco_kernel::Kernel;
use std::ffi::c_void;

/// Callbacks and state supplied by a successfully initialised extension.
pub struct PrivateState {
    pub state: *mut c_void,
    pub deactivate: Option<PhaseFn>,
    pub retire: PhaseFn,
}

/// An error is a retention receipt, not a prompt to retry an arbitrary private destructor.
///
/// # Safety
/// Both callbacks and state must belong to this exact, successfully initialised owner and
/// must remain valid until the relevant callback returns. The caller must never retry this
/// sequence or release backing after failure. No exception may cross the foreign boundary.
pub unsafe fn retire_owner(
    kernel: &Kernel,
    owner: Handle,
    private: Option<PrivateState>,
) -> Result<(), (&'static str, ResultCode, String)> {
    let fence = |stage, result: Result<(), ResultCode>| {
        result.map_err(|code| {
            (
                stage,
                code,
                format!("kernel refused {stage}; backing retained"),
            )
        })
    };
    let callback = |stage, function: PhaseFn, state| {
        let outcome = kernel.invoke_callback(owner, || unsafe { function(owner, state) });
        if outcome.code == OK {
            return Ok(());
        }
        let reason = format!(
            "{stage} returned {}: {}",
            outcome.code,
            outcome
                .detail
                .as_deref()
                .unwrap_or("private cleanup unconfirmed")
        );
        kernel.fault(owner, stage, reason.clone());
        Err((stage, EXTENSION_FAILED, reason))
    };
    fence("drain", kernel.begin_shutdown(owner))?;
    let fault = kernel.fault_for(owner);
    if let Some(dispose_fault) = fault.as_ref().filter(|fault| fault.stage == "dispose") {
        return Err(("dispose", EXTENSION_FAILED, dispose_fault.message.clone()));
    }
    if let Some(private) = private.as_ref().filter(|_| fault.is_none()) {
        if let Some(deactivate) = private.deactivate {
            callback("deactivate", deactivate, private.state)?;
        }
    }
    fence("sweep", kernel.begin_retire(owner))?;
    if let Some(private) = private {
        callback("retire", private.retire, private.state)?;
    }
    fence("retire", kernel.finish_retire(owner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sco_abi::{Bytes, Event, SubscriptionDesc};
    use sco_kernel::Usage;
    use std::cell::Cell;
    use std::ptr;

    // Only invoked on the kernel's host lane. The test owns this context until its owner has
    // retired. Counters distinguish real duplicate delivery and cleanup, not just end states.
    #[derive(Default)]
    struct Observer {
        deliveries: Cell<u32>,
        deactivated: Cell<u32>,
        retired: Cell<u32>,
        fail_event: bool,
        fail_retire: bool,
    }

    unsafe extern "C" fn event(
        _: Handle,
        ctx: *mut c_void,
        _: Handle,
        _: *const Event,
    ) -> ResultCode {
        let state = unsafe { &*ctx.cast::<Observer>() };
        state.deliveries.set(state.deliveries.get() + 1);
        if state.fail_event {
            EXTENSION_FAILED
        } else {
            OK
        }
    }
    unsafe extern "C" fn deactivate(_: Handle, ctx: *mut c_void) -> ResultCode {
        let state = unsafe { &*ctx.cast::<Observer>() };
        state.deactivated.set(state.deactivated.get() + 1);
        OK
    }
    unsafe extern "C" fn retire(_: Handle, ctx: *mut c_void) -> ResultCode {
        let state = unsafe { &*ctx.cast::<Observer>() };
        state.retired.set(state.retired.get() + 1);
        if state.fail_retire {
            EXTENSION_FAILED
        } else {
            OK
        }
    }

    fn start(kernel: &Kernel, id: &str, observer: &Observer, events: &[&str]) -> Handle {
        let owner = kernel.create_owner(id, &[], &[]).unwrap();
        let subscribe = kernel.host_table().event_subscribe.unwrap();
        for name in events {
            let desc = SubscriptionDesc {
                size: size_of::<SubscriptionDesc>() as u32,
                major: 1,
                min_minor: 0,
                id: Bytes::new(name.as_bytes()),
                ctx: ptr::from_ref(observer).cast_mut().cast(),
                callback: Some(event),
            };
            let mut subscription = 0;
            assert_eq!(
                kernel
                    .invoke_callback(owner, || unsafe {
                        subscribe(owner, &desc, &mut subscription)
                    })
                    .code,
                OK
            );
        }
        kernel.begin_activation(owner).unwrap();
        kernel.commit(owner).unwrap();
        owner
    }

    fn private(observer: &Observer) -> PrivateState {
        PrivateState {
            state: ptr::from_ref(observer).cast_mut().cast(),
            deactivate: Some(deactivate),
            retire,
        }
    }

    #[test]
    fn event_failure_suppresses_even_the_next_subscription_then_sweeps_only_that_owner() {
        let k = Kernel::new();
        let failing = Observer {
            fail_event: true,
            ..Default::default()
        };
        let healthy = Observer::default();
        k.turn(|| {
            let bad = start(
                &k,
                "bad-peer",
                &failing,
                &["sco.runtime.ready", "sco.runtime.ready", "sco.runtime.tick"],
            );
            let good = start(
                &k,
                "healthy-peer",
                &healthy,
                &["sco.runtime.ready", "sco.runtime.tick"],
            );
            k.emit_host("sco.runtime.ready", &[]).unwrap();
            k.drain().unwrap();
            assert_eq!(k.fault_for(bad).unwrap().stage, "sco.runtime.ready");
            assert_eq!((failing.deliveries.get(), healthy.deliveries.get()), (1, 1));
            unsafe { retire_owner(&k, bad, Some(private(&failing))) }.unwrap();
            assert!(k.owner_id(bad).is_none());
            assert_eq!(k.usage(bad), Usage::default());
            assert_eq!((failing.deactivated.get(), failing.retired.get()), (0, 1));
            k.emit_host("sco.runtime.tick", &0_u64.to_le_bytes())
                .unwrap();
            k.drain().unwrap();
            assert_eq!((failing.deliveries.get(), healthy.deliveries.get()), (1, 2));
            assert!(k.fault_for(good).is_none());
            unsafe { retire_owner(&k, good, Some(private(&healthy))) }.unwrap();
            assert_eq!((healthy.deactivated.get(), healthy.retired.get()), (1, 1));
        })
        .unwrap();
    }

    #[test]
    fn failed_private_retirement_is_not_a_release_receipt() {
        let k = Kernel::new();
        let observer = Observer {
            fail_retire: true,
            ..Default::default()
        };
        k.turn(|| {
            let owner = start(&k, "retained-owner", &observer, &[]);
            let (stage, code, _) =
                unsafe { retire_owner(&k, owner, Some(private(&observer))) }.unwrap_err();
            assert_eq!((stage, code), ("retire", EXTENSION_FAILED));
            assert_eq!((observer.deactivated.get(), observer.retired.get()), (1, 1));
            assert!(k.owner_id(owner).is_some());
            assert_eq!(k.fault_for(owner).unwrap().stage, "retire");
        })
        .unwrap();
    }
}
