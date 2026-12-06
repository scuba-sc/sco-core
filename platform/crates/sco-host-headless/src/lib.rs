// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in adapter for synthetic ABI conformance. Normal host launches use the binary.

#[cfg(feature = "conformance")]
mod conformance;

#[cfg(feature = "conformance")]
pub use conformance::conformance_host;
