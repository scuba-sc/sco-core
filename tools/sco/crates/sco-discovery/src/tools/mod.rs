// SPDX-License-Identifier: GPL-3.0-only
//! Tool implementations, one module per domain.
use crate::registry::Discovery;

pub mod catalogue_tools;
pub mod compat;
pub mod examples;
pub mod guides;
pub mod guides_build;
pub mod manifest;
pub mod natives;
pub mod scaffold;
pub mod scaffold_c;
pub mod scaffold_cpp;
pub mod scaffold_cs;
pub mod scaffold_spec;
pub mod scaffold_templates;
pub mod search;
pub mod status;
pub mod widgets;
pub mod workflows;

/// Repository-relative POSIX names of every file the tools can read beneath the root with this
/// catalogue, sorted and without repeats. The binary embeds the ones that exist.
pub fn root_inputs(d: &Discovery) -> Vec<String> {
    let mut names = status::root_inputs(d);
    names.extend(examples::root_inputs(d));
    names.extend(compat::root_inputs(d));
    names.extend(natives::root_inputs(d));
    names.extend(scaffold::root_inputs(d));
    names.extend(guides::root_inputs(d));
    names.sort();
    names.dedup();
    names
}
