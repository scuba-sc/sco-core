// SPDX-License-Identifier: GPL-3.0-only
//! Ordered SDK catalogue data and the lookup indexes shared by its tools.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use sco_pyjson::LoadError;

use crate::core::{
    absolute_path, codepoint_len, nonempty, open_readonly, py_strip, read_bounded, Map, ToolError,
    Value,
};
use crate::registry::StartupError;

const MAX_CATALOGUE: usize = 16 * 1024 * 1024;
const TOP_KEYS: [&str; 7] = [
    "schema_version",
    "sdk_version",
    "game_pack_version",
    "source_sha",
    "contract_context",
    "tables",
    "records",
];
const CONTEXT_KEYS: [&str; 4] = [
    "source",
    "reading_rules",
    "entrypoint_context",
    "remaining_gaps",
];
const TABLE_KEYS: [&str; 7] = [
    "source_header",
    "version_macro",
    "members",
    "size",
    "version",
    "service",
    "context",
];
const TEXT_FIELDS: [&str; 17] = [
    "id",
    "kind",
    "symbol",
    "service",
    "version_macro",
    "source_header",
    "signature",
    "since",
    "purpose",
    "buffer_contract",
    "ownership",
    "thread_affinity",
    "callback_context",
    "reentrancy",
    "results",
    "absent_capability",
    "cleanup",
];
const RECORD_FIELDS: [&str; 7] = [
    "table",
    "member_extent",
    "table_size",
    "examples",
    "tests",
    "limitations",
    "language_mappings",
];
const LANGUAGES: [&str; 4] = ["c", "cpp", "csharp", "lua"];
const COORDINATES: [&str; 3] = ["sdk_version", "game_pack_version", "source_sha"];

#[derive(Debug)]
pub struct Catalogue {
    raw: Value,
    path: Option<PathBuf>,
    records_by_key: HashMap<String, usize>,
    sorted_tables: Vec<String>,
    by_service: BTreeMap<String, Vec<usize>>,
    provenance: Value,
}

impl Catalogue {
    /// Load an operator-selected catalogue, following symlinks and keeping its lexical location.
    pub fn from_path(path: &Path) -> Result<Self, StartupError> {
        if path.as_os_str().is_empty() {
            return Err(io::Error::from(io::ErrorKind::NotFound).into());
        }
        if path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(StartupError::value("open: embedded null character in path"));
        }
        // Open the supplied path, not its lexical absolute spelling: `symlink/../file` can differ.
        let file = open_readonly(path, false)?;
        let raw = read_file(&file)?;
        let mut catalogue = Self::from_bytes(&raw)?;
        catalogue.path = Some(absolute_path(path)?);
        Ok(catalogue)
    }

    /// Load an embedded or otherwise supplied UTF-8 catalogue with the same size and schema gates.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, StartupError> {
        require(bytes.len() <= MAX_CATALOGUE, "Catalogue exceeds 16 MiB")?;
        Self::validate(sco_pyjson::loads(bytes).map_err(decoder_error)?)
    }

    fn validate(raw: Value) -> Result<Self, StartupError> {
        let object = raw
            .as_object()
            .ok_or_else(|| StartupError::value("Catalogue must be an object"))?;
        let schema = raw["schema_version"].as_u64();
        require(
            matches!(schema, Some(1 | 2)),
            "Unsupported catalogue schema_version; expected 1 or 2",
        )?;
        let bound = schema == Some(2);
        require(
            object.len() == TOP_KEYS.len() + usize::from(bound)
                && TOP_KEYS.iter().all(|key| object.contains_key(*key))
                && (!bound || object.contains_key("status_registry_sha256")),
            "Invalid catalogue keys",
        )?;
        if bound {
            require(
                lowercase_hex(&raw["status_registry_sha256"], 64),
                "Invalid status registry SHA-256",
            )?;
        }
        require(
            ["sdk_version", "game_pack_version"].iter().all(|&key| {
                raw[key]
                    .as_str()
                    .is_some_and(|text| !py_strip(text).is_empty() && codepoint_len(text) <= 128)
            }),
            "Invalid version coordinates",
        )?;
        require(lowercase_hex(&raw["source_sha"], 40), "Invalid source SHA")?;
        require(
            raw["contract_context"].as_object().is_some_and(|ctx| {
                exact_keys(ctx, &CONTEXT_KEYS) && ctx.values().all(Value::is_string)
            }),
            "Invalid contract context",
        )?;
        let tables = raw["tables"]
            .as_object()
            .filter(|tables| tables.len() <= 256)
            .ok_or_else(|| StartupError::value("Invalid tables"))?;
        for (name, table) in tables {
            validate_table(name, table)?;
        }
        let records = raw["records"]
            .as_array()
            .filter(|records| records.len() <= 5000)
            .ok_or_else(|| StartupError::value("Invalid records"))?;
        let mut records_by_key = HashMap::with_capacity(2 * records.len());
        for (index, record) in records.iter().enumerate() {
            validate_record(record, tables, index, &mut records_by_key)?;
        }
        let mut sorted_tables: Vec<_> = tables.keys().cloned().collect();
        sorted_tables.sort_unstable();
        let mut by_service = BTreeMap::<String, Vec<usize>>::new();
        for (index, name) in sorted_tables.iter().enumerate() {
            by_service
                .entry(text(&tables[name], "service").to_owned())
                .or_default()
                .push(index);
        }
        let mut provenance = Map::with_capacity(if bound { 5 } else { 4 });
        for key in [
            "schema_version",
            "sdk_version",
            "game_pack_version",
            "source_sha",
            "status_registry_sha256",
        ] {
            if let Some(value) = object.get(key) {
                provenance.insert(key.to_owned(), value.clone());
            }
        }
        Ok(Self {
            raw,
            path: None,
            records_by_key,
            sorted_tables,
            by_service,
            provenance: Value::Object(provenance),
        })
    }

    /// Original ordered JSON, without projections, normalization or added fields.
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    /// Lexical absolute catalogue path for adjacent indexes; absent for an in-memory catalogue.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The integer catalogue schema (1 or 2).
    pub fn schema_version(&self) -> u64 {
        // The schema gate accepts only exact integers 1 and 2.
        self.raw["schema_version"]
            .as_u64()
            .expect("validated schema version")
    }

    /// SDK version exactly as supplied, not a parsed semantic version.
    pub fn sdk_version(&self) -> &str {
        text(&self.raw, "sdk_version")
    }

    /// Game-pack version exactly as supplied.
    pub fn game_pack_version(&self) -> &str {
        text(&self.raw, "game_pack_version")
    }

    /// The catalogue's lowercase source commit identity.
    pub fn source_sha(&self) -> &str {
        text(&self.raw, "source_sha")
    }

    /// The required status-registry file digest on schema 2, absent on schema 1.
    pub fn status_registry_sha256(&self) -> Option<&str> {
        self.raw["status_registry_sha256"].as_str()
    }

    /// Ordered provenance object appended to every tool result.
    pub fn provenance(&self) -> &Value {
        &self.provenance
    }

    /// The three version/source coordinates in check_compatibility's response order.
    pub fn compatibility_coordinates(&self) -> Map {
        select(&self.raw, &COORDINATES)
    }

    /// The validated contract-reading context object in its original order.
    pub fn contract_context(&self) -> &Value {
        &self.raw["contract_context"]
    }

    /// Contract records in original catalogue order, without duplicate index entries.
    pub fn records(&self) -> &[Value] {
        // The records gate validated an array; raw is immutable after startup.
        self.raw["records"].as_array().expect("validated records")
    }

    /// Look up either a stable ID or a contract symbol with case-sensitive equality.
    pub fn record(&self, key: &str) -> Option<&Value> {
        self.records_by_key
            .get(key)
            .map(|&index| &self.records()[index])
    }

    /// Look up a contract, returning the shared get_symbol/get_example refusal on a miss.
    pub fn symbol(&self, key: &str) -> Result<&Value, ToolError> {
        self.record(key)
            .ok_or_else(|| ToolError::new("Unknown symbol or stable ID; use search_api"))
    }

    /// The catalogue-only fields of a capability result, before its live-independent evidence.
    pub fn capability_status(&self, key: &str) -> Result<Map, ToolError> {
        Ok(select(
            self.symbol(key)?,
            &["language_mappings", "absent_capability", "limitations"],
        ))
    }

    /// Table map in original insertion order, including all tables of repeated services.
    pub fn tables(&self) -> &Map {
        // The tables gate validated an object; raw is immutable after startup.
        self.raw["tables"].as_object().expect("validated tables")
    }

    /// Look up the table with an exact catalogue name.
    pub fn table(&self, name: &str) -> Option<&Value> {
        self.tables().get(name)
    }

    /// Named tables in the order used by list_services (Unicode name order).
    pub fn tables_sorted(&self) -> impl ExactSizeIterator<Item = (&str, &Value)> {
        let tables = self.tables();
        self.sorted_tables
            .iter()
            .map(move |name| (name.as_str(), &tables[name]))
    }

    /// Distinct service names, sorted by Unicode code point.
    pub fn services(&self) -> impl ExactSizeIterator<Item = &str> {
        self.by_service.keys().map(String::as_str)
    }

    /// Every table of one service, in table-name order; none for an unknown service.
    pub fn tables_for_service<'a>(
        &'a self,
        service: &str,
    ) -> impl Iterator<Item = (&'a str, &'a Value)> + 'a {
        let tables = self.tables();
        self.by_service
            .get(service)
            .into_iter()
            .flatten()
            .map(move |&index| {
                let name = &self.sorted_tables[index];
                (name.as_str(), &tables[name])
            })
    }

    /// The single table required for compatibility checks, or Python's ambiguity refusal.
    pub fn compatibility_table(&self, service: &str) -> Result<(&str, &Value), ToolError> {
        let mut tables = self.tables_for_service(service);
        match (tables.next(), tables.next()) {
            (Some(table), None) => Ok(table),
            _ => Err(ToolError::new(
                "Unknown or ambiguous service; use list_services",
            )),
        }
    }
}

fn read_file(file: &File) -> Result<Vec<u8>, StartupError> {
    #[cfg(windows)]
    require(
        winapi_util::file::typ(file)?.is_disk(),
        "Catalogue must be a regular file",
    )?;
    let info = file.metadata()?;
    if info.is_dir() {
        // On POSIX os.open accepts a directory, but os.fdopen('rb') refuses it before fstat.
        return Err(io::Error::from(io::ErrorKind::IsADirectory).into());
    }
    require(info.is_file(), "Catalogue must be a regular file")?;
    Ok(read_bounded(file, info.len(), MAX_CATALOGUE)?)
}

fn decoder_error(error: LoadError) -> StartupError {
    // RecursionError is not a ValueError: the launcher prints its class without the message.
    match error.python_class() {
        "RecursionError" => StartupError {
            class: "RecursionError".to_owned(),
            detail: None,
        },
        class => StartupError {
            class: class.to_owned(),
            detail: Some(error.message),
        },
    }
}

fn require(ok: bool, reason: &'static str) -> Result<(), StartupError> {
    if ok {
        Ok(())
    } else {
        Err(StartupError::value(reason))
    }
}

fn lowercase_hex(value: &Value, len: usize) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() == len
            && text
                .bytes()
                .all(|ch| ch.is_ascii_digit() || matches!(ch, b'a'..=b'f'))
    })
}

fn exact_keys(map: &Map, keys: &[&str]) -> bool {
    map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key))
}

fn text<'a>(object: &'a Value, key: &str) -> &'a str {
    // Callers use only fields previously validated as strings.
    object[key].as_str().expect("validated catalogue text")
}

fn select(object: &Value, keys: &[&str]) -> Map {
    keys.iter()
        .map(|&key| (key.to_owned(), object[key].clone()))
        .collect()
}

fn validate_table(name: &str, table: &Value) -> Result<(), StartupError> {
    require(
        !py_strip(name).is_empty()
            && table
                .as_object()
                .is_some_and(|map| exact_keys(map, &TABLE_KEYS)),
        "Invalid table keys",
    )?;
    require(
        table["size"].is_u64() && table["version"].is_u64(),
        "Invalid table coordinates",
    )?;
    require(
        table["members"].as_array().is_some_and(|members| {
            let mut seen = HashSet::with_capacity(members.len());
            members.iter().all(|member| {
                member
                    .as_str()
                    .is_some_and(|m| !py_strip(m).is_empty() && seen.insert(m))
            })
        }),
        "Invalid table members",
    )?;
    require(
        ["source_header", "version_macro", "service", "context"]
            .iter()
            .all(|&key| table[key].is_string()),
        "Invalid table text",
    )
}

fn validate_record(
    record: &Value,
    tables: &Map,
    index: usize,
    ids: &mut HashMap<String, usize>,
) -> Result<(), StartupError> {
    require(
        record.as_object().is_some_and(|object| {
            object.len() == TEXT_FIELDS.len() + RECORD_FIELDS.len()
                && TEXT_FIELDS
                    .iter()
                    .chain(&RECORD_FIELDS)
                    .all(|key| object.contains_key(*key))
        }),
        "Invalid record keys",
    )?;
    for key in TEXT_FIELDS {
        if !nonempty(&record[key]) {
            return Err(StartupError::value(format!("Invalid record text: {key}")));
        }
    }
    for key in ["id", "symbol"] {
        require(
            ids.insert(text(record, key).to_owned(), index).is_none(),
            "Duplicate catalogue identifier",
        )?;
    }
    match text(record, "kind") {
        "entrypoint" => require(
            ["table", "member_extent", "table_size"]
                .iter()
                .all(|&key| record[key].is_null()),
            "Invalid entrypoint layout",
        )?,
        "table-method" => {
            let (name, table) = record["table"]
                .as_str()
                .and_then(|name| tables.get_key_value(name))
                .ok_or_else(|| StartupError::value("Unknown record table"))?;
            let member = text(record, "symbol")
                .strip_prefix(name.as_str())
                .and_then(|suffix| suffix.strip_prefix('.'));
            // The referenced table's coordinates and member array have already been validated.
            let size = table["size"].as_u64().expect("validated table size");
            let members = table["members"]
                .as_array()
                .expect("validated table members");
            require(
                record["member_extent"]
                    .as_u64()
                    .is_some_and(|extent| extent <= size)
                    && record["table_size"].as_u64() == Some(size)
                    && record["service"] == table["service"]
                    && member
                        .is_some_and(|member| members.iter().any(|m| m.as_str() == Some(member))),
                "Invalid record layout",
            )?;
        }
        _ => return Err(StartupError::value("Invalid record kind")),
    }
    for key in ["examples", "tests", "limitations"] {
        require(
            record[key]
                .as_array()
                .is_some_and(|v| v.iter().all(nonempty)),
            "Invalid record array",
        )?;
    }
    let mappings = record["language_mappings"]
        .as_object()
        .filter(|map| exact_keys(map, &LANGUAGES))
        .ok_or_else(|| StartupError::value("Invalid language mappings"))?;
    // The record's tests passed the array gate above.
    let tests = record["tests"].as_array().expect("validated record tests");
    for mapping in mappings.values() {
        validate_mapping(mapping, tests)?;
    }
    Ok(())
}

fn validate_mapping(mapping: &Value, record_tests: &[Value]) -> Result<(), StartupError> {
    require(
        mapping.as_object().is_some_and(|object| {
            (exact_keys(object, &["status", "evidence"])
                || exact_keys(object, &["status", "evidence", "tests"]))
                && matches!(
                    mapping["status"].as_str(),
                    Some("direct" | "typed-wrapper" | "restricted" | "unsupported")
                )
        }),
        "Invalid mapping status",
    )?;
    let evidence = mapping["evidence"]
        .as_array()
        .filter(|values| !values.is_empty())
        .ok_or_else(|| StartupError::value("Missing language evidence"))?;
    require(
        evidence.iter().all(|e| {
            e.as_object().is_some_and(|map| {
                exact_keys(map, &["path", "token"]) && map.values().all(nonempty)
            })
        }),
        "Invalid language evidence",
    )?;
    if let Some(tests) = mapping.get("tests") {
        let tests = tests
            .as_array()
            .filter(|tests| {
                tests
                    .iter()
                    .all(|path| nonempty(path) && record_tests.contains(path))
            })
            .ok_or_else(|| StartupError::value("Invalid language tests"))?;
        require(
            mapping["status"] == "unsupported" || !tests.is_empty(),
            "Missing language tests",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // These tests unwrap only the known shape or expected success/error of their literal fixtures.
    fn fixture() -> Value {
        let mut data = crate::registry::testing::catalogue_fixture();
        let table = &data["tables"]["probe"];
        data["tables"] = json!({"secondary": table, "probe": table});
        data["records"].as_array_mut().unwrap().truncate(1);
        data["records"][0]["examples"] = json!(["../checked-at-call.c"]);
        data["schema_version"] = json!(2);
        data["status_registry_sha256"] = json!("b".repeat(64));
        data
    }

    fn from_json(value: &Value) -> Result<Catalogue, StartupError> {
        Catalogue::from_bytes(sco_pyjson::dumps(value).as_bytes())
    }

    fn refusal(input: Value, detail: &str) {
        assert_eq!(from_json(&input).unwrap_err(), StartupError::value(detail));
    }

    #[test]
    fn catalogue_preserves_data_and_indexes_the_shared_namespace() {
        let mut value = fixture();
        let mut entrypoint = value["records"][0].clone();
        entrypoint["id"] = json!("entry-id");
        entrypoint["symbol"] = json!("entry_symbol");
        entrypoint["kind"] = json!("entrypoint");
        for key in ["table", "member_extent", "table_size"] {
            entrypoint[key] = Value::Null;
        }
        let lua = entrypoint["language_mappings"]["lua"]
            .as_object_mut()
            .unwrap();
        lua["status"] = json!("unsupported");
        lua["tests"] = json!([]);
        entrypoint["language_mappings"]["cpp"]
            .as_object_mut()
            .unwrap()
            .remove("tests");
        value["records"].as_array_mut().unwrap().push(entrypoint);
        let catalogue = from_json(&value).unwrap();
        assert_eq!(
            sco_pyjson::dumps(catalogue.raw()),
            sco_pyjson::dumps(&value)
        );
        assert!(std::ptr::eq(
            catalogue.record("probe-read").unwrap(),
            catalogue.symbol("probe.read").unwrap()
        ));
        assert_eq!(
            catalogue.symbol("ENTRY-ID").unwrap_err().0,
            "Unknown symbol or stable ID; use search_api"
        );
        assert_eq!(catalogue.records()[1]["symbol"], "entry_symbol");
        assert_eq!(
            catalogue
                .tables()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["secondary", "probe"]
        );
        assert_eq!(
            catalogue
                .tables_for_service("example.probe")
                .map(|(n, _)| n)
                .collect::<Vec<_>>(),
            ["probe", "secondary"]
        );
        assert_eq!(
            catalogue
                .compatibility_table("example.probe")
                .unwrap_err()
                .0,
            "Unknown or ambiguous service; use list_services"
        );
        assert_eq!(catalogue.services().collect::<Vec<_>>(), ["example.probe"]);
        assert_eq!(
            catalogue.capability_status("entry-id").unwrap()["absent_capability"],
            "Unavailable."
        );
        assert_eq!(
            catalogue
                .compatibility_coordinates()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            COORDINATES
        );
        assert!(catalogue.path().is_none());
        value["schema_version"] = json!(1);
        value
            .as_object_mut()
            .unwrap()
            .shift_remove("status_registry_sha256");
        assert_eq!(from_json(&value).unwrap().status_registry_sha256(), None);
    }

    #[test]
    fn catalogue_rejects_every_structural_error_with_its_python_text() {
        let original = fixture();
        for (pointer, replacement, reason) in [
            ("", json!([]), "Catalogue must be an object"),
            (
                "/schema_version",
                json!(1.0),
                "Unsupported catalogue schema_version; expected 1 or 2",
            ),
            (
                "/schema_version",
                json!(true),
                "Unsupported catalogue schema_version; expected 1 or 2",
            ),
            ("/schema_version", json!(1), "Invalid catalogue keys"),
            (
                "/status_registry_sha256",
                json!("B".repeat(64)),
                "Invalid status registry SHA-256",
            ),
            (
                "/game_pack_version",
                json!("\u{1c}\u{3000}"),
                "Invalid version coordinates",
            ),
            (
                "/sdk_version",
                json!("é".repeat(129)),
                "Invalid version coordinates",
            ),
            ("/source_sha", json!("A".repeat(40)), "Invalid source SHA"),
            (
                "/contract_context/source",
                Value::Null,
                "Invalid contract context",
            ),
            ("/tables", json!([]), "Invalid tables"),
            (
                "/tables/probe",
                json!({"name":"probe"}),
                "Invalid table keys",
            ),
            (
                "/tables/probe/size",
                json!(true),
                "Invalid table coordinates",
            ),
            (
                "/tables/probe/version",
                json!(-1),
                "Invalid table coordinates",
            ),
            (
                "/tables/probe/members",
                json!(["read", "read"]),
                "Invalid table members",
            ),
            ("/tables/probe/context", Value::Null, "Invalid table text"),
            ("/records", json!({}), "Invalid records"),
            ("/records/0", json!({}), "Invalid record keys"),
            (
                "/records/0/ownership",
                json!(""),
                "Invalid record text: ownership",
            ),
            (
                "/records/0/id",
                json!("probe.read"),
                "Duplicate catalogue identifier",
            ),
            ("/records/0/kind", json!("other"), "Invalid record kind"),
            (
                "/records/0/kind",
                json!("entrypoint"),
                "Invalid entrypoint layout",
            ),
            ("/records/0/table", json!("missing"), "Unknown record table"),
            (
                "/records/0/member_extent",
                json!(17),
                "Invalid record layout",
            ),
            (
                "/records/0/table_size",
                json!(16.0),
                "Invalid record layout",
            ),
            (
                "/records/0/service",
                json!("other"),
                "Invalid record layout",
            ),
            (
                "/records/0/symbol",
                json!("probe.read.more"),
                "Invalid record layout",
            ),
            (
                "/records/0/limitations",
                json!(["\u{85}"]),
                "Invalid record array",
            ),
            (
                "/records/0/language_mappings",
                json!({}),
                "Invalid language mappings",
            ),
            (
                "/records/0/language_mappings/c/status",
                json!("raw"),
                "Invalid mapping status",
            ),
            (
                "/records/0/language_mappings/c/evidence",
                json!([]),
                "Missing language evidence",
            ),
            (
                "/records/0/language_mappings/c/evidence/0",
                json!({"token":"read"}),
                "Invalid language evidence",
            ),
            (
                "/records/0/language_mappings/c/tests",
                json!(["other"]),
                "Invalid language tests",
            ),
            (
                "/records/0/language_mappings/c/tests",
                json!([]),
                "Missing language tests",
            ),
        ] {
            let mut broken = original.clone();
            *broken.pointer_mut(pointer).unwrap() = replacement;
            refusal(broken, reason);
        }
        let mut huge = original.clone();
        huge["records"] = Value::Array(vec![Value::Null; 5001]);
        refusal(huge, "Invalid records");
        let mut many = original.clone();
        many["tables"] = Value::Object((0..257).map(|i| (i.to_string(), Value::Null)).collect());
        refusal(many, "Invalid tables");
        let mut collision = original;
        let mut next = collision["records"][0].clone();
        next["id"] = json!("probe.read");
        next["symbol"] = json!("unused");
        collision["records"].as_array_mut().unwrap().push(next);
        refusal(collision, "Duplicate catalogue identifier");
    }

    #[test]
    fn decoder_errors_preserve_exception_classes_and_python_positions() {
        for (raw, class, detail) in [
            (
                &b"\xff"[..],
                "UnicodeDecodeError",
                "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte",
            ),
            (
                &b"{}x"[..],
                "JSONDecodeError",
                "Extra data: line 1 column 3 (char 2)",
            ),
            (
                &b"{\"x\":1,\"x\":2}"[..],
                "ValueError",
                "Duplicate JSON object key",
            ),
            (&b"NaN"[..], "ValueError", "Non-finite JSON number"),
        ] {
            let err = Catalogue::from_bytes(raw).unwrap_err();
            assert_eq!(err.class, class);
            assert_eq!(err.detail.as_deref(), Some(detail));
        }
        let reserved = "\"\u{10f800}\"".as_bytes();
        let message = sco_pyjson::loads(reserved).unwrap_err().message;
        assert_eq!(
            Catalogue::from_bytes(reserved).unwrap_err(),
            StartupError::value(message)
        );
        let nested = format!(
            "{}0{}",
            "[".repeat(sco_pyjson::MAX_DEPTH + 1),
            "]".repeat(sco_pyjson::MAX_DEPTH + 1)
        );
        let err = Catalogue::from_bytes(nested.as_bytes()).unwrap_err();
        assert_eq!(err.class, "RecursionError");
        assert_eq!(err.detail, None);
        let too_big = vec![b' '; MAX_CATALOGUE + 1];
        assert_eq!(
            Catalogue::from_bytes(&too_big).unwrap_err(),
            StartupError::value("Catalogue exceeds 16 MiB")
        );
    }

    #[test]
    fn path_catalogue_keeps_lexical_location_and_omits_os_error_detail(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("catalogue.json");
        let missing = Catalogue::from_path(&path).unwrap_err();
        assert_eq!(missing.class, "FileNotFoundError");
        assert_eq!(missing.detail, None);
        std::fs::write(&path, sco_pyjson::dumps(&fixture()))?;
        assert_eq!(
            Catalogue::from_path(&path)?.path(),
            Some(absolute_path(&path)?.as_path())
        );
        let directory = Catalogue::from_path(dir.path()).unwrap_err();
        assert_eq!(
            directory.class,
            if cfg!(windows) {
                "PermissionError"
            } else {
                "IsADirectoryError"
            }
        );
        assert!(directory.detail.is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_nonregular_descriptor_is_refused_before_reading_it() -> io::Result<()> {
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;
        let (stream, _other) = UnixStream::pair()?;
        let file = File::from(OwnedFd::from(stream));
        assert_eq!(
            read_file(&file).unwrap_err(),
            StartupError::value("Catalogue must be a regular file")
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_character_device_is_not_a_catalogue() {
        assert_eq!(
            Catalogue::from_path(Path::new("NUL")).unwrap_err(),
            StartupError::value("Catalogue must be a regular file")
        );
    }
}
