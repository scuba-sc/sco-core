// SPDX-License-Identifier: GPL-3.0-only
//! Matched-source Rust provider boundary. This crate is not a stable Rust binary ABI.
//! Providers declare contracts and supply callbacks; the host owns admission, handles,
//! resource accounting, affinity enforcement and retirement.

pub use sco_abi as abi;
pub use sco_contracts as contracts;

use std::sync::Arc;

use abi::{HostApi, ProviderDesc};
use contracts::{Contract, Handle, InterfaceVersion};

/// The source interface revision, independent of ABI 2 and the provider's service versions.
/// A host serves requirements of its own major at or below its minor.
pub const PROVIDER_API_REVISION: InterfaceVersion = InterfaceVersion::new(1, 0).unwrap();

/// Host-supplied lookup using the authenticated consumer argument to an admitted invocation.
pub type ConsumerIdentity = dyn Fn(Handle) -> Option<Arc<str>> + Send + Sync;

/// Narrow host access belonging to one provider registration, not a host session.
#[derive(Clone)]
pub struct ProviderHost {
    table: &'static HostApi,
    consumer_id: Arc<ConsumerIdentity>,
}

impl ProviderHost {
    /// The host must scope `consumer_id` to this provider instance and its current admitted
    /// call. It returns `None` outside that call or for another consumer, not a default identity.
    pub fn new(table: &'static HostApi, consumer_id: Arc<ConsumerIdentity>) -> Self {
        Self { table, consumer_id }
    }

    /// Checked base ABI slots. Use the supplied self handle in a callback; the table is not
    /// an authority token and copying it does not keep a publication or lease callable.
    pub fn host_table(&self) -> &'static HostApi {
        self.table
    }

    /// Resolve the invocation's actual consumer to a durable namespace key, independent of
    /// the instance handle. Only valid during the corresponding admitted invoke callback.
    pub fn consumer_id(&self, consumer: Handle) -> Option<Arc<str>> {
        (self.consumer_id)(consumer)
    }
}

/// A composition-supplied provider staged through ordinary ABI publication.
///
/// Check `revision` before requesting a descriptor. Refusal does not publish, invoke or
/// transfer cookie ownership. The descriptor's method metadata is borrowed during publication;
/// typed request/response buffers are borrowed only for the corresponding call. Declared resource
/// limits in `Contract` use `(type, maximum live per consumer per publication)`. A successful
/// checked resource creation transfers its cookie to the host for at most one disposal attempt.
/// A refused creation leaves ownership with the provider; failed disposal does not authorize
/// freeing retained backing or retrying the callback.
///
/// # Safety
/// The implementer must keep all referenced metadata alive for publication and callback code and
/// context stable through confirmed retirement. HOST methods and disposal run on the host lane;
/// ANY methods must synchronize their own state. No unwind may cross an ABI callback boundary.
/// The host must keep the provider in stable storage from descriptor creation through confirmed
/// retirement, retain uncertain backing, and invoke only after successful publication and checks.
pub unsafe trait BuiltinProvider {
    fn id(&self) -> &'static str;
    fn contract(&self) -> &'static Contract;

    fn revision(&self) -> InterfaceVersion {
        PROVIDER_API_REVISION
    }

    fn descriptor(&mut self, host: &ProviderHost) -> ProviderDesc;
}
