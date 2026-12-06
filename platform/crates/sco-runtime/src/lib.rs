// SPDX-License-Identifier: GPL-3.0-only
//! Runtime-side owner lifecycle orchestration. Loader and provider selection are outside this
//! boundary; retiring an owner does not imply that its native module is safe to unload.

mod retirement;

pub use retirement::{retire_owner, PrivateState};

use sco_contracts::{Handle, VERSION_INCOMPATIBLE};
use sco_kernel::{CallbackOutcome, KResult, Kernel};
use sco_provider_api::{BuiltinProvider, ProviderHost, PROVIDER_API_REVISION};
use std::sync::Arc;

/// Stage a selected provider through the same checked publication call as a native extension.
/// The embedding host controls grants, activation, commit and eventual retirement.
///
/// # Safety
/// The provider must remain at a stable address, with its callbacks and private state alive,
/// through confirmed retirement of the owner. It must contain its own language failures.
pub unsafe fn stage_provider(
    kernel: &Kernel,
    owner: Handle,
    provider: &mut dyn BuiltinProvider,
) -> KResult<(Handle, CallbackOutcome)> {
    if !PROVIDER_API_REVISION.serves(provider.revision()) {
        return Err(VERSION_INCOMPATIBLE);
    }
    kernel.register_contract(provider.contract())?;
    let table = kernel.host_table();
    let host = ProviderHost::new(table, Arc::new(kernel.provider_owner_lookup(owner)));
    let desc = provider.descriptor(&host);
    let publish = table.interface_publish.expect("kernel publication slot");
    let mut publication = 0;
    // SAFETY: the caller retains provider and its callback context through owner retirement.
    let outcome =
        kernel.invoke_callback(owner, || unsafe { publish(owner, &desc, &mut publication) });
    Ok((publication, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sco_abi::ProviderDesc;
    use sco_contracts::{Contract, InterfaceVersion};

    struct ForeignRevision;

    // Never enters descriptor generation: the matched-source revision is incompatible.
    unsafe impl BuiltinProvider for ForeignRevision {
        fn id(&self) -> &'static str {
            "foreign"
        }

        fn contract(&self) -> &'static Contract {
            panic!("incompatible provider must be refused before reading its contract");
        }

        fn revision(&self) -> InterfaceVersion {
            InterfaceVersion::new(2, 0).unwrap()
        }

        fn descriptor(&mut self, _: &ProviderHost) -> ProviderDesc {
            panic!("incompatible provider must be refused before staging");
        }
    }

    #[test]
    fn incompatible_provider_is_refused_before_its_metadata_or_callbacks() {
        let kernel = Kernel::new();
        kernel
            .turn(|| {
                let owner = kernel.create_owner("foreign", &[], &[]).unwrap();
                kernel.begin_activation(owner).unwrap();
                // SAFETY: no callback can be staged by this incompatible provider.
                let result = unsafe { stage_provider(&kernel, owner, &mut ForeignRevision) };
                assert_eq!(result.unwrap_err(), VERSION_INCOMPATIBLE);
                // SAFETY: no extension state or provider backing has been published.
                unsafe { retire_owner(&kernel, owner, None) }.unwrap();
            })
            .unwrap();
    }
}
