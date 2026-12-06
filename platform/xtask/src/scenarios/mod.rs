// SPDX-License-Identifier: GPL-3.0-only

mod architecture_isolation;
mod c_plugin;
mod cli_workflow;
mod dependency_resolution;
mod empty_host;
mod incompatible_interface;
mod missing_capability;
mod packaging;
mod plugin_failure;
mod provider_substitution;
mod resource_retirement;
mod rust_plugin;

use crate::receipt::{Expectations, Subcases};
use crate::support::{Result, Suite};

pub(crate) struct Scenario {
    pub(crate) id: &'static str,
    pub(crate) cases: Expectations,
    pub(crate) run: fn(&Suite, &mut Subcases) -> Result<String>,
}

macro_rules! scenario {
    ($id:literal, $module:ident) => {
        Scenario {
            id: $id,
            cases: $module::CASES,
            run: $module::run,
        }
    };
}

pub(crate) const ALL: &[Scenario] = &[
    scenario!("empty-host", empty_host),
    scenario!("rust-plugin", rust_plugin),
    scenario!("c-plugin", c_plugin),
    scenario!("provider-substitution", provider_substitution),
    scenario!("missing-capability", missing_capability),
    scenario!("incompatible-interface", incompatible_interface),
    scenario!("resource-retirement", resource_retirement),
    scenario!("plugin-failure", plugin_failure),
    scenario!("dependency-resolution", dependency_resolution),
    scenario!("packaging", packaging),
    scenario!("cli-workflow", cli_workflow),
    scenario!("architecture-isolation", architecture_isolation),
];
