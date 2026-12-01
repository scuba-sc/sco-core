// SPDX-License-Identifier: GPL-3.0-only
use super::status::{evidence_state, stability, stability_context};
use crate::core::{Map, ToolError, Value};
use crate::registry::Discovery;

pub use super::search::search_api;

pub(super) fn symbol_for_args<'a>(d: &'a Discovery, args: &Map) -> Result<&'a Value, ToolError> {
    // The tool schemas require symbol_or_id to be a string.
    let key = args["symbol_or_id"]
        .as_str()
        .expect("validated symbol_or_id");
    d.catalogue().symbol(key)
}

fn source_header(entry: &Value) -> &str {
    // Catalogue validation requires a string header for records and tables.
    entry["source_header"]
        .as_str()
        .expect("validated source header")
}

const STATUS_CAVEAT: &str =
    "Language mappings describe source-backed exposure, not live availability. \
     Capability gating, signature resolution and game-session evidence are separate; \
     a source-matched status registry is static metadata and does not prove an operation worked in game. \
     Consult docs/game/status.md and the contract context. No works flag is inferred.";

pub fn get_symbol(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let record = symbol_for_args(d, args)?;
    let catalogue = d.catalogue();
    let table_context = record["table"]
        .as_str()
        .and_then(|name| catalogue.table(name))
        .cloned()
        .unwrap_or(Value::Null);
    Ok([
        ("record", record.clone()),
        ("table_context", table_context),
        ("contract_context", catalogue.contract_context().clone()),
        ("evidence_state", evidence_state(d, record)),
    ]
    .into_iter()
    .collect())
}

pub fn list_services(d: &Discovery, _args: &Map) -> Result<Value, ToolError> {
    let services = d
        .catalogue()
        .tables_sorted()
        .map(|(name, table)| {
            // Catalogue validation requires each table to have a member array.
            let members = table["members"]
                .as_array()
                .expect("validated table members");
            [
                ("table", Value::from(name)),
                ("service", table["service"].clone()),
                ("version", table["version"].clone()),
                ("size", table["size"].clone()),
                ("member_count", Value::from(members.len())),
                ("stability", stability(d, Some(name), source_header(table))),
            ]
            .into_iter()
            .collect()
        })
        .collect();
    Ok([
        ("services", Value::Array(services)),
        ("stability_context", stability_context(d)),
    ]
    .into_iter()
    .collect())
}

pub fn get_capability_status(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let record = symbol_for_args(d, args)?;
    Ok([
        ("language_mappings", record["language_mappings"].clone()),
        ("absent_capability", record["absent_capability"].clone()),
        ("limitations", record["limitations"].clone()),
        ("status_caveat", Value::from(STATUS_CAVEAT)),
        ("evidence_state", evidence_state(d, record)),
        (
            "stability",
            stability(d, record["table"].as_str(), source_header(record)),
        ),
        ("stability_context", stability_context(d)),
    ]
    .into_iter()
    .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sco_pyjson::dumps;
    use serde_json::json;

    use super::*;
    use crate::core::MemoryRoot;
    use crate::registry::testing::{catalogue_fixture, discovery};

    const NO_ROOT_REASON: &str =
        "No --repo-root: sdk/status_registry.json and docs/game/status.md are not read";

    fn no_root_stability_context() -> Value {
        json!({
            "document": "docs/stability.md",
            "game_source": "docs/game/status.md",
            "game_state": "unavailable",
            "source_binding": {"state": "unavailable", "matches_catalogue": false},
            "conclusions": [
                "stable: the table is never removed or changed incompatibly within SDK 2.x; it grows \
                 only at its tail behind a new minor version macro. Once a released SDK has carried the \
                 label it stays stable for the rest of SDK 2.x, whatever later evidence says. \
                 experimental: a later SDK minor may replace it with a new table under a distinct \
                 service name and its own header; the old name then stays published, marked \
                 deprecated, for at least one further SDK minor release. See docs/stability.md.",
                "The sco_api root table, plugin entry points and every sco.* host table are stable by \
                 that promise. A game-pack table's label (any include/sc_*.h table) is read from \
                 sdk/status_registry.json beneath --repo-root at server start; source_binding reports \
                 whether schema-2 registry bytes match this catalogue. Schema-1 status is unbound.",
                "unknown: no --repo-root, the status source is unavailable, refused or predates \
                 stability labels, or it has no entry for the table.",
                "Stability is not availability or evidence: a stable table's capability can be OFF \
                 or answer SCO_UNAVAILABLE, and nothing here was run in game."
            ],
            "reason": NO_ROOT_REASON
        })
    }

    fn symbol_args(key: &str) -> Map {
        Map::from_iter([("symbol_or_id".to_owned(), Value::from(key))])
    }

    #[test]
    fn symbol_preserves_contract_order_and_uses_exact_keys() {
        let catalogue = catalogue_fixture();
        let d = discovery(&catalogue, None);
        let no_game = json!({
            "state": "not_applicable",
            "reason": "Game-independent contract; game-build evidence does not apply"
        });
        let expected = dumps(&json!({
            "record": catalogue["records"][0],
            "table_context": catalogue["tables"]["probe"],
            "contract_context": catalogue["contract_context"],
            "evidence_state": {
                "scope": "neutral",
                "contract_status": {"state": "documented", "source": "notes"},
                "default_runtime_state": {
                    "state": "unknown", "reason": "No machine-readable per-method default is recorded"
                },
                "sigcheck_receipt": no_game,
                "gameplay_receipt": no_game
            }
        }));

        for key in ["probe-read", "probe.read"] {
            let actual = get_symbol(&d, &symbol_args(key)).map(|reply| dumps(&reply));
            assert_eq!(actual.as_deref(), Ok(expected.as_str()));
        }
        assert_eq!(
            get_symbol(&d, &symbol_args("Probe.read")),
            Err(ToolError::new(
                "Unknown symbol or stable ID; use search_api"
            ))
        );
    }

    #[test]
    fn list_services_sorts_by_table_name_without_merging_services() {
        let mut catalogue = catalogue_fixture();
        let mut additional = catalogue["tables"]["probe"].clone();
        additional["members"] = json!(["read", "write"]);
        additional["size"] = json!(24);
        additional["version"] = json!(65_538);
        additional["service"] = json!("game.meter");
        catalogue["tables"]["a_secondary"] = additional;
        let d = discovery(&catalogue, None);
        let expected = json!({
            "services": [
                {"table": "a_secondary", "service": "game.meter", "version": 65538,
                 "size": 24, "member_count": 2, "stability": "stable"},
                {"table": "probe", "service": "example.probe", "version": 65537,
                 "size": 16, "member_count": 1, "stability": "stable"},
                {"table": "sc_meter_v1", "service": "game.meter", "version": 65537,
                 "size": 16, "member_count": 1, "stability": "unknown"}
            ],
            "stability_context": no_root_stability_context()
        });
        assert_eq!(
            list_services(&d, &Map::new()).map(|reply| dumps(&reply)),
            Ok(dumps(&expected))
        );
    }

    #[test]
    fn capability_reply_preserves_order_and_game_evidence_without_root() {
        let catalogue = catalogue_fixture();
        let d = discovery(&catalogue, None);
        let expected = json!({
            "language_mappings": catalogue["records"][1]["language_mappings"],
            "absent_capability": "Unavailable.",
            "limitations": ["Static contract."],
            "status_caveat": "Language mappings describe source-backed exposure, not live availability. \
                Capability gating, signature resolution and game-session evidence are separate; a \
                source-matched status registry is static metadata and does not prove an operation \
                worked in game. Consult docs/game/status.md and the contract context. No works flag \
                is inferred.",
            "evidence_state": {
                "scope": "game-pack",
                "contract_status": {"state": "documented", "source": "notes"},
                "default_runtime_state": {
                    "state": "unknown", "reason": "No machine-readable per-method default is recorded"
                },
                "sigcheck_receipt": {
                    "state": "unknown", "reason": "No per-method sigcheck receipt is recorded; see service_status"
                },
                "gameplay_receipt": {
                    "state": "unknown", "reason": "No machine-readable gameplay receipt exists; this server never reports in-game verification"
                },
                "service_status": {
                    "scope": "service",
                    "source": "docs/game/status.md",
                    "snapshot": "Read from --repo-root at server start; static metadata, not a running host",
                    "source_binding": {"state": "unavailable", "matches_catalogue": false},
                    "state": "unavailable",
                    "reason": NO_ROOT_REASON,
                    "rows": []
                }
            },
            "stability": "unknown",
            "stability_context": no_root_stability_context()
        });
        assert_eq!(
            get_capability_status(&d, &symbol_args("meter-sample")).map(|reply| dumps(&reply)),
            Ok(dumps(&expected))
        );
    }

    #[test]
    fn capability_stability_follows_the_record_header_and_optional_table() {
        const REGISTRY: &[u8] = br#"{
            "schema_version": 2, "about": "Synthetic status.",
            "services": [{
                "id": "probe", "kind": "service", "service": "example.probe",
                "header": "include/sc_probe_alias.h", "version": "1.1", "stability": "experimental",
                "capabilities": [{
                    "name": "read", "default": "OFF", "evidence": "Synthetic only",
                    "evidence_level": "synthetic_only"
                }]
            }]
        }"#;
        let root = Arc::new(MemoryRoot::new(&[("sdk/status_registry.json", REGISTRY)]));
        let mut catalogue = catalogue_fixture();
        let header = Value::from("include/sc_probe_alias.h");
        let mut alias = catalogue["tables"]["probe"].clone();
        alias["source_header"] = header.clone();
        catalogue["tables"]["probe_alt"] = alias;
        catalogue["records"][0]["source_header"] = header;
        let d = discovery(&catalogue, Some(root.clone()));
        let args = symbol_args("probe-read");
        assert_eq!(
            get_capability_status(&d, &args).map(|reply| reply["stability"].clone()),
            Ok(Value::from("experimental"))
        );

        let entry = &mut catalogue["records"][0];
        entry["kind"] = Value::from("entrypoint");
        for key in ["table", "member_extent", "table_size"] {
            entry[key] = Value::Null;
        }
        let d = discovery(&catalogue, Some(root));
        assert_eq!(
            get_symbol(&d, &args).map(|reply| reply["table_context"].clone()),
            Ok(Value::Null)
        );
        assert_eq!(
            get_capability_status(&d, &args).map(|reply| reply["stability"].clone()),
            Ok(Value::from("unknown"))
        );
    }
}
