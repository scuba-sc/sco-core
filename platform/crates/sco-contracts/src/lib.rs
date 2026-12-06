// SPDX-License-Identifier: GPL-3.0-only
//! Portable, provider-independent SCO contracts.

use core::num::NonZeroU16;

/// An interface version. Major zero is reserved and is never a live interface.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct InterfaceVersion(NonZeroU16, u16);

impl InterfaceVersion {
    pub const fn new(major: u16, minor: u16) -> Option<Self> {
        match NonZeroU16::new(major) {
            Some(major) => Some(Self(major, minor)),
            None => None,
        }
    }

    pub const fn parts(self) -> (u16, u16) {
        (self.0.get(), self.1)
    }

    /// This publication can serve a requirement from the same major at or below its minor.
    pub const fn serves(self, required: Self) -> bool {
        self.0.get() == required.0.get() && self.1 >= required.1
    }
}

pub type ResultCode = u32;
pub type Handle = u64;

macro_rules! result_codes {
    ($($name:ident = $value:literal),+ $(,)?) => {
        $(pub const $name: ResultCode = $value;)+
        /// The public symbolic vocabulary. Future or unassigned numbers are not success.
        pub const RESULT_CODES: &[(&str, ResultCode)] = &[$((stringify!($name), $name)),+];
    };
}

result_codes! {
    OK = 0, CAPABILITY_MISSING = 1, VERSION_INCOMPATIBLE = 2, RETIRED = 3,
    EXTENSION_FAILED = 4, BAD_ARGUMENT = 5, NOT_FOUND = 6, PERMISSION_DENIED = 7,
    WRONG_CONTEXT = 8, BUFFER_TOO_SMALL = 9, LIMIT_EXCEEDED = 10, BUSY = 11,
    CANCELLED = 12, CLOSED = 13, FAILED = 14,
}

pub const CONTEXT_ANY: u32 = 0;
pub const CONTEXT_HOST: u32 = 1;

/// Method ordinals, scoped to an acquired `sco.kv` major 1 lease.
pub mod kv {
    pub const GET: u32 = 0;
    pub const SET: u32 = 1;
    pub const DELETE: u32 = 2;
}

/// Method ordinals, scoped to an acquired `game.inventory.read` major 2 lease.
pub mod inventory {
    pub const OPEN: u32 = 0;
    pub const COUNT: u32 = 1;
    pub const READ: u32 = 2;
    pub const CLOSE: u32 = 3;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contract {
    pub id: &'static str,
    pub major: u16,
    pub minor: u16,
    pub methods: &'static [Method],
    /// `(resource_type, max_live_per_consumer_per_publication)`; the host charges all of
    /// that consumer's leases together at resource admission, not at eventual disposal.
    pub resource_limits: &'static [(u32, u32)],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Method {
    pub id: &'static str,
    pub context: u32,
    /// A reviewed read or release eligible in the final HOST notification. Not wire metadata.
    pub stopping_safe: bool,
    pub since_minor: u16,
    /// A zero minimum means that the pointer MUST be null, not an optional record.
    pub request_min_size: u32,
    pub response_min_size: u32,
    /// Complete legal returns from the admitted implementation, including argument and resource
    /// checks made by its typed shim. Pre-dispatch host refusals are not provider returns.
    pub results: &'static [ResultCode],
}

// Typed shims reject malformed arguments and contain managed callback failures. A provider
// can also discover a retired instance/resource on its authenticated host-mediated route.
macro_rules! method {
    ($id:literal, $context:expr, $stopping_safe:literal, $req:literal, $res:literal $(, $result:ident)*) => {
        Method {
            id: $id, context: $context, stopping_safe: $stopping_safe, since_minor: 0,
            request_min_size: $req, response_min_size: $res,
            results: &[OK, BAD_ARGUMENT, EXTENSION_FAILED, RETIRED $(, $result)*],
        }
    };
}

/// Within the authenticated owner's selected store; no cross-owner key lookup.
pub static KV: Contract = Contract {
    id: "sco.kv",
    major: 1,
    minor: 0,
    resource_limits: &[],
    methods: &[
        method!(
            "get",
            CONTEXT_ANY,
            true,
            24,
            24,
            NOT_FOUND,
            BUFFER_TOO_SMALL,
            FAILED
        ),
        method!("set", CONTEXT_ANY, false, 40, 0, LIMIT_EXCEEDED, FAILED),
        method!("delete", CONTEXT_ANY, false, 24, 0, NOT_FOUND, FAILED),
    ],
};

/// Portable snapshot contract. A name and a layout grant neither a lease nor a game binding.
pub static INVENTORY: Contract = Contract {
    id: "game.inventory.read",
    major: 2,
    minor: 0,
    resource_limits: &[(1, 64)],
    methods: &[
        method!(
            "open",
            CONTEXT_HOST,
            false,
            24,
            16,
            NOT_FOUND,
            FAILED,
            LIMIT_EXCEEDED,
            CLOSED
        ),
        method!("count", CONTEXT_HOST, true, 16, 8, LIMIT_EXCEEDED),
        method!(
            "read",
            CONTEXT_HOST,
            true,
            16,
            24,
            LIMIT_EXCEEDED,
            NOT_FOUND,
            BUFFER_TOO_SMALL
        ),
        method!("close", CONTEXT_HOST, true, 16, 0),
    ],
};

/// Core runtime events are host-produced, delivered on the HOST lane, and their bytes are
/// borrowed for the current callback only. These records do not grant extension emission.
pub mod runtime_event {
    use super::InterfaceVersion;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Payload {
        Empty,
        /// `elapsed_ns` at offset 0, unsigned little-endian nanoseconds; the first tick is 0.
        ElapsedNanoseconds,
    }

    impl Payload {
        pub const fn width(self) -> u32 {
            match self {
                Self::Empty => 0,
                Self::ElapsedNanoseconds => 8,
            }
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub struct EventContract {
        pub id: &'static str,
        pub version: InterfaceVersion,
        pub phase: &'static str,
        pub payload: Payload,
    }

    pub const READY: EventContract = EventContract {
        id: "sco.runtime.ready",
        version: InterfaceVersion::new(1, 0).unwrap(),
        phase: "once after the initial activation pass",
        payload: Payload::Empty,
    };
    pub const TICK: EventContract = EventContract {
        id: "sco.runtime.tick",
        version: InterfaceVersion::new(1, 0).unwrap(),
        phase: "during a running HOST turn",
        payload: Payload::ElapsedNanoseconds,
    };
    pub const STOPPING: EventContract = EventContract {
        id: "sco.runtime.stopping",
        version: InterfaceVersion::new(1, 0).unwrap(),
        phase: "final live notification",
        payload: Payload::Empty,
    };
}

#[cfg(test)]
mod tests {
    use super::InterfaceVersion;

    #[test]
    fn compatibility_is_append_only_within_a_major() {
        let original = InterfaceVersion::new(2, 0).unwrap();
        let extended = InterfaceVersion::new(2, u16::MAX).unwrap();
        assert!(extended.serves(original));
        assert!(!original.serves(extended));
        assert!(!InterfaceVersion::new(3, 0).unwrap().serves(original));
        assert!(InterfaceVersion::new(0, u16::MAX).is_none());
    }
}
