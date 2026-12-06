// SPDX-License-Identifier: GPL-3.0-only

use sco_contracts::{INVENTORY, VERSION_INCOMPATIBLE};

use crate::receipt::Subcases;
use crate::support::host::{
    diagnostic, extension_row, extent, refused_before_lifecycle, FIXTURE, RESOLVER_REFUSAL,
};
use crate::support::{require, Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    (RESOLVER_REFUSAL, "PKG-010"),
    ("interface-version-refusal", "2"),
    ("descriptor-major-refusal", "2"),
    extent::SELECTED_MAP,
    extent::SELECTED_QUERY,
    extent::SELECTED_LIFECYCLE,
    extent::SIZE_REFUSAL,
];

fn interface_refusal(suite: &Suite, cases: &mut Subcases) -> Result<()> {
    let mut root = suite.scenario("incompatible-interface")?;
    root.install("incompatible-interface")?;
    let report = root.run_lab("version-mismatch", FIXTURE, Default::default(), cases)?;
    let interface = extension_row(&report, "incompatible-interface")?;
    cases.verify_extension(
        "interface-version-refusal",
        interface.result,
        interface,
        || {
            refused_before_lifecycle(&report, interface, VERSION_INCOMPATIBLE)?;
            require(
                interface.stage == "bindings"
                    && interface.execution_authorized
                    && interface.loaded_path.is_none(),
                format_args!("wrong interface stage {}", interface.stage),
            )?;
            diagnostic(interface, INVENTORY.id)?;
            diagnostic(interface, "2.1")?;
            diagnostic(interface, "2.0")
        },
    )
}

fn major_refusal(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    // The wrong-major DLL declares a compatible ABI in its manifest. It must make it through a
    // real lock and native admission before its actual discovery prefix is refused.
    let mut bootstrap = suite.scenario("incompatible-interface-bootstrap")?;
    bootstrap.install("wrong-abi")?;
    let report = bootstrap.run("descriptor-mismatch", &[], Default::default())?;
    let binary = extension_row(&report, "wrong-abi")?;
    cases.verify_extension("descriptor-major-refusal", binary.result, binary, || {
        refused_before_lifecycle(&report, binary, VERSION_INCOMPATIBLE)?;
        require(
            binary.stage == "query"
                && binary.loaded_path.is_some()
                && binary.unloaded
                && binary.execution_authorized,
            format_args!(
                "did not observe installed wrong-ABI DLL mapped, rejected at discovery and unloaded: stage={} mapped={} unloaded={} diagnostics={:?}",
                binary.stage, binary.loaded_path.is_some(), binary.unloaded, binary.diagnostics
            ),
        )?;
        diagnostic(binary, "descriptor ABI major")
    })?;
    Ok(binary.stage.clone())
}

fn size_refusal(suite: &Suite, cases: &mut Subcases) -> Result<()> {
    let mut root = suite.scenario("incompatible-interface-extent")?;
    root.install(extent::ID)?;
    extent::selected_control(&root, cases)
}

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let interface = interface_refusal(suite, cases);
    let major = major_refusal(suite, cases);
    let size = size_refusal(suite, cases);
    interface?;
    let stage = major?;
    size?;
    Ok(format!(
        "Live {} 2.0 refused the incompatible requirement at bindings, foreign-major discovery was refused at {stage}, and the queried 152-byte descriptor was refused by the base host; all returned {VERSION_INCOMPATIBLE} before lifecycle.",
        INVENTORY.id
    ))
}
