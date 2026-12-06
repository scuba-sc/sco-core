// SPDX-License-Identifier: GPL-3.0-only

use std::any::Any;
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{self, MaybeUninit};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use sco_abi::{self as abi, AbiOffer, Bytes, ExtensionDesc, HostApi, SubscriptionDesc};
use sco_contracts::{runtime_event, Handle};

use crate::host::{Bindings, BASE_SIZE};
use crate::{
    Error, Host, Result, ResultCode, BAD_ARGUMENT, EXTENSION_FAILED, OK, RETIRED,
    VERSION_INCOMPATIBLE,
};

/// Version 1.0 notifications published by the runtime, delivered only on HOST.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Ready,
    Tick,
    Stopping,
}

impl EventKind {
    fn contract(self) -> runtime_event::EventContract {
        match self {
            Self::Ready => runtime_event::READY,
            Self::Tick => runtime_event::TICK,
            Self::Stopping => runtime_event::STOPPING,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Ready,
    Tick { elapsed_ns: u64 },
    Stopping,
}

impl Event {
    unsafe fn read(raw: *const abi::Event) -> Result<Self> {
        if !unsafe {
            abi::has_prefix(
                raw.cast(),
                size_of::<abi::Event>() as u32,
                align_of::<abi::Event>(),
            )
        } {
            return Err(Error::new(BAD_ARGUMENT));
        }
        // SAFETY: The full known record is in the prefix. Both spans are borrowed only here.
        let record = unsafe { &*raw };
        let id = unsafe { abi::read_bytes(&record.id, 127) }.map_err(Error::new)?;
        let kind = [EventKind::Ready, EventKind::Tick, EventKind::Stopping]
            .into_iter()
            .find(|kind| kind.contract().id.as_bytes() == id)
            .ok_or_else(|| Error::new(BAD_ARGUMENT))?;
        let contract = kind.contract();
        if (record.major, record.minor) != contract.version.parts() {
            return Err(Error::new(VERSION_INCOMPATIBLE));
        }
        let payload =
            unsafe { abi::read_bytes(&record.payload, contract.payload.width() as usize) }
                .map_err(Error::new)?;
        match (kind, payload) {
            (EventKind::Ready, []) => Ok(Self::Ready),
            (EventKind::Stopping, []) => Ok(Self::Stopping),
            (EventKind::Tick, bytes) => Ok(Self::Tick {
                elapsed_ns: u64::from_le_bytes(
                    bytes.try_into().map_err(|_| Error::new(BAD_ARGUMENT))?,
                ),
            }),
            _ => Err(Error::new(BAD_ARGUMENT)),
        }
    }
}

/// Implemented entirely on the Rust side of the DLL. Each admitted owner has
/// its own instance. Handlers are serialized on HOST; no Rust object is laid
/// out by the host, and subscriptions borrow state only up to the host sweep.
pub trait Plugin: Default + 'static {
    /// Declare the runtime events this instance wants. Registration is staged
    /// during initialise and becomes visible only after activation commits.
    const EVENTS: &'static [EventKind] = &[];

    fn initialise(&mut self, _host: &Host<'_>) -> Result<()> {
        Ok(())
    }
    fn activate(&mut self, host: &Host<'_>) -> Result<()>;
    fn event(&mut self, _host: &Host<'_>, _event: Event) -> Result<()> {
        Ok(())
    }
    fn deactivate(&mut self, _host: &Host<'_>) -> Result<()> {
        Ok(())
    }
    fn retire(&mut self, _host: &Host<'_>) -> Result<()> {
        Ok(())
    }
}

struct Instance<P> {
    bindings: Bindings,
    plugin: P,
}

/// Storage for the generated static descriptor. Its only borrowed bytes come
/// from the immutable, static ID supplied to `new`; the slots are code pointers.
#[doc(hidden)]
pub struct Descriptor(ExtensionDesc);

// SAFETY: No safe API can replace the immutable descriptor or mutate its pointees.
unsafe impl Sync for Descriptor {}

impl Descriptor {
    pub const fn new<P: Plugin>(id: &'static str) -> Self {
        let bytes = id.as_bytes();
        assert!(!bytes.is_empty() && bytes.len() <= 127);
        let mut index = 0;
        let mut after_separator = true;
        while index < bytes.len() {
            match bytes[index] {
                b'a'..=b'z' | b'0'..=b'9' => after_separator = false,
                b'-' | b'_' | b'.' if !after_separator => after_separator = true,
                _ => panic!("invalid SCO extension ID"),
            }
            index += 1;
        }
        assert!(!after_separator);
        Self(ExtensionDesc {
            size: size_of::<ExtensionDesc>() as u32,
            major: abi::ABI_MAJOR,
            max_minor: abi::ABI_MINOR,
            min_minor: 0,
            reserved16: 0,
            required_host_size: BASE_SIZE,
            id: Bytes {
                ptr: bytes.as_ptr(),
                len: bytes.len() as u32,
                reserved: 0,
            },
            initialise: Some(initialise::<P>),
            activate: Some(activate::<P>),
            deactivate: Some(deactivate::<P>),
            retire: Some(retire::<P>),
        })
    }
}

/// Export the single native discovery entry, descriptor and guarded callbacks.
/// Select `crate-type = ["cdylib"]` and `panic = "unwind"` in the crate's
/// workspace. Abort, process faults and foreign exceptions are not recoverable.
#[macro_export]
macro_rules! export_plugin {
    (id = $id:literal, plugin = $plugin:ty $(,)?) => {
        #[doc(hidden)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn sco_extension_query(
            offer: *const $crate::__export::AbiOffer,
            out: *mut *const $crate::__export::ExtensionDesc,
        ) -> $crate::ResultCode {
            static DESCRIPTOR: $crate::__export::Descriptor =
                $crate::__export::Descriptor::new::<$plugin>($id);
            // SAFETY: The native loader supplies the ABI discovery arguments.
            unsafe { $crate::__export::query(&DESCRIPTOR, offer, out) }
        }
    };
}

/// # Safety
/// `offer` and `out` must satisfy the ABI discovery pointer and non-aliasing contract.
#[doc(hidden)]
pub unsafe fn query(
    descriptor: &'static Descriptor,
    offer: *const AbiOffer,
    out: *mut *const ExtensionDesc,
) -> ResultCode {
    boundary(|_| {
        if out.is_null() || !out.is_aligned() {
            return Err(Error::new(BAD_ARGUMENT));
        }
        unsafe { out.write(ptr::null()) };
        if !unsafe {
            abi::has_prefix(
                offer.cast(),
                size_of::<AbiOffer>() as u32,
                align_of::<AbiOffer>(),
            )
        } {
            return Err(Error::new(BAD_ARGUMENT));
        }
        if unsafe { (*offer).major } != descriptor.0.major
            || unsafe { (*offer).max_minor } < descriptor.0.min_minor
        {
            return Err(Error::new(VERSION_INCOMPATIBLE));
        }
        unsafe { out.write(&descriptor.0) };
        Ok(())
    })
}

type Context = Cell<Option<Bindings>>;

fn boundary(action: impl FnOnce(&Context) -> Result<()>) -> ResultCode {
    let context = Context::new(None);
    match catch_unwind(AssertUnwindSafe(|| match action(&context) {
        Ok(()) => OK,
        Err(error) => {
            if let (Some(bindings), Some(text)) = (context.get(), error.diagnostic()) {
                bindings.failure_text(text);
            }
            error.code()
        }
    })) {
        Ok(code) => code,
        Err(payload) => {
            report_panic(context.get(), payload);
            EXTENSION_FAILED
        }
    }
}

fn report_panic(context: Option<Bindings>, payload: Box<dyn Any + Send>) {
    let text = if let Some(text) = payload.downcast_ref::<&'static str>() {
        *text
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.as_str()
    } else {
        // An arbitrary destructor can panic, invoke extension code, or require
        // the failing instance. Retain that payload; never run it in translation.
        mem::forget(payload);
        if let Some(binding) = context {
            binding.failure_text("Rust panic with non-string payload");
        }
        return;
    };
    if let Some(binding) = context {
        binding.failure_text(text);
    }
    // Only Box<String> or Box<&'static str> can reach this drop.
}

unsafe extern "C" fn initialise<P: Plugin>(
    host: *const HostApi,
    owner: Handle,
    out: *mut *mut c_void,
) -> ResultCode {
    let mut pending = ptr::null_mut();
    let code = boundary(|context| {
        if out.is_null() || !out.is_aligned() {
            return Err(Error::new(BAD_ARGUMENT));
        }
        // The ABI calls with a NULL output, and requires NULL on failure.
        unsafe { out.write(ptr::null_mut()) };
        let bindings = unsafe { Bindings::new(host, owner) }?;
        context.set(Some(bindings));
        let host = bindings.host();
        let instance = Box::into_raw(Box::new(Instance {
            bindings,
            plugin: P::default(),
        }));
        pending = instance;
        // Only this frame can enter the instance; no subscription is published yet.
        unsafe { &mut (*instance).plugin }
            .initialise(&host)
            .map_err(Error::callback_failure)?;
        let ctx = instance.cast();
        for kind in P::EVENTS {
            let contract = kind.contract();
            let (major, min_minor) = contract.version.parts();
            let desc = SubscriptionDesc {
                size: size_of::<SubscriptionDesc>() as u32,
                major,
                min_minor,
                id: Bytes::new(contract.id.as_bytes()),
                ctx,
                callback: Some(event::<P>),
            };
            // The unpublished subscription cannot enter on initialise failure.
            // On success its ctx is the same allocation delivered to retire.
            unsafe { host.subscribe(&desc) }.map_err(Error::callback_failure)?;
        }
        unsafe { out.write(ctx) };
        pending = ptr::null_mut();
        Ok(())
    });
    if !pending.is_null() {
        // On initialise failure the host must discard unpublished subscriptions. Drop state
        // after the first unwind is caught, so an author destructor cannot double-panic
        // while the shim translates the original failure.
        let _ = boundary(|_| {
            unsafe { drop(Box::from_raw(pending)) };
            Ok(())
        });
    }
    code
}

// SAFETY: The ABI host supplies the exact pointer returned by initialise, only
// during the owning instance's lifetime, with serialized non-reentrant entry.
unsafe fn with_instance<P: Plugin>(
    context: &Context,
    owner: Handle,
    state: *mut c_void,
    action: impl FnOnce(&mut P, &Host<'_>) -> Result<()>,
) -> Result<()> {
    let raw = state.cast::<Instance<P>>();
    if raw.is_null() || !raw.is_aligned() {
        return Err(Error::new(BAD_ARGUMENT));
    }
    let instance = unsafe { &mut *raw };
    if instance.bindings.owner != owner {
        return Err(Error::new(RETIRED));
    }
    context.set(Some(instance.bindings));
    action(&mut instance.plugin, &instance.bindings.host()).map_err(Error::callback_failure)
}

unsafe extern "C" fn activate<P: Plugin>(owner: Handle, state: *mut c_void) -> ResultCode {
    boundary(|context| unsafe { with_instance::<P>(context, owner, state, P::activate) })
}

unsafe extern "C" fn deactivate<P: Plugin>(owner: Handle, state: *mut c_void) -> ResultCode {
    boundary(|context| unsafe { with_instance::<P>(context, owner, state, P::deactivate) })
}

unsafe extern "C" fn event<P: Plugin>(
    owner: Handle,
    state: *mut c_void,
    _subscription: Handle,
    raw: *const abi::Event,
) -> ResultCode {
    boundary(|context| unsafe {
        with_instance::<P>(context, owner, state, |plugin, host| {
            plugin.event(host, Event::read(raw)?)
        })
    })
}

unsafe extern "C" fn retire<P: Plugin>(owner: Handle, state: *mut c_void) -> ResultCode {
    boundary(|context| {
        unsafe { with_instance::<P>(context, owner, state, P::retire) }?;
        let raw = state.cast::<Instance<P>>();
        // Only destroy the Rust state after successful retirement. Drop runs
        // inside the guard, before releasing storage, so a failed teardown does
        // not authorize unloading or retrying a partially destroyed object.
        unsafe {
            ptr::drop_in_place(raw);
            drop(Box::from_raw(raw.cast::<MaybeUninit<Instance<P>>>()));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn unknown_payload_is_not_dropped_while_translating_panic() {
        static DROPPED: AtomicBool = AtomicBool::new(false);
        struct Payload;
        impl Drop for Payload {
            fn drop(&mut self) {
                DROPPED.store(true, Ordering::SeqCst);
            }
        }
        let code = boundary(|_| std::panic::panic_any(Payload));
        assert_eq!(code, EXTENSION_FAILED);
        assert!(!DROPPED.load(Ordering::SeqCst));
    }

    #[test]
    fn refused_query_clears_output_without_constructing_plugin() {
        #[derive(Default)]
        struct Example;
        impl Plugin for Example {
            fn activate(&mut self, _: &Host<'_>) -> Result<()> {
                panic!("not a discovery callback")
            }
        }
        static DESC: Descriptor = Descriptor::new::<Example>("discovery-test");
        let mut offer = AbiOffer {
            size: size_of::<AbiOffer>() as u32,
            major: abi::ABI_MAJOR,
            max_minor: 0,
        };
        let mut out = ptr::null();
        assert_eq!(unsafe { query(&DESC, &offer, &mut out) }, OK);
        assert_eq!(unsafe { (*out).required_host_size }, abi::HOST_BASE_SIZE);
        offer.major += 1;
        assert_eq!(
            unsafe { query(&DESC, &offer, &mut out) },
            VERSION_INCOMPATIBLE
        );
        assert!(out.is_null());
    }
}
