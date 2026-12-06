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
