// SPDX-License-Identifier: GPL-3.0-only
use std::borrow::Cow;
use std::collections::HashMap;

use sco_pyjson::is_surrogate_stand_in;

use crate::core::{
    casefold, codepoint_len, nonempty, page, py_repr, py_strip, read_recorded_example, sha256_hex,
    Map, ToolError, Value,
};
use crate::registry::Discovery;

const NATIVE_INDEX: [&str; 2] = ["sdk", "native_index.json"];
const NATIVE_SOURCE: &str = "sdk/native_index.json";
const MAX_NATIVE_INDEX: usize = 4 * 1024 * 1024;
const NATIVE_KEYS: [&str; 5] = ["schema_version", "about", "tiers", "row_count", "entries"];
const NATIVE_ENTRY_KEYS: [&str; 5] = ["id", "subsystem", "hash", "tier", "source"];
const NATIVE_HASH: (&str, usize) = ("_0x", 16);
const TIER_KEYS: [&str; 4] = ["1", "2", "3", "4"];
const NATIVE_CONCLUSIONS: [&str; 4] = [
    concat!(
        "hash is _0x plus 16 hex digits of sha256('sco-core:native:' + id): ",
        "a stable symbolic name, not an address. The index records no pattern, mask, offset or address.",
    ),
    concat!(
        "tier comes from sdk/status_registry.json sig_rows: tier 2 means no registry ",
        "capability names the row, not that the row is unused.",
    ),
    "A registered row is not evidence that it resolves on any game build or that anything ran in game.",
    "Read from --repo-root at server start; not bound to the catalogue source_sha.",
];

struct NativeIndex {
    tiers: Map,
    entries: Vec<Value>,
    by_key: HashMap<String, usize>,
}

type NativeState = Result<NativeIndex, String>;

fn native_hash(identifier: &str) -> Result<String, String> {
    const DOMAIN: &str = "sco-core:native:";

    let mut chars = identifier.char_indices().enumerate();
    if let Some((position, (byte, first))) = chars.find(|&(_, (_, ch))| is_surrogate_stand_in(ch)) {
        // Python's strict UTF-8 encoding reports the first contiguous surrogate run.
        let start = DOMAIN.len() + position;
        let end = start
            + chars
                .take_while(|&(_, (_, ch))| is_surrogate_stand_in(ch))
                .count();
        let detail = if start == end {
            let quoted = py_repr(&identifier[byte..byte + first.len_utf8()]);
            format!("character {quoted} in position {start}")
        } else {
            format!("characters in position {start}-{end}")
        };
        return Err(format!(
            "'utf-8' codec can't encode {detail}: surrogates not allowed"
        ));
    }

    let mut input = String::with_capacity(DOMAIN.len() + identifier.len());
    input.push_str(DOMAIN);
    input.push_str(identifier);
    let (prefix, digits) = NATIVE_HASH;
    let mut hash = sha256_hex(input.as_bytes());
    hash.truncate(digits);
    hash.make_ascii_uppercase();
    hash.insert_str(0, prefix);
    Ok(hash)
}

fn require(ok: bool, reason: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| reason.to_owned())
}

fn exact_keys(map: &Map, keys: &[&str]) -> bool {
    map.len() == keys.len() && keys.iter().all(|&key| map.contains_key(key))
}

fn bounded_text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|text| !py_strip(text).is_empty() && codepoint_len(text) <= 256)
}

fn parse_entry(row: &Value) -> Result<(&str, String), String> {
    let entry = row
        .as_object()
        .filter(|entry| {
            entry.len() == NATIVE_ENTRY_KEYS.len() + usize::from(entry.contains_key("capability"))
                && NATIVE_ENTRY_KEYS.iter().all(|&key| entry.contains_key(key))
        })
        .ok_or_else(|| "entry keys".to_owned())?;
    let id = bounded_text(&entry["id"]).ok_or_else(|| "entry text".to_owned())?;
    require(
        bounded_text(&entry["subsystem"]).is_some() && bounded_text(&entry["source"]).is_some(),
        "entry text",
    )?;
    require(
        matches!(entry["tier"].as_u64(), Some(1..=4)),
        "entry tier must be 1-4",
    )?;
    let hash = native_hash(id)?;
    require(
        entry["hash"].as_str() == Some(hash.as_str()),
        "entry hash is not derived from its id",
    )?;
    require(
        entry.get("capability").is_none_or(|capability| {
            capability
                .as_array()
                .is_some_and(|names| !names.is_empty() && names.iter().all(nonempty))
        }),
        "entry capability",
    )?;
    Ok((id, hash))
}

fn parse_native_index(text: &str) -> NativeState {
    let mut data = match sco_pyjson::loads(text.as_bytes()).map_err(|error| error.message)? {
        Value::Object(data) if exact_keys(&data, &NATIVE_KEYS) => data,
        _ => return Err("unexpected top-level keys".to_owned()),
    };
    require(
        data["schema_version"].as_u64() == Some(1),
        "unsupported schema_version; expected 1",
    )?;
    let tiers = match data.remove("tiers") {
        Some(Value::Object(tiers))
            if exact_keys(&tiers, &TIER_KEYS) && tiers.values().all(nonempty) =>
        {
            tiers
        }
        _ => return Err("tiers must describe 1-4".to_owned()),
    };
    let entries = match data.remove("entries") {
        Some(Value::Array(entries))
            if entries.len() <= 65_536
                && data["row_count"].as_u64() == Some(entries.len() as u64) =>
        {
            entries
        }
        _ => return Err("row_count must equal the number of entries".to_owned()),
    };

    let mut by_key = HashMap::with_capacity(entries.len() * 2);
    for (position, entry) in entries.iter().enumerate() {
        let (id, hash) = parse_entry(entry)?;
        require(
            !by_key.contains_key(id) && !by_key.contains_key(hash.as_str()),
            "duplicate id or hash",
        )?;
        by_key.insert(id.to_owned(), position);
        by_key.insert(hash, position);
    }
    Ok(NativeIndex {
        tiers,
        entries,
        by_key,
    })
}

fn load_natives(d: &Discovery) -> NativeState {
    let root = d
        .root()
        .ok_or_else(|| "No --repo-root: sdk/native_index.json is not read".to_owned())?;
    let text = read_recorded_example(root, &NATIVE_INDEX, MAX_NATIVE_INDEX).map_err(|_| {
        "sdk/native_index.json unavailable beneath --repo-root (missing, symlink, not a regular file or over 4 MiB)"
            .to_owned()
    })?;
    parse_native_index(&text).map_err(|reason| format!("{NATIVE_SOURCE} refused: {reason}"))
}

fn natives_context(natives: &NativeState) -> Map {
    let mut context = Map::with_capacity(10);
    context.insert("source".to_owned(), NATIVE_SOURCE.into());
    context.insert("conclusions".to_owned(), NATIVE_CONCLUSIONS.into());
    match natives {
        Ok(index) => {
            context.insert("state".to_owned(), "available".into());
            context.insert("row_count".to_owned(), index.entries.len().into());
            context.insert("tiers".to_owned(), Value::Object(index.tiers.clone()));
        }
        Err(reason) => {
            context.insert("state".to_owned(), "unavailable".into());
            context.insert("reason".to_owned(), reason.as_str().into());
        }
    }
    context
}

fn matches_query(entry: &Value, query: &str, joined: &mut String) -> bool {
    joined.clear();
    let fields = ["id", "hash", "subsystem", "source"]
        .into_iter()
        .map(|key| &entry[key]);
    let capabilities = entry
        .get("capability")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for (position, field) in fields.chain(capabilities).enumerate() {
        if position != 0 {
            joined.push(' ');
        }
        // Index admission validated every field and capability used in this join.
        joined.push_str(field.as_str().expect("validated native search text"));
    }
    casefold(joined).contains(query)
}

fn lookup_key(key: &str) -> Cow<'_, str> {
    let (prefix, digits) = NATIVE_HASH;
    if key.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == digits
            && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            && suffix.bytes().any(|byte| byte.is_ascii_lowercase())
    }) {
        let mut normalized = key.to_owned();
        normalized[prefix.len()..].make_ascii_uppercase();
        Cow::Owned(normalized)
    } else {
        Cow::Borrowed(key)
    }
}

pub fn list_engine_natives(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let natives = d.ext(load_natives);
    let mut result = natives_context(&natives);
    let Ok(index) = natives.as_ref() else {
        result.insert("entries".to_owned(), Value::Array(Vec::new()));
        result.insert("total_matches".to_owned(), 0.into());
        result.insert("next_cursor".to_owned(), Value::Null);
        return Ok(Value::Object(result));
    };

    let subsystem = args.get("subsystem");
    let tier = args.get("tier");
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(|query| casefold(py_strip(query)));
    // The unfiltered count bounds the page window. Count every match, but clone
    // only rows inside that window and keep the next cursor only if more match.
    let window = page(args, 25, index.entries.len());
    let (entries, total_matches) = if subsystem.is_none() && tier.is_none() && query.is_none() {
        (
            index.entries[window.range.clone()].to_vec(),
            index.entries.len(),
        )
    } else {
        let mut entries = Vec::new();
        let mut total = 0;
        let mut joined = String::new();
        for entry in &index.entries {
            if subsystem.is_none_or(|filter| filter == &entry["subsystem"])
                && tier.is_none_or(|filter| filter == &entry["tier"])
                && query
                    .as_deref()
                    .is_none_or(|query| matches_query(entry, query, &mut joined))
            {
                if window.range.contains(&total) {
                    entries.push(entry.clone());
                }
                total += 1;
            }
        }
        (entries, total)
    };
    let next_cursor = window
        .next_cursor
        .filter(|_| window.range.end < total_matches);
    result.insert("entries".to_owned(), Value::Array(entries));
    result.insert("total_matches".to_owned(), total_matches.into());
    result.insert("limit".to_owned(), window.limit.into());
    result.insert("cursor".to_owned(), window.cursor.into());
    result.insert("next_cursor".to_owned(), next_cursor.into());
    Ok(Value::Object(result))
}

pub fn get_engine_native(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let natives = d.ext(load_natives);
    let Ok(index) = natives.as_ref() else {
        return Ok(Value::Object(natives_context(&natives)));
    };
    // The registry requires a string `id_or_hash` before dispatch.
    let key = lookup_key(args["id_or_hash"].as_str().expect("validated native key"));
    let position = index
        .by_key
        .get(key.as_ref())
        .ok_or_else(|| ToolError::new("Unknown native row id or hash; use list_engine_natives"))?;
    let entry = &index.entries[*position];
    // Index admission requires tiers 1 through 4 and a meaning for every one.
    let tier = entry["tier"].as_u64().expect("validated native tier") as usize;
    let mut result = natives_context(&natives);
    result.insert("entry".to_owned(), entry.clone());
    result.insert(
        "tier_meaning".to_owned(),
        index.tiers[TIER_KEYS[tier - 1]].clone(),
    );
    Ok(Value::Object(result))
}

pub fn startup(d: &Discovery) {
    drop(d.ext(load_natives));
}

pub fn root_inputs(d: &Discovery) -> Vec<String> {
    // Keep the path under which the one native index belongs in this layout.
    let path = if d
        .root()
        .is_some_and(|root| !root.lexists(&NATIVE_INDEX[..1]))
    {
        NATIVE_INDEX[1]
    } else {
        NATIVE_SOURCE
    };
    vec![path.to_owned()]
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use sco_pyjson::dumps;
    use serde_json::json;

    use super::*;
    use crate::core::{MemoryRoot, RootError, RootFs};
    use crate::registry::testing::{catalogue_fixture, discovery};

    type Files = &'static [(&'static str, &'static [u8])];
    const FIXTURE: &[u8] = br#"{
        "entries":[
            {"tier":2,"source":"Grid North","id":"zeta-ray","capability":["Pulse","Stra\u00dfe"],
             "hash":"_0x6707BAD708120404","subsystem":"Optics"},
            {"hash":"_0x0A33F545997FF991","id":"beta-ray","subsystem":"optics","source":"Grid South","tier":1},
            {"source":"Grid North","subsystem":"Optics","id":"alph\u00e1-ray","hash":"_0x130AFE534F08F007",
             "tier":2,"capability":["PULSE"]}
        ],
        "tiers":{"4":"Fourth","2":"Second","1":"First","3":"Third"},
        "row_count":3,"about":false,"schema_version":1
    }"#;
    const FILES: Files = &[(NATIVE_SOURCE, FIXTURE)];
    const READ_REFUSAL: &str = concat!(
        "sdk/native_index.json unavailable beneath --repo-root ",
        "(missing, symlink, not a regular file or over 4 MiB)",
    );

    // Ordered wire fragments captured from the Python reference for this synthetic index.
    const CONCLUSIONS_JSON: &str = concat!(
        r#"["hash is _0x plus 16 hex digits of sha256('sco-core:native:' + id): "#,
        r#"a stable symbolic name, not an address. The index records no pattern, mask, offset or address.","#,
        r#""tier comes from sdk/status_registry.json sig_rows: tier 2 means no registry "#,
        r#"capability names the row, not that the row is unused.","#,
        r#""A registered row is not evidence that it resolves on any game build or that anything ran in game.","#,
        r#""Read from --repo-root at server start; not bound to the catalogue source_sha."]"#,
    );
    const ZETA_JSON: &str = concat!(
        r#"{"tier":2,"source":"Grid North","id":"zeta-ray","capability":["Pulse","Stra\u00dfe"],"#,
        r#""hash":"_0x6707BAD708120404","subsystem":"Optics"}"#,
    );

    fn with_files(files: Files) -> Discovery {
        discovery(&catalogue_fixture(), Some(Arc::new(MemoryRoot::new(files))))
    }

    fn lookup(d: &Discovery, key: &str) -> Result<Value, ToolError> {
        let args = Map::from_iter([("id_or_hash".to_owned(), Value::from(key))]);
        get_engine_native(d, &args)
    }

    fn listing(d: &Discovery, args: Value) -> Value {
        // Fixtures pass valid objects, and an unavailable index is also a successful list reply.
        list_engine_natives(d, args.as_object().expect("test arguments object"))
            .expect("native list reply")
    }

    fn expected_available_fields() -> String {
        format!(
            concat!(
                r#"{{"source":"sdk/native_index.json","conclusions":{conclusions},"state":"available","#,
                r#""row_count":3,"tiers":{{"4":"Fourth","2":"Second","1":"First","3":"Third"}}"#,
            ),
            conclusions = CONCLUSIONS_JSON,
        )
    }

    fn assert_unavailable(d: &Discovery, reason: &str) {
        let wire_reason = dumps(&Value::from(reason));
        let fields = format!(
            r#"{{"source":"sdk/native_index.json","conclusions":{CONCLUSIONS_JSON},"state":"unavailable","reason":{wire_reason}"#
        );
        // Absence is ordinary data even when the requested key would not match an available index.
        let get = lookup(d, "unknown").expect("unavailable native lookup reply");
        assert_eq!(dumps(&get), format!("{fields}}}"));
        assert_eq!(
            dumps(&listing(d, json!({"limit": 2, "cursor": "99"}))),
            format!(r#"{fields},"entries":[],"total_matches":0,"next_cursor":null}}"#),
        );
    }

    fn assert_page(
        reply: &Value,
        ids: &[&str],
        total: u64,
        limit: u64,
        cursor: &str,
        next: Option<&str>,
    ) {
        // A list reply always has an array of rows with string IDs.
        let actual = reply["entries"]
            .as_array()
            .expect("native entries array")
            .iter()
            .map(|entry| entry["id"].as_str().expect("native entry ID"))
            .collect::<Vec<_>>();
        assert_eq!(actual, ids);
        assert_eq!(reply["total_matches"].as_u64(), Some(total));
        assert_eq!(reply["limit"].as_u64(), Some(limit));
        assert_eq!(reply["cursor"].as_str(), Some(cursor));
        assert_eq!(reply["next_cursor"], Value::from(next));
    }

    #[test]
    fn unavailable_root_files_return_ordered_context_not_tool_errors() {
        static OVERSIZED: [u8; 4 * 1024 * 1024 + 1] = [0; 4 * 1024 * 1024 + 1];
        assert_unavailable(
            &discovery(&catalogue_fixture(), None),
            "No --repo-root: sdk/native_index.json is not read",
        );
        const CASES: &[Files] = &[
            &[],
            &[(NATIVE_SOURCE, &OVERSIZED)],
            &[(NATIVE_SOURCE, b"\xff")],
            &[("sdk/native_index.json/child", b"")],
        ];
        for &files in CASES {
            assert_unavailable(&with_files(files), READ_REFUSAL);
        }
    }

    macro_rules! native_doc {
        ($count:literal, $entries:literal) => {
            concat!(
                r#"{"schema_version":1,"about":false,"tiers":{"1":"First","2":"Second","3":"Third","4":"Fourth"},"row_count":"#,
                $count, r#","entries":["#, $entries, "]}"
            )
            .as_bytes()
        };
    }

    #[test]
    fn malformed_indexes_preserve_refusal_text_and_precedence() {
        const CASES: &[(Files, &str)] = &[
            (
                &[(NATIVE_SOURCE, b"{\r\n \"a\":\r]")],
                "Expecting value: line 3 column 1 (char 8)",
            ),
            (
                &[(NATIVE_SOURCE, br#"{"about":{"k":0,"k":1}}"#)],
                "Duplicate JSON object key",
            ),
            (&[(NATIVE_SOURCE, br#"{"about":NaN}"#)], "Non-finite JSON number"),
            (
                &[(NATIVE_SOURCE, b"\xef\xbb\xbf{}")],
                "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)",
            ),
            (&[(NATIVE_SOURCE, b"[]")], "unexpected top-level keys"),
            (
                &[(NATIVE_SOURCE, br#"{"schema_version":true,"about":false,"tiers":[],"row_count":0,"entries":[]}"#)],
                "unsupported schema_version; expected 1",
            ),
            (
                &[(NATIVE_SOURCE, br#"{"schema_version":1,"about":false,"tiers":{"1":"a","2":"b","3":"c","4":"\u001c"},"row_count":3,"entries":[]}"#)],
                "tiers must describe 1-4",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(0.0, ""))],
                "row_count must equal the number of entries",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"zeta-ray","subsystem":"Optics","source":"Grid North","tier":2,"hash":"_0x6707BAD708120404","extra":1}"#))],
                "entry keys",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"\u001f","subsystem":"Optics","source":"Grid North","tier":0,"hash":null}"#))],
                "entry text",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"zeta-ray","subsystem":"Optics","source":"Grid North","tier":true,"hash":null}"#))],
                "entry tier must be 1-4",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"zeta-ray","subsystem":"Optics","source":"Grid North","tier":2,"hash":"_0x6707bad708120404","capability":[]}"#))],
                "entry hash is not derived from its id",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"zeta-ray","subsystem":"Optics","source":"Grid North","tier":2,"hash":"_0x6707BAD708120404","capability":["\u0085"]}"#))],
                "entry capability",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(2, r#"
                    {"id":"zeta-ray","subsystem":"Optics","source":"Grid North","tier":2,"hash":"_0x6707BAD708120404"},
                    {"id":"_0x6707BAD708120404","subsystem":"Optics","source":"Grid North","tier":2,"hash":"_0xAC69A4C68DD3E6DF"}
                "#))],
                "duplicate id or hash",
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"\u03b1\ud800z","subsystem":"Optics","source":"Grid North","tier":2,"hash":null}"#))],
                r#"'utf-8' codec can't encode character '\ud800' in position 17: surrogates not allowed"#,
            ),
            (
                &[(NATIVE_SOURCE, native_doc!(1, r#"{"id":"\ud83d\ude00\ud801\ud802x","subsystem":"Optics","source":"Grid North","tier":2,"hash":null}"#))],
                "'utf-8' codec can't encode characters in position 17-18: surrogates not allowed",
            ),
        ];
        for &(files, reason) in CASES {
            assert_unavailable(
                &with_files(files),
                &format!("sdk/native_index.json refused: {reason}"),
            );
        }
    }

    #[test]
    fn row_limit_precedes_entry_validation() {
        let text = format!(
            concat!(
                r#"{{"schema_version":1,"about":null,"tiers":{{"1":"1","2":"2","3":"3","4":"4"}},"#,
                r#""row_count":65537,"entries":[{}null]}}"#,
            ),
            "null,".repeat(65_536),
        );
        assert_eq!(
            parse_native_index(&text).err().as_deref(),
            Some("row_count must equal the number of entries"),
        );
    }

    #[test]
    fn paging_counts_filtered_rows_and_preserves_wire_order() {
        let d = with_files(FILES);
        let fields = expected_available_fields();
        let first = listing(
            &d,
            json!({"subsystem":"Optics","tier":2,"query":"north pulse","limit":1}),
        );
        assert_eq!(
            dumps(&first),
            format!(
                r#"{fields},"entries":[{ZETA_JSON}],"total_matches":2,"limit":1,"cursor":"0","next_cursor":"1"}}"#
            ),
        );
        for (cursor, ids) in [("1", &["alphá-ray"][..]), ("2", &[][..])] {
            let reply = listing(
                &d,
                json!({"subsystem":"Optics","tier":2,"query":"north pulse","limit":1,"cursor":cursor}),
            );
            assert_page(&reply, ids, 2, 1, cursor, None);
        }
        assert_page(
            &listing(&d, json!({})),
            &["zeta-ray", "beta-ray", "alphá-ray"],
            3,
            25,
            "0",
            None,
        );
        assert_page(
            &listing(&d, json!({"cursor": "999999"})),
            &[],
            3,
            25,
            "999999",
            None,
        );
    }

    #[test]
    fn filters_use_exact_subsystem_and_casefold_the_joined_row() {
        let d = with_files(FILES);
        for (args, ids) in [
            (
                json!({"query": "\u{1f}NORTH PULSE STRASSE\u{85}"}),
                &["zeta-ray"][..],
            ),
            (
                json!({"query": "-ray _0X"}),
                &["zeta-ray", "beta-ray", "alphá-ray"][..],
            ),
            (json!({"subsystem": "optics"}), &["beta-ray"][..]),
            (json!({"subsystem": " Optics "}), &[][..]),
            (json!({"tier": 1}), &["beta-ray"][..]),
            (json!({"query": "never"}), &[][..]),
        ] {
            assert_page(&listing(&d, args), ids, ids.len() as u64, 25, "0", None);
        }
    }

    #[test]
    fn lookup_preserves_order_and_only_normalizes_ascii_hex_digits() {
        let d = with_files(FILES);
        let fields = expected_available_fields();
        let expected = format!(r#"{fields},"entry":{ZETA_JSON},"tier_meaning":"Second"}}"#);
        for key in [
            "zeta-ray",
            "_0x6707BAD708120404",
            "_0x6707bad708120404",
            "_0x6707BaD708120404",
        ] {
            // The Python reference resolves each spelling to the same entry.
            assert_eq!(dumps(&lookup(&d, key).expect("known row")), expected);
        }
        for key in [
            "unknown",
            "ZETA-RAY",
            "_0X6707BAD708120404",
            " _0x6707BAD708120404",
        ] {
            assert_eq!(
                lookup(&d, key),
                Err(ToolError::new(
                    "Unknown native row id or hash; use list_engine_natives"
                )),
            );
        }
    }

    #[test]
    fn archive_index_is_used_only_without_an_sdk_entry() {
        let archive = with_files(&[("native_index.json", FIXTURE)]);
        assert_eq!(root_inputs(&archive), ["native_index.json"]);
        assert_page(
            &listing(&archive, json!({"limit": 1})),
            &["zeta-ray"],
            3,
            1,
            "0",
            Some("1"),
        );
        let checkout = with_files(&[("sdk/marker", b""), ("native_index.json", FIXTURE)]);
        assert_eq!(root_inputs(&checkout), ["sdk/native_index.json"]);
        assert_unavailable(&checkout, READ_REFUSAL);
    }

    #[test]
    fn startup_snapshot_survives_a_root_change_in_either_direction() {
        struct ChangingRoot {
            versions: [MemoryRoot; 2],
            present: AtomicBool,
        }

        impl ChangingRoot {
            fn current(&self) -> &MemoryRoot {
                &self.versions[usize::from(self.present.load(Ordering::Relaxed))]
            }
        }

        impl RootFs for ChangingRoot {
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

        for initially_present in [false, true] {
            let root = Arc::new(ChangingRoot {
                versions: [MemoryRoot::new(&[]), MemoryRoot::new(FILES)],
                present: AtomicBool::new(initially_present),
            });
            let d = discovery(&catalogue_fixture(), Some(root.clone()));
            root.present.store(!initially_present, Ordering::Relaxed);
            if initially_present {
                assert_page(
                    &listing(&d, json!({"limit": 1})),
                    &["zeta-ray"],
                    3,
                    1,
                    "0",
                    Some("1"),
                );
            } else {
                assert_unavailable(&d, READ_REFUSAL);
            }
        }
    }
}
