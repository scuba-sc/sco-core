// SPDX-License-Identifier: GPL-3.0-only
//! Host controls for the portable synthetic vectors; no consumer operations are simulated.

use std::mem::ManuallyDrop;

use sco_abi::HostApi;
use sco_conformance::{Host, HostResult};
use sco_contracts::{runtime_event, Contract, Handle, ResultCode, OK};
use sco_kernel::Kernel;
use sco_runtime::{stage_provider, BuiltinProvider};

/// Stage a provider through the runtime's checked registration adapter for one synthetic case.
/// This harness does not load or qualify an installed extension.
pub fn conformance_host(
    provider: Box<dyn BuiltinProvider>,
    contract: &'static Contract,
) -> HostResult<impl Host> {
    let offered = provider.contract();
    let coordinate = |c: &Contract| (c.id, c.major, c.minor);
    if coordinate(offered) != coordinate(contract) {
        return Err(format!(
            "contract identity: expected {:?}, got {:?}",
            coordinate(contract),
            coordinate(offered)
        ));
    }
    let mut host = SyntheticHost {
        kernel: Kernel::new(),
        provider: ManuallyDrop::new(provider),
        publisher: 0,
        publication: 0,
        owners: Vec::new(),
    };
    if let Err(error) = host.publish(contract) {
        return match host.finish() {
            Ok(()) => Err(error),
            Err(clean) => Err(format!("{error}; teardown: {clean}")),
        };
    }
    Ok(host)
}

fn control<T>(where_: &str, result: Result<T, ResultCode>) -> HostResult<T> {
    result.map_err(|code| format!("{where_}: host returned {code}"))
}

struct SyntheticHost {
    kernel: Kernel,
    provider: ManuallyDrop<Box<dyn BuiltinProvider>>,
    publisher: Handle,
    publication: Handle,
    owners: Vec<Handle>,
}

impl SyntheticHost {
    fn publish(&mut self, contract: &'static Contract) -> HostResult {
        let k = &self.kernel;
        control(
            "provider turn",
            k.turn(|| {
                let owner = control(
                    "create provider",
                    k.create_owner(self.provider.id(), &[], &[(contract.id, contract.major)]),
                )?;
                self.publisher = owner;
                self.owners.push(owner);
                control("begin provider activation", k.begin_activation(owner))?;
                // SAFETY: The box stays pinned until confirmed retirement, including failure.
                let (publication, outcome) = control("stage provider", unsafe {
                    stage_provider(k, owner, self.provider.as_mut())
                })?;
                if outcome.code != OK || publication == 0 {
                    return Err(format!(
                        "publish: code {}, handle {publication}",
                        outcome.code
                    ));
                }
                self.publication = publication;
                control("commit provider", k.commit(owner))?;
                control(
                    "check exact binding",
                    k.check_binding(contract.id, contract.major, contract.minor),
                )?;
                Ok(())
            }),
        )?
    }
}

// SAFETY: All turns and callbacks belong to the checked runtime and the provider's box remains
// pinned until the publisher is confirmed retired. Drop retains state if retirement is uncertain.
unsafe impl Host for SyntheticHost {
    fn host_table(&self) -> &'static HostApi {
        self.kernel.host_table()
    }

    fn turn<T>(&self, action: impl FnOnce() -> T) -> HostResult<T> {
        control("host turn", self.kernel.turn(action))
    }

    fn owner(&mut self, id: &str, grants: &[&str]) -> HostResult<Handle> {
        let k = &self.kernel;
        control(
            "owner turn",
            k.turn(|| {
                let owner = control("create consumer", k.create_owner(id, grants, &[]))?;
                self.owners.push(owner);
                control("begin consumer activation", k.begin_activation(owner))?;
                control("commit consumer", k.commit(owner))?;
                Ok(owner)
            }),
        )?
    }

    fn withdraw(&self) -> HostResult {
        let withdraw = self
            .host_table()
            .interface_withdraw
            .ok_or("missing interface_withdraw")?;
        let code = self.turn(|| unsafe { withdraw(self.publisher, self.publication) })?;
        control(
            "uncontended interface_withdraw",
            if code == OK { Ok(()) } else { Err(code) },
        )
    }

    fn tick(&self) -> HostResult {
        self.turn(|| {
            control(
                "emit logical tick",
                self.kernel
                    .emit_host(runtime_event::TICK.id, &1u64.to_le_bytes()),
            )?;
            control("dispatch logical tick", self.kernel.drain())
        })?
    }

    fn retire(&mut self, owner: Handle) -> HostResult {
        self.turn(|| {
            control("close admission", self.kernel.begin_shutdown(owner))?;
            control("sweep and dispose", self.kernel.begin_retire(owner))?;
            control("finish retirement", self.kernel.finish_retire(owner))
        })??;
        self.owners.retain(|&h| h != owner);
        Ok(())
    }

    fn deny_method(&self, owner: Handle, contract: &'static Contract, ordinal: u32) -> HostResult {
        self.turn(|| {
            control(
                "method policy",
                self.kernel
                    .set_method_grant(owner, contract.id, ordinal, false),
            )
        })?
    }

    fn live_counts(&self, owner: Handle) -> (usize, usize) {
        let usage = self.kernel.usage(owner);
        (usage.leases, usage.resources)
    }

    fn disposed_resources(&self, owner: Handle) -> usize {
        self.kernel.disposed_resources(owner)
    }

    fn finish(&mut self) -> HostResult {
        while let Some(&owner) = self.owners.last() {
            self.retire(owner)?;
        }
        Ok(())
    }
}

impl Drop for SyntheticHost {
    fn drop(&mut self) {
        if self.owners.contains(&self.publisher) {
            // A panic or failed teardown leaves a callback potentially reachable. Retain
            // the provider and routing state rather than freeing either prematurely.
            std::mem::forget(self.kernel.clone());
        } else {
            // SAFETY: A provider that never obtained an owner or whose owner is retired
            // cannot be reached by callbacks.
            unsafe { ManuallyDrop::drop(&mut self.provider) };
        }
    }
}
