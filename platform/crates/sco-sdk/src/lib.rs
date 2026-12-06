// SPDX-License-Identifier: GPL-3.0-only

//! Typed ABI 2 author API. The extension owns its Rust state; the host owns
//! native registrations and provider resources. All provider work goes through
//! checked host dispatch. A `Host` is available only within a managed callback.

mod export;
mod host;
mod interfaces;

pub use export::{Event, EventKind, Plugin};
pub use host::{Diagnostic, Host, Report};
pub use interfaces::{Interface, Kv, Lease, Version};
/// Raw ABI declarations for explicit FFI integrations.
pub use sco_abi as abi;
/// Public semantic records for extension-specific, typed interface projections.
pub use sco_contracts as contracts;
pub use sco_contracts::{
    ResultCode, BAD_ARGUMENT, BUFFER_TOO_SMALL, BUSY, CANCELLED, CAPABILITY_MISSING, CLOSED,
    EXTENSION_FAILED, FAILED, LIMIT_EXCEEDED, NOT_FOUND, OK, PERMISSION_DENIED, RETIRED,
    VERSION_INCOMPATIBLE, WRONG_CONTEXT,
};

#[doc(hidden)]
pub mod __export {
    pub use crate::export::{query, Descriptor};
    pub use sco_abi::{AbiOffer, ExtensionDesc};
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A numbered ABI refusal (including unknown future codes) or an author error.
#[derive(Debug)]
pub struct Error {
    code: ResultCode,
    detail: Option<String>,
    required_bytes: Option<usize>,
}

impl Error {
    /// Carry a numbered local refusal without reading the host diagnostic slot.
    pub fn from_code(code: ResultCode) -> Self {
        Self::new(code)
    }

    pub(crate) fn new(code: ResultCode) -> Self {
        Self {
            code,
            detail: None,
            required_bytes: None,
        }
    }

    /// Fail the current extension callback with author-supplied diagnostic text.
    pub fn failure(message: impl Into<String>) -> Self {
        Self {
            detail: Some(message.into()),
            ..Self::new(EXTENSION_FAILED)
        }
    }

    pub fn code(&self) -> ResultCode {
        self.code
    }

    /// The scoped host diagnostic, captured before any other host call, if available.
    pub fn diagnostic(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Required copy-out capacity on a short-buffer refusal.
    pub fn required_bytes(&self) -> Option<usize> {
        self.required_bytes
    }

    pub(crate) fn callback_failure(mut self) -> Self {
        if self.detail.is_none() {
            self.detail = Some(format!("Rust callback returned SCO result {}", self.code));
        }
        self.code = EXTENSION_FAILED;
        self
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SCO result {}", self.code)?;
        if let Some(text) = self.diagnostic() {
            write!(f, ": {text}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}
