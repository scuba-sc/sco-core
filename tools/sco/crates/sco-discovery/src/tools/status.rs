// SPDX-License-Identifier: GPL-3.0-only
use std::collections::HashMap;

use crate::catalogue::Catalogue;
use crate::core::{
    nonempty, py_isspace, py_strip, read_example, read_recorded_example_bytes, sha256_hex, Map,
    ToolError, Value, MAX_EXAMPLE,
};
use crate::registry::Discovery;

const REGISTRY_PATH: &str = "sdk/status_registry.json";
const REGISTRY_PARTS: &[&str] = &["sdk", "status_registry.json"];
const GAME_STATUS_PATH: &str = "docs/game/status.md";
const GAME_STATUS_PARTS: &[&str] = &["docs", "game", "status.md"];
const MAX_REGISTRY: usize = 1024 * 1024;
const HEADER: &str = "| Table | Version | Stability | Capability | Default | Evidence |";
const HEADER_V1: &str = "| Table | Version | Capability | Default | Evidence |";
const SEPARATOR: &str = "|---|---|---|---|---|---|";
const SEPARATOR_V1: &str = "|---|---|---|---|---|";
const ENTRY_KEYS: &[&str] = &[
    "id",
    "kind",
    "service",
    "header",
    "doc",
    "title",
    "version",
    "capabilities",
];
const CAP_KEYS: &[&str] = &[
    "name",
    "display",
    "methods",
    "default",
    "evidence_level",
    "evidence",
    "game_build",
    "sig_rows",
    "spike_ref",
    "evidence_source",
];

const STATUS_CAVEAT: &str = "Language mappings describe source-backed exposure, not live availability. \
    Capability gating, signature resolution and game-session evidence are separate; \
    a source-matched status registry is static metadata and does not prove an operation worked in game. \
    Consult docs/game/status.md and the contract context. No works flag is inferred.";
const SERVICE_CONCLUSIONS: &[&str] = &[
    "This is a static registry snapshot. It does not query a running host, service provider, or game.",
    "Each status row keeps its declared default and evidence tier; ON or a resolved signature does not prove gameplay.",
    "Use get_symbol for the callable contract. A status row with no method mapping does not add an SDK operation.",
];
const STABILITY_CONCLUSIONS: &[&str] = &[
    "stable: the table is never removed or changed incompatibly within SDK 2.x; it grows only at its tail behind a new minor version macro. \
    Once a released SDK has carried the label it stays stable for the rest of SDK 2.x, whatever later evidence says. \
    experimental: a later SDK minor may replace it with a new table under a distinct service name and its own header; the old name then \
    stays published, marked deprecated, for at least one further SDK minor release. See docs/stability.md.",
    "The sco_api root table, plugin entry points and every sco.* host table are stable by that promise. A game-pack table's label (any include/sc_*.h table) is read \
    from sdk/status_registry.json beneath --repo-root at server start; source_binding reports whether schema-2 registry bytes match this catalogue. Schema-1 status is unbound.",
    "unknown: no --repo-root, the status source is unavailable, refused or predates stability labels, or it has no entry for the table.",
    "Stability is not availability or evidence: a stable table's capability can be OFF or answer SCO_UNAVAILABLE, and nothing here was run in game.",
];

// Only looked up by name; responses enumerate tables in catalogue name order.
type Groups = HashMap<String, Group>;

struct Group {
    documented_version: Value,
    version_matches_catalogue: bool,
    stability: Option<&'static str>,
    rows: Vec<Map>,
}

impl Group {
    fn new(
        table: &Value,
        documented_version: Value,
        stability: Option<&'static str>,
        rows: Vec<Map>,
    ) -> Self {
        // Catalogue validation requires an integer; both parsers supply a version string.
        let version = table["version"].as_u64().expect("validated table version");
        let version_matches_catalogue = documented_version
            .as_str()
            .expect("validated documented version")
            .split_once('.')
            .is_some_and(|(major, minor)| {
                decimal_eq(major, version >> 16) && decimal_eq(minor, version & 0xffff)
            });
        Self {
            documented_version,
            version_matches_catalogue,
            stability,
            rows,
        }
    }

    fn append_fields(&self, result: &mut Map) {
        result.insert(
            "documented_version".to_owned(),
            self.documented_version.clone(),
        );
        result.insert(
            "version_matches_catalogue".to_owned(),
            self.version_matches_catalogue.into(),
        );
        result.insert("stability".to_owned(), self.stability.into());
        result.insert(
            "rows".to_owned(),
            Value::Array(self.rows.iter().cloned().map(Value::Object).collect()),
        );
    }
}

struct Status {
    source: &'static str,
    binding: Value,
    groups: Result<Groups, String>,
}

impl Status {
    fn unavailable(source: &'static str, binding: Value, reason: &str) -> Self {
        Self {
            source,
            binding,
            groups: Err(reason.to_owned()),
        }
    }
}

fn fields<const N: usize>(entries: [(&str, Value); N]) -> Map {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(fields(entries))
}

fn require(condition: bool, message: &'static str) -> Result<(), ToolError> {
    if condition {
        Ok(())
    } else {
        Err(ToolError::new(message))
    }
}

fn text<'a>(object: &'a Value, key: &str) -> &'a str {
    // Used only after the corresponding catalogue or status parser string gate.
    object[key].as_str().expect("validated text field")
}

fn decimal_eq(text: &str, expected: u64) -> bool {
    // Match the decimal rendering, not spellings such as +1 or 01.
    text.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && (text.len() == 1 || !text.starts_with('0'))
        && text.parse::<u64>() == Ok(expected)
}

fn posix_basename(path: &str) -> &str {
    // PurePosixPath.name discards redundant separators and "." but keeps "..".
    path.rsplit('/')
        .find(|part| !matches!(*part, "" | "."))
        .unwrap_or("")
}

fn by_service(tables: &Map) -> HashMap<&str, (&str, &Value)> {
    let mut result = HashMap::with_capacity(tables.len());
    // Iterate the original catalogue order, not tables_sorted().
    for (name, table) in tables {
        result.insert(text(table, "service"), (name.as_str(), table));
    }
    result
}

fn valid_default(value: &str) -> bool {
    matches!(value, "ON" | "OFF" | "none")
}

fn classify_evidence(evidence: &str) -> (&'static str, Option<&str>) {
    if let Some(rest) = evidence.strip_prefix("row resolved on ") {
        let build_len = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit() || *byte == b'.')
            .count();
        let (build, tail) = rest.split_at(build_len);
        if build.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && tail.starts_with(" (sigcheck)")
        {
            return ("row_resolved_sigcheck", Some(build));
        }
    }
    let level = match evidence {
        "OFF pending in-game confirmation" => "off_pending_in_game_confirmation",
        "BLOCKED" => "blocked",
        _ => "unclassified",
    };
    (level, None)
}

fn status_row(capability: Value, default: Value, evidence: Value) -> Map {
    // Both parsers validate evidence as text before rendering a row.
    let (level, game_build) = classify_evidence(evidence.as_str().expect("validated evidence"));
    let game_build = game_build.map(Value::from);
    let mut row = fields([
        ("capability", capability),
        ("default", default),
        ("evidence", evidence),
        ("evidence_level", level.into()),
    ]);
    if let Some(game_build) = game_build {
        row.insert("game_build".to_owned(), game_build);
    }
    row
}

fn legacy_table_link(cell: &str) -> Option<(&str, &str)> {
    let (service, tail) = cell.strip_prefix('`')?.split_once('`')?;
    let (header, tail) = tail.strip_prefix(" ([`")?.split_once('`')?;
    let target = tail.strip_prefix("](")?.strip_suffix("))")?;
    if service.is_empty()
        || header.is_empty()
        || header.contains('/')
        || target.is_empty()
        || target.chars().any(|ch| ch == ')' || py_isspace(ch))
    {
        return None;
    }
    Some((service, header))
}

fn legacy_cells<const N: usize>(line: &str) -> Result<[&str; N], ToolError> {
    let wrong_width = || ToolError::new(format!("service table row does not have {N} cells"));
    let mut cells = line.split('|').map(py_strip);
    let mut result = [""; N];
    for cell in &mut result {
        *cell = cells.next().ok_or_else(wrong_width)?;
    }
    if cells.next().is_some() {
        return Err(wrong_width());
    }
    Ok(result)
}

fn parse_game_status(text: &str, tables: &Map) -> Result<Groups, ToolError> {
    const HEADER_ERROR: &str = "service table header not found exactly once";
    // read_example has already converted CR and CRLF to LF. These are the
    // remaining Python str.splitlines boundaries, not the full whitespace set.
    let mut lines = text
        .split_terminator([
            '\n', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .map(py_strip);
    let labelled = lines
        .find_map(|line| match line {
            HEADER => Some(true),
            HEADER_V1 => Some(false),
            _ => None,
        })
        .ok_or_else(|| ToolError::new(HEADER_ERROR))?;
    require(
        !lines.clone().any(|line| matches!(line, HEADER | HEADER_V1)),
        HEADER_ERROR,
    )?;
    let separator = if labelled { SEPARATOR } else { SEPARATOR_V1 };
    require(
        lines.next() == Some(separator),
        "service table separator missing",
    )?;

    let by_service = by_service(tables);
    let mut groups = Groups::new();
    let mut current = None;
    let mut started = false;
    for line in lines.take_while(|line| line.starts_with('|')) {
        require(line.ends_with('|'), "unterminated service table row")?;
        // A lone "|" has an empty interior, so it fails the width check.
        let inner = line[1..].strip_suffix('|').unwrap_or("");
        let [table_cell, version, label, capability, default, evidence] = if labelled {
            legacy_cells(inner)?
        } else {
            let [table_cell, version, capability, default, evidence] = legacy_cells(inner)?;
            [table_cell, version, "", capability, default, evidence]
        };
        if table_cell.is_empty() {
            require(
                started && version.is_empty() && label.is_empty(),
                "continuation row without a table",
            )?;
        } else {
            require(!version.is_empty(), "service table row has no version")?;
            let stability = match label {
                "Stable" => Some("stable"),
                "Experimental" => Some("experimental"),
                "-" => None,
                "" if !labelled => None,
                _ => {
                    return Err(ToolError::new(
                        "service table row has no Stable, Experimental or - label",
                    ));
                }
            };
            current = None;
            started = true;
            let attributed = legacy_table_link(table_cell).and_then(|(service, header)| {
                by_service.get(service).copied().filter(|(_, table)| {
                    posix_basename(self::text(table, "source_header")) == header
                })
            });
            if let Some((name, table)) = attributed {
                require(
                    !groups.contains_key(name),
                    "service table repeats a service",
                )?;
                groups.insert(
                    name.to_owned(),
                    Group::new(table, version.into(), stability, Vec::new()),
                );
                current = Some(name);
            }
        }
        require(
            !capability.is_empty() && !evidence.is_empty() && valid_default(default),
            "unrecognized service table row",
        )?;
        if let Some(name) = current {
            // A current name is assigned only after inserting its group above.
            groups
                .get_mut(name)
                .expect("current group exists")
                .rows
                .push(status_row(
                    capability.into(),
                    default.into(),
                    evidence.into(),
                ));
        }
    }
    Ok(groups)
}

fn registry_row(mut cap: Value) -> Result<Map, ToolError> {
    require(
        cap.as_object()
            .is_some_and(|map| map.keys().all(|key| CAP_KEYS.contains(&key.as_str()))),
        "capability has unknown keys",
    )?;
    require(
        cap["default"].as_str().is_some_and(valid_default),
        "capability default is not ON, OFF or none",
    )?;
    require(
        matches!(
            cap["evidence_level"].as_str(),
            Some(
                "sigcheck_resolved"
                    | "in_game_verified"
                    | "off_pending_probe"
                    | "synthetic_only"
                    | "blocked"
                    | "undocumented"
            )
        ),
        "unknown evidence_level",
    )?;
    require(
        nonempty(&cap["evidence"]) && !text(&cap, "evidence").contains('|'),
        "capability evidence must be text",
    )?;
    require(
        cap["name"].is_null() || nonempty(&cap["name"]),
        "capability name must be text or null",
    )?;
    let display = cap.get("display");
    require(
        display.is_none_or(nonempty),
        "capability display must be text",
    )?;
    require(
        display.is_some() || !cap["name"].is_null(),
        "capability needs a name or display",
    )?;
    for key in ["methods", "sig_rows"] {
        if cap.get(key).is_some_and(|value| {
            !value
                .as_array()
                .is_some_and(|items| items.iter().all(nonempty))
        }) {
            return Err(ToolError::new(format!("{key} must be a list of text")));
        }
    }
    for key in ["game_build", "spike_ref", "evidence_source"] {
        if cap.get(key).is_some_and(|value| !nonempty(value)) {
            return Err(ToolError::new(format!("{key} must be text")));
        }
    }

    let cell = if display.is_some() {
        cap["display"].take()
    } else {
        let mut cell = format!("`{}`", text(&cap, "name"));
        if let Some(methods) = cap["methods"].as_array().filter(|items| !items.is_empty()) {
            cell.push_str(" (");
            for (index, method) in methods.iter().enumerate() {
                if index != 0 {
                    cell.push_str(", ");
                }
                cell.push('`');
                // Each method passed the nonempty-string gate above.
                cell.push_str(method.as_str().expect("validated method name"));
                cell.push('`');
            }
            cell.push(')');
        }
        cell.into()
    };
    let mut row = status_row(cell, cap["default"].take(), cap["evidence"].take());
    let declared_level = if cap["evidence_level"].as_str() == Some("in_game_verified") {
        "unclassified".into()
    } else {
        cap["evidence_level"].take()
    };
    row.insert("registry_evidence_level".to_owned(), declared_level);
    for key in [
        "name",
        "methods",
        "sig_rows",
        "spike_ref",
        "evidence_source",
    ] {
        if let Some(value) = cap.get_mut(key) {
            row.insert(key.to_owned(), value.take());
        }
    }
    Ok(row)
}

fn stable_since_is_tag(tag: &str) -> bool {
    let Some(version) = tag.strip_prefix("sdk-v") else {
        return false;
    };
    let mut parts = version.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    }) && parts.next().is_none()
}

fn registry_stability(entry: &Value, kind: &str) -> Result<Option<&'static str>, ToolError> {
    if kind == "signature_rows" {
        require(
            entry.get("stability").is_none() && entry.get("stable_since").is_none(),
            "signature_rows entry has a stability label",
        )?;
        return Ok(None);
    }
    let since = &entry["stable_since"];
    let (label, valid_since) = match entry["stability"].as_str() {
        Some("stable") => ("stable", since.as_str().is_some_and(stable_since_is_tag)),
        Some("experimental") => ("experimental", since.is_null()),
        _ => return Err(ToolError::new("stability is not stable or experimental")),
    };
    require(
        valid_since,
        "stable_since must name sdk-vX.Y.Z exactly when stability is stable",
    )?;
    Ok(Some(label))
}

fn parse_status_registry(raw: &[u8], tables: &Map) -> Result<Groups, ToolError> {
    let mut data = sco_pyjson::loads(raw).map_err(|error| ToolError::new(error.message))?;
    require(
        data.as_object().is_some_and(|map| {
            map.len() == 3
                && ["schema_version", "about", "services"]
                    .iter()
                    .all(|key| map.contains_key(*key))
        }),
        "unexpected top-level keys",
    )?;
    let schema = data["schema_version"].as_u64();
    require(
        matches!(schema, Some(1 | 2)),
        "unsupported schema_version; expected 1 or 2",
    )?;
    let labelled = schema == Some(2);
    let entries = match data["services"].take() {
        Value::Array(entries) if entries.len() <= 512 => entries,
        _ => {
            return Err(ToolError::new(
                "services must be a list of at most 512 entries",
            ))
        }
    };

    let by_service = by_service(tables);
    let mut groups = Groups::new();
    for mut entry in entries {
        require(
            entry.as_object().is_some_and(|map| {
                map.keys().all(|key| {
                    ENTRY_KEYS.contains(&key.as_str())
                        || (labelled && matches!(key.as_str(), "stability" | "stable_since"))
                })
            }),
            "entry has unknown keys",
        )?;
        let kind = match entry["kind"].as_str() {
            Some("service") => "service",
            Some("event_bus") => "event_bus",
            Some("signature_rows") => "signature_rows",
            _ => return Err(ToolError::new("unknown entry kind")),
        };
        require(
            ["id", "service", "version"]
                .iter()
                .all(|key| nonempty(&entry[*key])),
            "entry needs id, service and version",
        )?;
        let stability = if labelled {
            registry_stability(&entry, kind)?
        } else {
            None
        };
        let capabilities = match entry.get_mut("capabilities").map(Value::take) {
            Some(Value::Array(items)) if (1..=256).contains(&items.len()) => items,
            _ => return Err(ToolError::new("entry needs 1-256 capabilities")),
        };
        let rows = capabilities
            .into_iter()
            .map(registry_row)
            .collect::<Result<_, _>>()?;
        if kind != "service" {
            continue;
        }
        require(nonempty(&entry["header"]), "service entry has no header")?;
        let Some((name, table)) = by_service.get(text(&entry, "service")).copied() else {
            continue;
        };
        if posix_basename(text(table, "source_header")) != posix_basename(text(&entry, "header")) {
            continue;
        }
        require(!groups.contains_key(name), "registry repeats a service")?;
        groups.insert(
            name.to_owned(),
            Group::new(table, entry["version"].take(), stability, rows),
        );
    }
    Ok(groups)
}

fn status_binding(expected: Option<&str>, state: &str, observed: Option<String>) -> Value {
    let mut binding = fields([
        ("state", state.into()),
        ("matches_catalogue", (state == "matched").into()),
    ]);
    if let Some(expected) = expected {
        binding.insert(
            "catalogue_status_registry_sha256".to_owned(),
            expected.into(),
        );
    }
    if let Some(observed) = observed {
        binding.insert(
            "observed_status_registry_sha256".to_owned(),
            observed.into(),
        );
    }
    binding.into()
}

fn load_game_status(d: &Discovery) -> Status {
    let catalogue = d.catalogue();
    let expected = catalogue.status_registry_sha256();
    let binding = |state, observed| status_binding(expected, state, observed);
    let Some(root) = d.root() else {
        return Status::unavailable(
            GAME_STATUS_PATH,
            binding("unavailable", None),
            "No --repo-root: sdk/status_registry.json and docs/game/status.md are not read",
        );
    };
    match read_recorded_example_bytes(root, REGISTRY_PARTS, MAX_REGISTRY) {
        Ok(raw) => {
            let observed = sha256_hex(&raw);
            if expected.is_some_and(|expected| observed != expected) {
                return Status::unavailable(
                    REGISTRY_PATH,
                    binding("mismatch", Some(observed)),
                    "sdk/status_registry.json SHA-256 does not match the catalogue; status refused",
                );
            }
            let state = if expected.is_some() {
                "matched"
            } else {
                "unbound"
            };
            return Status {
                source: REGISTRY_PATH,
                binding: binding(state, Some(observed)),
                groups: parse_status_registry(&raw, catalogue.tables())
                    .map_err(|error| format!("sdk/status_registry.json refused: {error}")),
            };
        }
        Err(error) if error.is_not_found() => {}
        Err(_) => {
            return Status::unavailable(
                REGISTRY_PATH,
                binding("unavailable", None),
                "sdk/status_registry.json unreadable beneath --repo-root (symlink, not a regular file or over 1 MiB)",
            );
        }
    }
    if expected.is_some() {
        return Status::unavailable(
            REGISTRY_PATH,
            binding("unavailable", None),
            "sdk/status_registry.json is missing; the catalogue requires its matching registry",
        );
    }
    let groups = match read_example(root, GAME_STATUS_PARTS, MAX_EXAMPLE) {
        Ok(text) => parse_game_status(&text, catalogue.tables())
            .map_err(|error| format!("docs/game/status.md service table refused: {error}")),
        Err(_) => Err("docs/game/status.md unavailable beneath --repo-root".to_owned()),
    };
    Status {
        source: GAME_STATUS_PATH,
        binding: binding("unbound", None),
        groups,
    }
}

fn is_game_header(source_header: &str) -> bool {
    source_header.starts_with("include/sc_")
}

fn state_reason(state: &str, reason: &str) -> Value {
    object([("state", state.into()), ("reason", reason.into())])
}

fn stability_label(
    catalogue: &Catalogue,
    status: &Status,
    table: Option<(&str, &Value)>,
    source_header: &str,
) -> &'static str {
    if !is_game_header(source_header) {
        return "stable";
    }
    let (Ok(groups), Some((name, table))) = (&status.groups, table) else {
        return "unknown";
    };
    if let Some(label) = groups.get(name).and_then(|group| group.stability) {
        return label;
    }
    catalogue
        .tables_for_service(text(table, "service"))
        .filter(|(other, table)| *other != name && text(table, "source_header") == source_header)
        .find_map(|(other, _)| groups.get(other).and_then(|group| group.stability))
        .unwrap_or("unknown")
}

pub fn get_service_status(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    // The registry requires a string service argument before invoking this tool.
    let service = args["service"]
        .as_str()
        .expect("validated service argument");
    let catalogue = d.catalogue();
    let mut matches = catalogue.tables_for_service(service).peekable();
    if matches.peek().is_none() {
        return Err(ToolError::new("Unknown service; use list_services"));
    }

    let status = d.ext(load_game_status);
    let mut tables = Vec::new();
    let mut groups = Vec::new();
    let mut rows = Vec::new();
    let mut game = false;
    for (name, table) in matches {
        let header = text(table, "source_header");
        // Catalogue validation requires a members array for every table.
        let count = table["members"]
            .as_array()
            .expect("validated members")
            .len();
        tables.push(object([
            ("table", name.into()),
            ("version", table["version"].clone()),
            ("size", table["size"].clone()),
            ("member_count", count.into()),
            (
                "stability",
                stability_label(catalogue, &status, Some((name, table)), header).into(),
            ),
        ]));
        if is_game_header(header) {
            game = true;
            if let Some(group) = status
                .groups
                .as_ref()
                .ok()
                .and_then(|groups| groups.get(name))
            {
                let mut item = fields([("table", name.into())]);
                group.append_fields(&mut item);
                groups.push(Value::Object(item));
                rows.extend(group.rows.iter().map(|row| {
                    let mut item = fields([("table", name.into())]);
                    item.extend(row.iter().map(|(key, value)| (key.clone(), value.clone())));
                    Value::Object(item)
                }));
            }
        }
    }
    let mut summary = if game {
        let state = match &status.groups {
            Err(_) => "unavailable",
            Ok(_) if groups.is_empty() => "no_rows",
            Ok(_) => "rows_found",
        };
        let mut summary = fields([
            ("scope", "game-pack".into()),
            ("state", state.into()),
            ("source", status.source.into()),
            ("source_binding", status.binding.clone()),
        ]);
        if let Err(reason) = &status.groups {
            summary.insert("reason".to_owned(), reason.as_str().into());
        }
        summary
    } else {
        fields([
            ("scope", "neutral".into()),
            ("state", "not_applicable".into()),
            ("source", Value::Null),
            (
                "source_binding",
                object([
                    ("state", "not_applicable".into()),
                    ("matches_catalogue", Value::Null),
                ]),
            ),
        ])
    };
    summary.insert("groups".to_owned(), Value::Array(groups));
    summary.insert("rows".to_owned(), Value::Array(rows));
    Ok(object([
        ("service", service.into()),
        ("tables", Value::Array(tables)),
        ("service_status", Value::Object(summary)),
        ("status_caveat", STATUS_CAVEAT.into()),
        ("conclusions", SERVICE_CONCLUSIONS.into()),
    ]))
}

pub fn evidence_state(d: &Discovery, record: &Value) -> Value {
    let game = is_game_header(text(record, "source_header"));
    let mut state = fields([
        ("scope", if game { "game-pack" } else { "neutral" }.into()),
        (
            "contract_status",
            object([
                ("state", "documented".into()),
                ("source", d.catalogue().contract_context()["source"].clone()),
            ]),
        ),
        (
            "default_runtime_state",
            state_reason(
                "unknown",
                "No machine-readable per-method default is recorded",
            ),
        ),
    ]);
    if !game {
        let absent = state_reason(
            "not_applicable",
            "Game-independent contract; game-build evidence does not apply",
        );
        state.insert("sigcheck_receipt".to_owned(), absent.clone());
        state.insert("gameplay_receipt".to_owned(), absent);
        return Value::Object(state);
    }
    state.insert(
        "sigcheck_receipt".to_owned(),
        state_reason(
            "unknown",
            "No per-method sigcheck receipt is recorded; see service_status",
        ),
    );
    state.insert(
        "gameplay_receipt".to_owned(),
        state_reason(
            "unknown",
            "No machine-readable gameplay receipt exists; this server never reports in-game verification",
        ),
    );
    let status = d.ext(load_game_status);
    let mut service_status = fields([
        ("scope", "service".into()),
        ("source", status.source.into()),
        (
            "snapshot",
            "Read from --repo-root at server start; static metadata, not a running host".into(),
        ),
        ("source_binding", status.binding.clone()),
    ]);
    match &status.groups {
        Err(reason) => {
            service_status.insert("state".to_owned(), "unavailable".into());
            service_status.insert("reason".to_owned(), reason.as_str().into());
            service_status.insert("rows".to_owned(), Value::Array(Vec::new()));
        }
        Ok(groups) => match record["table"].as_str().and_then(|name| groups.get(name)) {
            Some(group) => {
                service_status.insert("state".to_owned(), "rows_found".into());
                group.append_fields(&mut service_status);
            }
            None => {
                service_status.insert("state".to_owned(), "no_rows".into());
                service_status.insert("rows".to_owned(), Value::Array(Vec::new()));
            }
        },
    }
    state.insert("service_status".to_owned(), Value::Object(service_status));
    Value::Object(state)
}

pub fn stability(d: &Discovery, table: Option<&str>, source_header: &str) -> Value {
    let catalogue = d.catalogue();
    let table = table.and_then(|name| catalogue.table(name).map(|table| (name, table)));
    stability_label(catalogue, &d.ext(load_game_status), table, source_header).into()
}

pub fn stability_context(d: &Discovery) -> Value {
    let status = d.ext(load_game_status);
    let game_state = if status.groups.is_ok() {
        "read"
    } else {
        "unavailable"
    };
    let mut context = fields([
        ("document", "docs/stability.md".into()),
        ("game_source", status.source.into()),
        ("game_state", game_state.into()),
        ("source_binding", status.binding.clone()),
        ("conclusions", STABILITY_CONCLUSIONS.into()),
    ]);
    if let Err(reason) = &status.groups {
        context.insert("reason".to_owned(), reason.as_str().into());
    }
    Value::Object(context)
}

pub fn startup(d: &Discovery) {
    drop(d.ext(load_game_status));
}

pub fn root_inputs(d: &Discovery) -> Vec<String> {
    let mut inputs = vec![REGISTRY_PATH.to_owned(), GAME_STATUS_PATH.to_owned()];
    if d.root()
        .is_some_and(|root| !root.lexists(&REGISTRY_PARTS[..1]))
    {
        inputs.push(REGISTRY_PARTS[1].to_owned());
    }
    inputs
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use sco_pyjson::dumps;

    use super::*;
    use crate::core::{MemoryRoot, RootError, RootFs};
    use crate::registry::testing::{catalogue_fixture, discovery};

    type Files = &'static [(&'static str, &'static [u8])];

    // Payloads and refusal messages below were captured from the Python reference
    // on the synthetic inputs used here.
    const REGISTRY: &[u8] = concat!(
        r#"{"schema_version":2,"about":null,"services":[{"id":"meter","kind":"service","service":"game.meter","#,
        r#""header":"other//sc_meter.h/.","version":"1.1","stability":"stable","stable_since":"sdk-v1.0.0","#,
        r#""capabilities":[{"name":"sample","methods":["read","peek"],"default":"ON","evidence_level":"in_game_verified","#,
        r#""evidence":"row resolved on 1.2. (sigcheck) receipt","game_build":"metadata-only","#,
        r#""sig_rows":["example.row"],"spike_ref":"trace","evidence_source":"notes"},"#,
        r#"{"name":null,"display":"Notice","default":"OFF","evidence_level":"off_pending_probe","evidence":"OFF pending in-game confirmation"},"#,
        r#"{"display":"Block","default":"none","evidence_level":"blocked","evidence":"BLOCKED"},"#,
        r#"{"display":"Claim","default":"ON","evidence_level":"in_game_verified","evidence":"claimed play"}]}]}"#,
        "\r\n",
    )
    .as_bytes();
    const REGISTRY_SHA: &str = "fb61e9b5117671ffebd9c848e642d07b6b24c42865487be8f75c136db607b80f";
    const WRONG_SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";
    const LEGACY: &[u8] = concat!(
        "intro\x0c\x1c | Table | Version | Capability | Default | Evidence | \r\n",
        "  |---|---|---|---|---| \r\n",
        "| `game.meter` ([`sc_meter.h`](where)) | 01.1 | Dial | OFF | BLOCKED |\u{85}",
        "| | | Spare | none | OFF pending in-game confirmation |\r",
        "end\r\n|broken",
    )
    .as_bytes();
    const WITH_REGISTRY: Files = &[(REGISTRY_PATH, REGISTRY), (GAME_STATUS_PATH, LEGACY)];
    const LEGACY_ONLY: Files = &[(GAME_STATUS_PATH, LEGACY)];
    const ROW_FIELDS: [&str; 4] = [
        concat!(
            r#""capability":"`sample` (`read`, `peek`)","default":"ON","evidence":"row resolved on 1.2. (sigcheck) receipt","#,
            r#""evidence_level":"row_resolved_sigcheck","game_build":"1.2.","registry_evidence_level":"unclassified","#,
            r#""name":"sample","methods":["read","peek"],"sig_rows":["example.row"],"spike_ref":"trace","evidence_source":"notes""#,
        ),
        r#""capability":"Notice","default":"OFF","evidence":"OFF pending in-game confirmation","evidence_level":"off_pending_in_game_confirmation","registry_evidence_level":"off_pending_probe","name":null"#,
        r#""capability":"Block","default":"none","evidence":"BLOCKED","evidence_level":"blocked","registry_evidence_level":"blocked""#,
        r#""capability":"Claim","default":"ON","evidence":"claimed play","evidence_level":"unclassified","registry_evidence_level":"unclassified""#,
    ];

    fn catalogue_with_digest(digest: Option<&str>) -> Value {
        let mut catalogue = catalogue_fixture();
        if let Some(digest) = digest {
            catalogue["schema_version"] = 2.into();
            catalogue["status_registry_sha256"] = digest.into();
        }
        catalogue
    }

    fn open(digest: Option<&str>, files: Files) -> Discovery {
        discovery(
            &catalogue_with_digest(digest),
            Some(Arc::new(MemoryRoot::new(files))),
        )
    }

    fn service(d: &Discovery, name: &str) -> Value {
        // Callers select one of the service names in the fixture.
        get_service_status(d, &fields([("service", name.into())])).expect("fixture service exists")
    }

    fn keys(result: &Value) -> Vec<&str> {
        // Each selected response is specified to be an object.
        result
            .as_object()
            .expect("ordered response object")
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn golden_rows(table: Option<&str>) -> String {
        let rows: Vec<_> = ROW_FIELDS
            .iter()
            .map(|row| match table {
                Some(table) => format!(r#"{{"table":"{table}",{row}}}"#),
                None => format!("{{{row}}}"),
            })
            .collect();
        format!("[{}]", rows.join(","))
    }

    fn matched_binding() -> String {
        format!(
            concat!(
                r#"{{"state":"matched","matches_catalogue":true,"catalogue_status_registry_sha256":"{sha}","#,
                r#""observed_status_registry_sha256":"{sha}"}}"#,
            ),
            sha = REGISTRY_SHA
        )
    }

    #[test]
    fn matched_registry_preserves_digest_rows_and_key_order() {
        let d = open(Some(REGISTRY_SHA), WITH_REGISTRY);
        let report = service(&d, "game.meter");
        assert_eq!(
            keys(&report),
            [
                "service",
                "tables",
                "service_status",
                "status_caveat",
                "conclusions"
            ],
        );
        assert_eq!(
            dumps(&report["tables"]),
            r#"[{"table":"sc_meter_v1","version":65537,"size":16,"member_count":1,"stability":"stable"}]"#,
        );
        let status = &report["service_status"];
        assert_eq!(
            dumps(status),
            format!(
                concat!(
                    r#"{{"scope":"game-pack","state":"rows_found","source":"sdk/status_registry.json","source_binding":{binding},"#,
                    r#""groups":[{{"table":"sc_meter_v1","documented_version":"1.1","version_matches_catalogue":true,"stability":"stable","rows":{group_rows}}}],"#,
                    r#""rows":{flat_rows}}}"#,
                ),
                binding = matched_binding(),
                group_rows = golden_rows(None),
                flat_rows = golden_rows(Some("sc_meter_v1")),
            ),
        );
        let context = stability_context(&d);
        assert_eq!(
            keys(&context),
            [
                "document",
                "game_source",
                "game_state",
                "source_binding",
                "conclusions"
            ],
        );
        assert_eq!(context["game_state"], "read");
        assert_eq!(dumps(&context["source_binding"]), matched_binding());
        assert_eq!(
            get_service_status(&d, &fields([("service", "GAME.meter".into())])),
            Err(ToolError::new("Unknown service; use list_services")),
        );
        assert_eq!(
            dumps(&service(&d, "example.probe")["service_status"]),
            r#"{"scope":"neutral","state":"not_applicable","source":null,"source_binding":{"state":"not_applicable","matches_catalogue":null},"groups":[],"rows":[]}"#,
        );
    }

    #[test]
    fn mismatched_and_missing_registries_do_not_fall_back_to_markdown() {
        let mismatch = service(&open(Some(WRONG_SHA), WITH_REGISTRY), "game.meter");
        assert_eq!(
            dumps(&mismatch["service_status"]),
            format!(
                concat!(
                    r#"{{"scope":"game-pack","state":"unavailable","source":"sdk/status_registry.json","source_binding":{{"state":"mismatch","matches_catalogue":false,"#,
                    r#""catalogue_status_registry_sha256":"{expected}","observed_status_registry_sha256":"{observed}"}},"#,
                    r#""reason":"sdk/status_registry.json SHA-256 does not match the catalogue; status refused","groups":[],"rows":[]}}"#,
                ),
                expected = WRONG_SHA,
                observed = REGISTRY_SHA,
            ),
        );
        let d = open(Some(REGISTRY_SHA), LEGACY_ONLY);
        let missing = service(&d, "game.meter");
        assert_eq!(
            dumps(&missing["service_status"]),
            format!(
                concat!(
                    r#"{{"scope":"game-pack","state":"unavailable","source":"sdk/status_registry.json","source_binding":{{"state":"unavailable","matches_catalogue":false,"#,
                    r#""catalogue_status_registry_sha256":"{sha}"}},"#,
                    r#""reason":"sdk/status_registry.json is missing; the catalogue requires its matching registry","groups":[],"rows":[]}}"#,
                ),
                sha = REGISTRY_SHA,
            ),
        );
        let context = stability_context(&d);
        assert_eq!(
            keys(&context),
            [
                "document",
                "game_source",
                "game_state",
                "source_binding",
                "conclusions",
                "reason"
            ],
        );
        assert_eq!(context["game_state"], "unavailable");
        assert_eq!(context["reason"], missing["service_status"]["reason"]);
    }

    #[test]
    fn unbound_registry_keeps_registry_as_its_source() {
        let d = open(None, WITH_REGISTRY);
        let report = service(&d, "game.meter");
        let status = &report["service_status"];
        assert_eq!(status["state"], "rows_found");
        assert_eq!(status["source"], REGISTRY_PATH);
        assert_eq!(
            dumps(&status["source_binding"]),
            format!(
                r#"{{"state":"unbound","matches_catalogue":false,"observed_status_registry_sha256":"{REGISTRY_SHA}"}}"#,
            ),
        );
        assert_eq!(dumps(&status["rows"]), golden_rows(Some("sc_meter_v1")));
    }

    #[test]
    fn missing_root_and_unreadable_sources_have_distinct_reasons() {
        let d = discovery(&catalogue_with_digest(Some(REGISTRY_SHA)), None);
        let report = service(&d, "game.meter");
        let status = &report["service_status"];
        assert_eq!(status["source"], "docs/game/status.md");
        assert_eq!(status["source_binding"]["state"], "unavailable");
        assert_eq!(
            status["reason"],
            "No --repo-root: sdk/status_registry.json and docs/game/status.md are not read",
        );
        let absent = service(&open(None, &[]), "game.meter");
        assert_eq!(
            dumps(&absent["service_status"]),
            concat!(
                r#"{"scope":"game-pack","state":"unavailable","source":"docs/game/status.md","source_binding":{"state":"unbound","matches_catalogue":false},"#,
                r#""reason":"docs/game/status.md unavailable beneath --repo-root","groups":[],"rows":[]}"#,
            ),
        );
        let unreadable = service(
            &open(
                None,
                &[
                    ("sdk/status_registry.json/child", b""),
                    (GAME_STATUS_PATH, LEGACY),
                ],
            ),
            "game.meter",
        );
        assert_eq!(
            dumps(&unreadable["service_status"]),
            concat!(
                r#"{"scope":"game-pack","state":"unavailable","source":"sdk/status_registry.json","source_binding":{"state":"unavailable","matches_catalogue":false},"#,
                r#""reason":"sdk/status_registry.json unreadable beneath --repo-root (symlink, not a regular file or over 1 MiB)","groups":[],"rows":[]}"#,
            ),
        );
    }

    #[test]
    fn matching_bad_utf8_is_refused_but_still_bound() {
        let d = open(
            Some("a8100ae6aa1940d0b663bb31cd466142ebbdbd5187131b92d93818987832eb89"),
            &[(REGISTRY_PATH, b"\xff"), (GAME_STATUS_PATH, LEGACY)],
        );
        let report = service(&d, "game.meter");
        let status = &report["service_status"];
        assert_eq!(status["state"], "unavailable");
        assert_eq!(status["source"], REGISTRY_PATH);
        assert_eq!(status["source_binding"]["state"], "matched");
        assert_eq!(
            status["reason"],
            "sdk/status_registry.json refused: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte",
        );
    }

    macro_rules! registry_doc {
        ($entries:expr) => {
            concat!(
                r#"{"schema_version":2,"about":null,"services":"#,
                $entries,
                "}"
            )
        };
    }

    macro_rules! registry_entry {
        ($attributes:literal, $capabilities:expr) => {
            concat!(
                r#"{"id":"meter","kind":"service","service":"game.meter","version":"1.1","#,
                $attributes,
                r#","capabilities":"#,
                $capabilities,
                "}",
            )
        };
    }

    macro_rules! sample_cap {
        () => {
            r#"[{"name":"sample","default":"ON","evidence_level":"synthetic_only","evidence":"note"}]"#
        };
    }

    macro_rules! experimental_entry {
        ($capabilities:expr) => {
            registry_entry!(
                r#""header":"sc_meter.h","stability":"experimental""#,
                $capabilities
            )
        };
    }

    macro_rules! registry_with_cap {
        ($capability:expr) => {
            registry_doc!(concat!(
                "[",
                experimental_entry!(concat!("[", $capability, "]")),
                "]",
            ))
        };
    }

    macro_rules! registry_files {
        ($json:expr) => {{
            const FILES: Files = &[
                (REGISTRY_PATH, ($json).as_bytes()),
                (GAME_STATUS_PATH, LEGACY),
            ];
            FILES
        }};
    }

    fn assert_registry_refusals(cases: &[(Files, &str)]) {
        for &(files, reason) in cases {
            let report = service(&open(None, files), "game.meter");
            let status = &report["service_status"];
            assert_eq!(status["state"], "unavailable", "{reason}");
            assert_eq!(status["source"], REGISTRY_PATH, "{reason}");
            assert_eq!(
                status["reason"],
                format!("sdk/status_registry.json refused: {reason}"),
            );
        }
    }

    #[test]
    fn registry_entry_errors_keep_python_check_order_and_text() {
        const CASES: &[(Files, &str)] = &[
            (registry_files!("[]"), "unexpected top-level keys"),
            (
                registry_files!(r#"{"schema_version":2.0,"about":null,"services":[]}"#),
                "unsupported schema_version; expected 1 or 2",
            ),
            (
                registry_files!(registry_doc!("{}")),
                "services must be a list of at most 512 entries",
            ),
            (
                registry_files!(registry_doc!(r#"[{"extra":1}]"#)),
                "entry has unknown keys",
            ),
            (
                registry_files!(registry_doc!(r#"[{"kind":"other"}]"#)),
                "unknown entry kind",
            ),
            (
                registry_files!(registry_doc!(
                    r#"[{"kind":"service","id":"\u001f","service":"game.meter","version":"1.1"}]"#
                )),
                "entry needs id, service and version",
            ),
            (
                registry_files!(registry_doc!(
                    r#"[{"kind":"signature_rows","id":"rows","service":"example.rows","version":"1.1","stability":null}]"#
                )),
                "signature_rows entry has a stability label",
            ),
            (
                registry_files!(registry_doc!(concat!(
                    "[",
                    registry_entry!(r#""stability":"other""#, "[]"),
                    "]",
                ))),
                "stability is not stable or experimental",
            ),
            (
                registry_files!(registry_doc!(concat!(
                    "[",
                    registry_entry!(
                        r#""stability":"stable","stable_since":"sdk-v1.2.3\n""#,
                        "[]"
                    ),
                    "]",
                ))),
                "stable_since must name sdk-vX.Y.Z exactly when stability is stable",
            ),
            (
                registry_files!(registry_doc!(concat!("[", experimental_entry!("[]"), "]"))),
                "entry needs 1-256 capabilities",
            ),
            (
                registry_files!(registry_doc!(concat!(
                    "[",
                    registry_entry!(r#""stability":"experimental""#, sample_cap!()),
                    "]",
                ))),
                "service entry has no header",
            ),
            (
                registry_files!(registry_doc!(concat!(
                    "[",
                    experimental_entry!(sample_cap!()),
                    ",",
                    experimental_entry!(sample_cap!()),
                    "]",
                ))),
                "registry repeats a service",
            ),
            (
                registry_files!(r#"{"schema_version":1,"about":0,"about":1,"services":[]}"#),
                "Duplicate JSON object key",
            ),
            (
                registry_files!(r#"{"schema_version":1,"about":NaN,"services":[]}"#),
                "Non-finite JSON number",
            ),
            (
                registry_files!("["),
                "Expecting value: line 1 column 2 (char 1)",
            ),
        ];
        assert_registry_refusals(CASES);
    }

    #[test]
    fn registry_capability_errors_are_not_skipped_for_unattributed_kinds() {
        const CASES: &[(Files, &str)] = &[
            (
                registry_files!(registry_with_cap!(r#"{"extra":1}"#)),
                "capability has unknown keys",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"default":"on","evidence_level":"wrong"}"#
                )),
                "capability default is not ON, OFF or none",
            ),
            (
                registry_files!(registry_doc!(
                    r#"[{"kind":"event_bus","id":"events","service":"example.events","version":"1.1","stability":"experimental","capabilities":[{"default":"ON","evidence_level":"wrong"}]}]"#
                )),
                "unknown evidence_level",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"default":"ON","evidence_level":"synthetic_only","evidence":"a|b"}"#
                )),
                "capability evidence must be text",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":false,"default":"ON","evidence_level":"synthetic_only","evidence":"note"}"#
                )),
                "capability name must be text or null",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":"sample","display":null,"default":"ON","evidence_level":"synthetic_only","evidence":"note"}"#
                )),
                "capability display must be text",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":null,"default":"ON","evidence_level":"synthetic_only","evidence":"note"}"#
                )),
                "capability needs a name or display",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":"sample","default":"ON","evidence_level":"synthetic_only","evidence":"note","methods":["\u001f"]}"#
                )),
                "methods must be a list of text",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":"sample","default":"ON","evidence_level":"synthetic_only","evidence":"note","sig_rows":"row"}"#
                )),
                "sig_rows must be a list of text",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":"sample","default":"ON","evidence_level":"synthetic_only","evidence":"note","game_build":null}"#
                )),
                "game_build must be text",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":"sample","default":"ON","evidence_level":"synthetic_only","evidence":"note","spike_ref":""}"#
                )),
                "spike_ref must be text",
            ),
            (
                registry_files!(registry_with_cap!(
                    r#"{"name":"sample","default":"ON","evidence_level":"synthetic_only","evidence":"note","evidence_source":1}"#
                )),
                "evidence_source must be text",
            ),
        ];
        assert_registry_refusals(CASES);
    }

    macro_rules! legacy_body {
        ($($line:literal),+ $(,)?) => {
            concat!(
                "| Table | Version | Capability | Default | Evidence |\n|---|---|---|---|---|\n",
                $($line),+
            )
        };
    }

    macro_rules! labelled_body {
        ($($line:literal),+ $(,)?) => {
            concat!(
                "| Table | Version | Stability | Capability | Default | Evidence |\n|---|---|---|---|---|---|\n",
                $($line),+
            )
        };
    }

    macro_rules! legacy_files {
        ($text:expr) => {{
            const FILES: Files = &[(GAME_STATUS_PATH, ($text).as_bytes())];
            FILES
        }};
    }

    #[test]
    fn legacy_rows_accept_both_table_formats_and_keep_their_labels() {
        let report = service(&open(None, LEGACY_ONLY), "game.meter");
        assert_eq!(
            dumps(&report["tables"]),
            r#"[{"table":"sc_meter_v1","version":65537,"size":16,"member_count":1,"stability":"unknown"}]"#,
        );
        assert_eq!(
            dumps(&report["service_status"]),
            concat!(
                r#"{"scope":"game-pack","state":"rows_found","source":"docs/game/status.md","source_binding":{"state":"unbound","matches_catalogue":false},"#,
                r#""groups":[{"table":"sc_meter_v1","documented_version":"01.1","version_matches_catalogue":false,"stability":null,"rows":["#,
                r#"{"capability":"Dial","default":"OFF","evidence":"BLOCKED","evidence_level":"blocked"},"#,
                r#"{"capability":"Spare","default":"none","evidence":"OFF pending in-game confirmation","evidence_level":"off_pending_in_game_confirmation"}]}],"#,
                r#""rows":[{"table":"sc_meter_v1","capability":"Dial","default":"OFF","evidence":"BLOCKED","evidence_level":"blocked"},"#,
                r#"{"table":"sc_meter_v1","capability":"Spare","default":"none","evidence":"OFF pending in-game confirmation","evidence_level":"off_pending_in_game_confirmation"}]}"#,
            ),
        );

        let d = open(
            None,
            legacy_files!(labelled_body!(
                "| `game.meter` ([`sc_meter.h`](bad\x1ftarget)) | 1.1 | - | Skipped | OFF | BLOCKED |\n",
                "| | | | Also skipped | OFF | BLOCKED |\n",
                "| `game.meter` ([`sc_meter.h`](where)) | 1.1 | Experimental | Dial | ON | note |\n",
            )),
        );
        assert_eq!(
            dumps(&service(&d, "game.meter")["service_status"]["groups"]),
            concat!(
                r#"[{"table":"sc_meter_v1","documented_version":"1.1","version_matches_catalogue":true,"stability":"experimental","#,
                r#""rows":[{"capability":"Dial","default":"ON","evidence":"note","evidence_level":"unclassified"}]}]"#,
            ),
        );
        assert_eq!(
            stability(&d, Some("sc_meter_v1"), "include/sc_meter.h"),
            "experimental"
        );
    }

    #[test]
    fn malformed_legacy_tables_refuse_all_rows_with_python_text() {
        const CASES: &[(Files, &str)] = &[
            (
                legacy_files!(legacy_body!(
                    "| `game.meter` ([`sc_meter.h`](where)) | 1.1 | Dial | ON | note |\n\n",
                    "| Table | Version | Capability | Default | Evidence |",
                )),
                "service table header not found exactly once",
            ),
            (
                legacy_files!("| Table | Version | Capability | Default | Evidence |\n|---|\n"),
                "service table separator missing",
            ),
            (
                legacy_files!(legacy_body!("| cut")),
                "unterminated service table row",
            ),
            (
                legacy_files!(legacy_body!("|")),
                "service table row does not have 5 cells",
            ),
            (
                legacy_files!(legacy_body!("| bogus | | Dial | ON | note |")),
                "service table row has no version",
            ),
            (
                legacy_files!(labelled_body!("| bogus | 1.1 | new | Dial | ON | note |")),
                "service table row has no Stable, Experimental or - label",
            ),
            (
                legacy_files!(legacy_body!(
                    "| `game.meter` ([`sc_meter.h`](where)) | 1.1 | Dial | ON | note |\n",
                    "| `game.meter` ([`sc_meter.h`](where)) | 1.1 | Dial | ON | note |\n",
                )),
                "service table repeats a service",
            ),
            (
                legacy_files!(legacy_body!("| | | Dial | ON | note |")),
                "continuation row without a table",
            ),
            (
                legacy_files!(legacy_body!("| bogus | 1.1 | Dial | on | note |")),
                "unrecognized service table row",
            ),
        ];
        for &(files, reason) in CASES {
            let report = service(&open(None, files), "game.meter");
            let status = &report["service_status"];
            assert_eq!(status["state"], "unavailable", "{reason}");
            assert_eq!(
                status["reason"],
                format!("docs/game/status.md service table refused: {reason}"),
            );
            assert_eq!(dumps(&status["rows"]), "[]");
        }
    }

    #[test]
    fn neutral_and_game_records_report_different_evidence() {
        let d = open(Some(REGISTRY_SHA), WITH_REGISTRY);
        assert_eq!(
            dumps(&evidence_state(&d, &d.catalogue().records()[0])),
            concat!(
                r#"{"scope":"neutral","contract_status":{"state":"documented","source":"notes"},"#,
                r#""default_runtime_state":{"state":"unknown","reason":"No machine-readable per-method default is recorded"},"#,
                r#""sigcheck_receipt":{"state":"not_applicable","reason":"Game-independent contract; game-build evidence does not apply"},"#,
                r#""gameplay_receipt":{"state":"not_applicable","reason":"Game-independent contract; game-build evidence does not apply"}}"#,
            ),
        );
        let game = evidence_state(&d, &d.catalogue().records()[1]);
        assert_eq!(
            dumps(&game),
            format!(
                concat!(
                    r#"{{"scope":"game-pack","contract_status":{{"state":"documented","source":"notes"}},"#,
                    r#""default_runtime_state":{{"state":"unknown","reason":"No machine-readable per-method default is recorded"}},"#,
                    r#""sigcheck_receipt":{{"state":"unknown","reason":"No per-method sigcheck receipt is recorded; see service_status"}},"#,
                    r#""gameplay_receipt":{{"state":"unknown","reason":"No machine-readable gameplay receipt exists; this server never reports in-game verification"}},"#,
                    r#""service_status":{{"scope":"service","source":"sdk/status_registry.json","snapshot":"Read from --repo-root at server start; static metadata, not a running host","#,
                    r#""source_binding":{binding},"state":"rows_found","documented_version":"1.1","version_matches_catalogue":true,"stability":"stable","rows":{rows}}}}}"#,
                ),
                binding = matched_binding(),
                rows = golden_rows(None),
            ),
        );
    }

    #[test]
    fn attribution_picks_last_table_but_stability_can_find_a_sibling() {
        let mut catalogue = catalogue_with_digest(Some(REGISTRY_SHA));
        let mut other = catalogue["tables"]["sc_meter_v1"].clone();
        other["source_header"] = "include/sc_other/sc_meter.h".into();
        catalogue["tables"]["sc_meter_alt"] = other;
        catalogue["tables"]["sc_meter_a"] = catalogue["tables"]["sc_meter_v1"].clone();
        let d = discovery(&catalogue, Some(Arc::new(MemoryRoot::new(WITH_REGISTRY))));
        let report = service(&d, "game.meter");
        assert_eq!(
            dumps(&report["tables"]),
            concat!(
                r#"[{"table":"sc_meter_a","version":65537,"size":16,"member_count":1,"stability":"stable"},"#,
                r#"{"table":"sc_meter_alt","version":65537,"size":16,"member_count":1,"stability":"unknown"},"#,
                r#"{"table":"sc_meter_v1","version":65537,"size":16,"member_count":1,"stability":"stable"}]"#,
            ),
        );
        assert_eq!(
            dumps(&report["service_status"]["rows"]),
            golden_rows(Some("sc_meter_a")),
        );
        let game = evidence_state(&d, &d.catalogue().records()[1]);
        assert_eq!(
            dumps(&game["service_status"]),
            format!(
                concat!(
                    r#"{{"scope":"service","source":"sdk/status_registry.json","snapshot":"Read from --repo-root at server start; static metadata, not a running host","#,
                    r#""source_binding":{binding},"state":"no_rows","rows":[]}}"#,
                ),
                binding = matched_binding(),
            ),
        );
        for (table, header, expected) in [
            (None, "include/probe.h", "stable"),
            (None, "include/sc_meter.h", "unknown"),
            (Some("missing"), "include/sc_meter.h", "unknown"),
            (Some("sc_meter_v1"), "include/sc_meter.h", "stable"),
            (
                Some("sc_meter_v1"),
                "include/sc_other/sc_meter.h",
                "unknown",
            ),
            (Some("sc_meter_a"), "include/sc_other/sc_meter.h", "stable"),
        ] {
            assert_eq!(stability(&d, table, header), expected, "{table:?} {header}");
        }
    }

    struct SwitchingRoot {
        refused: AtomicBool,
        before: MemoryRoot,
        after: MemoryRoot,
    }

    impl SwitchingRoot {
        fn current(&self) -> &MemoryRoot {
            if self.refused.load(Ordering::Relaxed) {
                &self.after
            } else {
                &self.before
            }
        }
    }

    impl RootFs for SwitchingRoot {
        fn read_bytes<'a>(
            &'a self,
            parts: &[&str],
            limit: usize,
        ) -> Result<Cow<'a, [u8]>, RootError> {
            self.current().read_bytes(parts, limit)
        }

        fn list_directory(&self, parts: &[&str]) -> Result<Vec<String>, RootError> {
            self.current().list_directory(parts)
        }

        fn lexists(&self, parts: &[&str]) -> bool {
            self.current().lexists(parts)
        }
    }

    #[test]
    fn startup_snapshots_success_and_refusal_from_archive_layout() {
        let root = Arc::new(SwitchingRoot {
            refused: AtomicBool::new(false),
            before: MemoryRoot::new(&[("status_registry.json", REGISTRY)]),
            after: MemoryRoot::new(&[("status_registry.json", b"[]")]),
        });
        let catalogue = catalogue_fixture();
        let accepted = discovery(&catalogue, Some(root.clone()));
        root.refused.store(true, Ordering::Relaxed);
        let refused = discovery(&catalogue, Some(root.clone()));

        let report = service(&accepted, "game.meter");
        assert_eq!(report["service_status"]["state"], "rows_found");
        assert_eq!(
            report["service_status"]["source"],
            "sdk/status_registry.json"
        );
        root.refused.store(false, Ordering::Relaxed);
        let report = service(&refused, "game.meter");
        assert_eq!(report["service_status"]["state"], "unavailable");
        assert_eq!(
            report["service_status"]["reason"],
            "sdk/status_registry.json refused: unexpected top-level keys",
        );
    }
}
