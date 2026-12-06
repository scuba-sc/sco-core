// SPDX-License-Identifier: GPL-3.0-only

use crate::receipt::Subcases;
use crate::support::host::{extension_row, hello, FIXTURE};
use crate::support::{Result, Suite};

pub(super) const CASES: &[(&str, &str)] = &[
    ("kv-inventory", "hello:kv=ready;inventory=amber,flint"),
    ("retirement", "retired"),
];

pub(super) fn run(suite: &Suite, cases: &mut Subcases) -> Result<String> {
    let mut root = suite.scenario("rust-plugin")?;
    root.install("hello-rust")?;
    let report = root.run("rust-consumer", FIXTURE, Default::default())?;
    let consumer = extension_row(&report, "hello-rust")?;
    let summary = consumer
        .observations
        .iter()
        .find(|s| s.starts_with("hello:kv="));
    cases.observe("kv-inventory", summary.map_or("missing", String::as_str))?;
    cases.verify_extension("retirement", &consumer.retirement, consumer, || {
        hello(&report).map(|_| ())
    })?;
    Ok(format!(
        "Verified standalone SDK-only hello-rust object {}; observed {:?}; disposed {} resources, retired and unloaded.",
        root.object("hello-rust")?.digest,
        consumer.observations,
        consumer.resources_disposed
    ))
}
