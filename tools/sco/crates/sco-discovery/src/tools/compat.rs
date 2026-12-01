// SPDX-License-Identifier: GPL-3.0-only
use crate::core::{
    codepoint_len, list_contained_directory, py_strip, read_example, Map, RootError, RootFs,
    ToolError, Value, MAX_EXAMPLE,
};
use crate::registry::Discovery;

const RELEASE_DIR: [&str; 3] = ["docs", "legal", "release-decisions"];
const MAX_RELEASE_RECORDS: usize = 64;
const SSH_SIGNATURE_HEADER: &str = "-----BEGIN SSH SIGNATURE-----";
const COMPATIBILITY_CONCLUSIONS: [&str; 5] = [
    "Exact version-string equality identifies catalogue coordinates only; no version ordering or ABI compatibility is inferred.",
    "source_sha identifies the supplied source snapshot, not a verified checkout or running binary.",
    "Without a requested coordinate no comparison is made. A mismatch is not proof of incompatibility.",
    "This cannot establish plugin loading, live table size/non-NULL members, enabled capabilities, semantic behavior or game-build support.",
    "Service-table packed major/minor versions and complete member extents must be checked in the runtime; SDK/game-pack strings are separate.",
];
const SERVICE_CONCLUSIONS: [&str; 2] = [
    "Compared with the catalogue's compiled x64 header snapshot, using query_service's rule: equal major, provider minor at least the requested minor.",
    "A runtime provider table can be older or shorter: still check table->size covers the member extent and the pointer is non-NULL before calling.",
];
const RELEASE_CONCLUSIONS: [&str; 4] = [
    "Historical approval records are read only from the --repo-root checkout. Current unsigned schema-3 release.json is a release asset and is not read here; no matching record is not proof that no release exists.",
    "For historical schema-2 records, built_source_sha identifies the candidate source; the tag named an approval-only commit. This server does not resolve tags.",
    "No signature or payload is verified here. A present signature file is not evidence of a valid signature.",
    "approved-for-publication records a historical decision, not that a release was published; publication is not checked.",
];

pub fn check_compatibility(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let service_table = string_argument(args, "service")
        .map(|service| service_table(d, args, service))
        .transpose()?;
    let coordinates = d.catalogue().compatibility_coordinates();
    let coordinate_matches = args
        .iter()
        .filter_map(|(key, requested)| {
            let actual = coordinates.get(key)?;
            Some((key.clone(), Value::Bool(requested == actual)))
        })
        .collect();
    let mut result = fields([
        ("requested", Value::Object(args.clone())),
        ("catalogue_coordinates", Value::Object(coordinates)),
        ("coordinate_matches", Value::Object(coordinate_matches)),
        ("conclusions", conclusions(&COMPATIBILITY_CONCLUSIONS)),
    ]);
    if let Some(service_table) = service_table {
        result.insert("service_table".to_owned(), service_table);
    }
    let tag = string_argument(args, "tag");
    let source_sha = string_argument(args, "source_sha");
    if tag.is_some() || source_sha.is_some() {
        result.insert(
            "release".to_owned(),
            release_lookup(d.root(), tag, source_sha),
        );
    }
    Ok(Value::Object(result))
}

pub fn root_inputs(d: &Discovery) -> Vec<String> {
    let Some(root) = d.root() else {
        return Vec::new();
    };
    let Ok(names) = release_names(root) else {
        return Vec::new();
    };
    let mut inputs = Vec::with_capacity(names.len());
    for name in names {
        let path = release_parts(&name).join("/");
        let signature = matches!(
            read_release_record(root, &name),
            Some(ReleaseRecord::Approval(_))
        )
        .then(|| format!("{path}.sig"));
        inputs.push(path);
        inputs.extend(signature);
    }
    inputs
}

fn fields<const N: usize>(pairs: [(&str, Value); N]) -> Map {
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn conclusions(lines: &[&str]) -> Value {
    Value::Array(lines.iter().copied().map(Value::from).collect())
}

fn string_argument<'a>(args: &'a Map, key: &str) -> Option<&'a str> {
    // The registry validates that each of these arguments, when supplied, is a string.
    args.get(key)
        .map(|value| value.as_str().expect("validated string argument"))
}

fn service_table(d: &Discovery, args: &Map, service: &str) -> Result<Value, ToolError> {
    let (name, table) = d.catalogue().compatibility_table(service)?;
    // The catalogue validates both table coordinates as unsigned integers.
    let version = table["version"].as_u64().expect("validated table version");
    let size = table["size"].as_u64().expect("validated table size");
    let (major, minor) = (version >> 16, version & u64::from(u16::MAX));
    let satisfies = if let Some(minimum) = string_argument(args, "min_version") {
        // The registry requires two decimal components separated by one dot.
        let (min_major, min_minor) = minimum.split_once('.').expect("validated min_version");
        let (Ok(min_major), Ok(min_minor)) = (min_major.parse::<u16>(), min_minor.parse::<u16>())
        else {
            return Err(ToolError::new(
                "min_version components must be at most 65535",
            ));
        };
        Some(u64::from(min_major) == major && u64::from(min_minor) <= minor)
    } else {
        None
    };
    let mut result = fields([
        ("table", Value::from(name)),
        ("service", Value::from(service)),
        ("catalogue_version", Value::from(format!("{major}.{minor}"))),
        ("catalogue_size", Value::from(size)),
    ]);
    if let Some(satisfies) = satisfies {
        result.insert("version_satisfies".to_owned(), Value::Bool(satisfies));
    }
    if let Some(extent) = args.get("member_extent") {
        // The registry admits only integers from 1 through 65535 for this argument.
        let extent = extent.as_u64().expect("validated member_extent");
        result.insert(
            "extent_within_catalogue_size".to_owned(),
            Value::Bool(extent <= size),
        );
    }
    result.insert("conclusions".to_owned(), conclusions(&SERVICE_CONCLUSIONS));
    Ok(Value::Object(result))
}

fn release_lookup(root: Option<&dyn RootFs>, tag: Option<&str>, source_sha: Option<&str>) -> Value {
    let (state, records, reason) = match release_records(root, tag, source_sha) {
        Ok((records, true)) => ("matching_approval_record", records, None),
        Ok((records, false)) => ("no_matching_approval_record", records, None),
        Err(reason) => ("unavailable", Vec::new(), Some(reason)),
    };
    let mut result = fields([
        ("state", Value::from(state)),
        ("records", Value::Array(records)),
        ("signature_verification", Value::from("not_performed")),
        ("publication", Value::from("not_checked")),
        ("conclusions", conclusions(&RELEASE_CONCLUSIONS)),
    ]);
    if let Some(reason) = reason {
        result.insert("reason".to_owned(), Value::from(reason));
    }
    Value::Object(result)
}

fn release_records(
    root: Option<&dyn RootFs>,
    tag: Option<&str>,
    source_sha: Option<&str>,
) -> Result<(Vec<Value>, bool), &'static str> {
    let root = root.ok_or(
        "No --repo-root: historical approval records are read only from a configured checkout",
    )?;
    let direct;
    let scanned;
    let names: &[String] = if let Some(tag) = tag {
        direct = [format!("{tag}.json")];
        &direct
    } else {
        scanned = release_names(root)
            .map_err(|_| "docs/legal/release-decisions unavailable beneath --repo-root")?;
        if scanned.len() > MAX_RELEASE_RECORDS {
            return Err("More than 64 approval records; pass tag");
        }
        &scanned
    };
    let mut matching = false;
    let records = names
        .iter()
        .filter_map(|name| {
            let (entry, entry_matches) = release_record(root, name, tag, source_sha)?;
            matching |= entry_matches;
            Some(entry)
        })
        .collect();
    Ok((records, matching))
}

fn release_names(root: &dyn RootFs) -> Result<Vec<String>, RootError> {
    let mut names = list_contained_directory(root, &RELEASE_DIR)?;
    names.retain(|name| name.strip_suffix(".json").is_some_and(valid_tag));
    names.sort_unstable();
    Ok(names)
}

fn release_parts(name: &str) -> [&str; 4] {
    let [docs, legal, decisions] = RELEASE_DIR;
    [docs, legal, decisions, name]
}

struct Approval {
    tag: String,
    source_sha: String,
    distribution_status: String,
    approved_at: String,
}

enum ReleaseRecord {
    Unreadable,
    Unparseable,
    Unrecognized,
    LegacyUnsignedV1,
    Approval(Approval),
}

fn read_release_record(root: &dyn RootFs, name: &str) -> Option<ReleaseRecord> {
    let text = match read_example(root, &release_parts(name), MAX_EXAMPLE) {
        Ok(text) => text,
        Err(error) if error.is_not_found() => return None,
        Err(_) => return Some(ReleaseRecord::Unreadable),
    };
    let Ok(data) = sco_pyjson::loads(text.as_bytes()) else {
        return Some(ReleaseRecord::Unparseable);
    };
    Some(match data["schema_version"].as_u64() {
        Some(1) => ReleaseRecord::LegacyUnsignedV1,
        Some(2) => {
            parse_approval(data).map_or(ReleaseRecord::Unrecognized, ReleaseRecord::Approval)
        }
        _ => ReleaseRecord::Unrecognized,
    })
}

fn parse_approval(mut data: Value) -> Option<Approval> {
    let tag = take_string(&mut data, "tag").filter(|tag| valid_tag(tag))?;
    let source_sha = take_string(data.get_mut("source")?, "sha").filter(|sha| valid_sha(sha))?;
    // Unlike Python's set membership, a non-string status is unrecognized even if unhashable.
    let distribution_status =
        take_string(data.get_mut("distribution")?, "status").filter(|status| {
            matches!(
                status.as_str(),
                "approved-for-publication" | "internal-only" | "hold"
            )
        })?;
    let approved_at = take_string(&mut data, "approved_at")
        .filter(|date| !py_strip(date).is_empty() && codepoint_len(date) <= 64)?;
    Some(Approval {
        tag,
        source_sha,
        distribution_status,
        approved_at,
    })
}

fn take_string(data: &mut Value, key: &str) -> Option<String> {
    match data.get_mut(key)?.take() {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn valid_tag(tag: &str) -> bool {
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

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn release_record(
    root: &dyn RootFs,
    name: &str,
    tag: Option<&str>,
    source_sha: Option<&str>,
) -> Option<(Value, bool)> {
    let (format, approval) = match read_release_record(root, name)? {
        ReleaseRecord::Approval(approval) => ("approval_schema_v2", Some(approval)),
        ReleaseRecord::LegacyUnsignedV1 if tag.is_none() => return None,
        ReleaseRecord::LegacyUnsignedV1 => ("legacy_unsigned_v1", None),
        ReleaseRecord::Unreadable => ("unreadable", None),
        ReleaseRecord::Unparseable => ("unparseable", None),
        ReleaseRecord::Unrecognized => ("unrecognized", None),
    };
    let Some(approval) = approval else {
        return Some((
            Value::Object(fields([
                ("path", Value::from(release_parts(name).join("/"))),
                ("format", Value::from(format)),
            ])),
            false,
        ));
    };
    let signature_name = format!("{name}.sig");
    let signature_file = match read_example(root, &release_parts(&signature_name), MAX_EXAMPLE) {
        Ok(text) if text.starts_with(SSH_SIGNATURE_HEADER) => "present",
        Ok(_) => "unrecognized",
        Err(error) if error.is_not_found() => "absent",
        Err(_) => "unreadable",
    };
    let tag_matches_filename = name.strip_suffix(".json") == Some(approval.tag.as_str());
    let tag_matches = tag.map(|tag| tag == approval.tag);
    let source_matches = source_sha.map(|source_sha| source_sha == approval.source_sha);
    if tag.is_none() && source_matches == Some(false) {
        return None;
    }
    let matching =
        tag_matches_filename && tag_matches != Some(false) && source_matches != Some(false);
    let mut entry = fields([
        ("path", Value::from(release_parts(name).join("/"))),
        ("format", Value::from(format)),
        ("tag", Value::from(approval.tag)),
        ("tag_matches_filename", Value::Bool(tag_matches_filename)),
        ("built_source_sha", Value::from(approval.source_sha)),
        (
            "distribution_status",
            Value::from(approval.distribution_status),
        ),
        ("approved_at", Value::from(approval.approved_at)),
        ("signature_file", Value::from(signature_file)),
    ]);
    if let Some(tag_matches) = tag_matches {
        entry.insert("tag_matches".to_owned(), Value::Bool(tag_matches));
    }
    if let Some(source_matches) = source_matches {
        entry.insert(
            "built_source_sha_matches".to_owned(),
            Value::Bool(source_matches),
        );
    }
    Some((Value::Object(entry), matching))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::MemoryRoot;
    use crate::registry::testing::{catalogue_fixture, discovery};
    use sco_pyjson::{dumps, loads};
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    macro_rules! release_path {
        ($name:literal) => {
            concat!("docs/legal/release-decisions/", $name)
        };
    }

    const SOURCE_REQUEST: &str = r#"{"source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
    const MATCHING: &[u8] = br#"{
        "schema_version":2,"tag":"sdk-v1.2.3","source":{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
        "distribution":{"status":"hold"},"approved_at":"2025-01-02"
    }"#;
    const MISMATCHED_NAME: &[u8] = br#"{
        "schema_version":2,"tag":"sdk-v1.10.1","source":{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
        "distribution":{"status":"internal-only"},"approved_at":"2025-01-02"
    }"#;
    const OTHER_SOURCE: &[u8] = br#"{
        "schema_version":2,"tag":"sdk-v1.3.0","source":{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
        "distribution":{"status":"approved-for-publication"},"approved_at":"2025-01-02"
    }"#;
    const LEGACY: &[u8] = br#"{"schema_version":1}"#;
    const UNICODE_DATE: &[u8] = concat!(
        r#"{"schema_version":2,"tag":"sdk-v1.8.0","source":{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},"distribution":{"status":"hold"},"approved_at":""#,
        "012345678901234567890123456789012345678901234567890123456789",
        "A\u{10400}BC",
        r#""}"#,
    )
    .as_bytes();
    const RELEASES: &[(&str, &[u8])] = &[
        (release_path!("sdk-v1.2.3.json"), MATCHING),
        (
            release_path!("sdk-v1.2.3.json.sig"),
            b"-----BEGIN SSH SIGNATURE-----\r\nnot a verified signature",
        ),
        (release_path!("sdk-v1.10.0.json"), MISMATCHED_NAME),
        (release_path!("sdk-v1.3.0.json"), OTHER_SOURCE),
        (
            release_path!("sdk-v1.3.0.json.sig"),
            b"not an SSH signature",
        ),
        (release_path!("sdk-v1.4.0.json"), LEGACY),
        (release_path!("sdk-v1.4.0.json.sig"), b"ignored for v1"),
        (release_path!("sdk-v1.5.0.json"), br#"{"schema_version":2,"#),
        (
            release_path!("sdk-v1.6.0.json"),
            br#"{"schema_version":true}"#,
        ),
        (release_path!("sdk-v1.7.0.json"), b"\xff"),
        (release_path!("sdk-v1.8.0.json"), UNICODE_DATE),
        (release_path!("sdk-v1.8.0.json.sig"), b"\xff"),
        (release_path!("release.json"), MATCHING),
    ];

    fn with_files(files: &'static [(&'static str, &'static [u8])]) -> Discovery {
        discovery(&catalogue_fixture(), Some(Arc::new(MemoryRoot::new(files))))
    }

    fn answer(d: &Discovery, request: &str) -> TestResult<Value> {
        let Value::Object(args) = loads(request.as_bytes())? else {
            panic!("compatibility request fixtures are objects");
        };
        Ok(check_compatibility(d, &args)?)
    }

    fn assert_refusal(d: &Discovery, request: &str, reason: &str) -> TestResult {
        let args = loads(request.as_bytes())?;
        let result = d.call("check_compatibility", Some(&args))?;
        assert_eq!(result["isError"].as_bool(), Some(true));
        assert_eq!(result["structuredContent"]["error"].as_str(), Some(reason));
        Ok(())
    }

    #[test]
    fn compares_coordinates_in_request_order() -> TestResult {
        let result = answer(
            &with_files(&[]),
            r#"{"game_pack_version":"1.2","sdk_version":"1.0.0"}"#,
        )?;
        assert_eq!(
            dumps(&result),
            concat!(
                r#"{"requested":{"game_pack_version":"1.2","sdk_version":"1.0.0"},"#,
                r#""catalogue_coordinates":{"sdk_version":"1.0.0","game_pack_version":"1.2.0","source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"#,
                r#""coordinate_matches":{"game_pack_version":false,"sdk_version":true},"conclusions":["#,
                r#""Exact version-string equality identifies catalogue coordinates only; no version ordering or ABI compatibility is inferred.","#,
                r#""source_sha identifies the supplied source snapshot, not a verified checkout or running binary.","#,
                r#""Without a requested coordinate no comparison is made. A mismatch is not proof of incompatibility.","#,
                r#""This cannot establish plugin loading, live table size/non-NULL members, enabled capabilities, semantic behavior or game-build support.","#,
                r#""Service-table packed major/minor versions and complete member extents must be checked in the runtime; SDK/game-pack strings are separate."]}"#,
            ),
        );
        Ok(())
    }

    #[test]
    fn compares_packed_version_and_member_extent() -> TestResult {
        let d = with_files(&[]);
        let result = answer(
            &d,
            r#"{"member_extent":16,"service":"example.probe","min_version":"1.1"}"#,
        )?;
        assert_eq!(
            dumps(&result["service_table"]),
            concat!(
                r#"{"table":"probe","service":"example.probe","catalogue_version":"1.1","catalogue_size":16,"#,
                r#""version_satisfies":true,"extent_within_catalogue_size":true,"conclusions":["#,
                r#""Compared with the catalogue's compiled x64 header snapshot, using query_service's rule: equal major, provider minor at least the requested minor.","#,
                r#""A runtime provider table can be older or shorter: still check table->size covers the member extent and the pointer is non-NULL before calling."]}"#,
            ),
        );
        let too_short = answer(
            &d,
            r#"{"service":"example.probe","min_version":"1.2","member_extent":17}"#,
        )?;
        assert_eq!(
            too_short["service_table"]["version_satisfies"].as_bool(),
            Some(false)
        );
        assert_eq!(
            too_short["service_table"]["extent_within_catalogue_size"].as_bool(),
            Some(false)
        );
        let wrong_major = answer(&d, r#"{"service":"example.probe","min_version":"2.0"}"#)?;
        assert_eq!(
            wrong_major["service_table"]["version_satisfies"].as_bool(),
            Some(false)
        );
        Ok(())
    }

    #[test]
    fn refuses_unknown_ambiguous_and_invalid_service_requests() -> TestResult {
        let d = with_files(RELEASES);
        for (request, reason) in [
            (r#"{"min_version":"1.1"}"#, "min_version requires service"),
            (r#"{"member_extent":16}"#, "member_extent requires service"),
            (
                r#"{"service":"example.absent","min_version":"65536.1","tag":"sdk-v1.2.3"}"#,
                "Unknown or ambiguous service; use list_services",
            ),
            (
                r#"{"service":"example.probe","min_version":"65536.1"}"#,
                "min_version components must be at most 65535",
            ),
            (
                r#"{"service":"example.probe","min_version":"1.65536"}"#,
                "min_version components must be at most 65535",
            ),
        ] {
            assert_refusal(&d, request, reason)?;
        }
        let mut catalogue = catalogue_fixture();
        catalogue["tables"]["second"] = catalogue["tables"]["probe"].clone();
        let ambiguous = discovery(&catalogue, Some(Arc::new(MemoryRoot::new(&[]))));
        assert_refusal(
            &ambiguous,
            r#"{"service":"example.probe"}"#,
            "Unknown or ambiguous service; use list_services",
        )
    }

    #[test]
    fn tag_lookup_checks_both_filters_without_certifying_the_release() -> TestResult {
        let d = with_files(RELEASES);
        let result = answer(
            &d,
            r#"{"source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","tag":"sdk-v1.2.3"}"#,
        )?;
        assert_eq!(
            dumps(&result["coordinate_matches"]),
            r#"{"source_sha":true}"#
        );
        assert_eq!(
            dumps(&result["release"]),
            concat!(
                r#"{"state":"matching_approval_record","records":[{"path":"docs/legal/release-decisions/sdk-v1.2.3.json","format":"approval_schema_v2","tag":"sdk-v1.2.3","tag_matches_filename":true,"#,
                r#""built_source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","distribution_status":"hold","approved_at":"2025-01-02","signature_file":"present","tag_matches":true,"built_source_sha_matches":true}],"#,
                r#""signature_verification":"not_performed","publication":"not_checked","conclusions":["#,
                r#""Historical approval records are read only from the --repo-root checkout. Current unsigned schema-3 release.json is a release asset and is not read here; no matching record is not proof that no release exists.","#,
                r#""For historical schema-2 records, built_source_sha identifies the candidate source; the tag named an approval-only commit. This server does not resolve tags.","#,
                r#""No signature or payload is verified here. A present signature file is not evidence of a valid signature.","#,
                r#""approved-for-publication records a historical decision, not that a release was published; publication is not checked."]}"#,
            ),
        );
        let missing_sha = answer(
            &d,
            r#"{"source_sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","tag":"sdk-v1.2.3"}"#,
        )?;
        let release = &missing_sha["release"];
        assert_eq!(
            release["state"].as_str(),
            Some("no_matching_approval_record")
        );
        assert_eq!(release["records"][0]["tag_matches"].as_bool(), Some(true));
        assert_eq!(
            release["records"][0]["built_source_sha_matches"].as_bool(),
            Some(false)
        );
        let wrong_filename = answer(&d, r#"{"tag":"sdk-v1.10.0"}"#)?;
        let release = &wrong_filename["release"];
        assert_eq!(
            release["state"].as_str(),
            Some("no_matching_approval_record")
        );
        assert_eq!(
            release["records"][0]["tag_matches_filename"].as_bool(),
            Some(false)
        );
        assert_eq!(release["records"][0]["tag_matches"].as_bool(), Some(false));
        Ok(())
    }

    #[test]
    fn source_scan_sorts_matches_and_retains_record_read_failures() -> TestResult {
        let result = answer(&with_files(RELEASES), SOURCE_REQUEST)?;
        let release = &result["release"];
        assert_eq!(release["state"].as_str(), Some("matching_approval_record"));
        assert_eq!(
            dumps(&release["records"]),
            concat!(
                r#"[{"path":"docs/legal/release-decisions/sdk-v1.10.0.json","format":"approval_schema_v2","tag":"sdk-v1.10.1","tag_matches_filename":false,"#,
                r#""built_source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","distribution_status":"internal-only","approved_at":"2025-01-02","signature_file":"absent","built_source_sha_matches":true},"#,
                r#"{"path":"docs/legal/release-decisions/sdk-v1.2.3.json","format":"approval_schema_v2","tag":"sdk-v1.2.3","tag_matches_filename":true,"#,
                r#""built_source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","distribution_status":"hold","approved_at":"2025-01-02","signature_file":"present","built_source_sha_matches":true},"#,
                r#"{"path":"docs/legal/release-decisions/sdk-v1.5.0.json","format":"unparseable"},"#,
                r#"{"path":"docs/legal/release-decisions/sdk-v1.6.0.json","format":"unrecognized"},"#,
                r#"{"path":"docs/legal/release-decisions/sdk-v1.7.0.json","format":"unreadable"}]"#,
            ),
        );
        Ok(())
    }

    #[test]
    fn distinguishes_missing_legacy_and_malformed_records() -> TestResult {
        let d = with_files(RELEASES);
        for (request, records) in [
            (r#"{"tag":"sdk-v1.0.0"}"#, "[]"),
            (
                r#"{"tag":"sdk-v1.4.0"}"#,
                r#"[{"path":"docs/legal/release-decisions/sdk-v1.4.0.json","format":"legacy_unsigned_v1"}]"#,
            ),
            (
                r#"{"tag":"sdk-v1.5.0"}"#,
                r#"[{"path":"docs/legal/release-decisions/sdk-v1.5.0.json","format":"unparseable"}]"#,
            ),
        ] {
            let result = answer(&d, request)?;
            assert_eq!(
                result["release"]["state"].as_str(),
                Some("no_matching_approval_record")
            );
            assert_eq!(dumps(&result["release"]["records"]), records);
        }
        Ok(())
    }

    #[test]
    fn does_not_infer_approval_from_signature_contents() -> TestResult {
        let d = with_files(RELEASES);
        let invalid = answer(&d, r#"{"tag":"sdk-v1.3.0"}"#)?;
        let unreadable = answer(&d, r#"{"tag":"sdk-v1.8.0"}"#)?;
        assert_eq!(
            unreadable["release"]["records"][0]["approved_at"].as_str(),
            Some("012345678901234567890123456789012345678901234567890123456789A\u{10400}BC")
        );
        for (result, status) in [(invalid, "unrecognized"), (unreadable, "unreadable")] {
            let release = &result["release"];
            assert_eq!(release["state"].as_str(), Some("matching_approval_record"));
            assert_eq!(
                release["records"][0]["signature_file"].as_str(),
                Some(status)
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_an_array_distribution_status_as_unrecognized() -> TestResult {
        let d = with_files(&[(
            release_path!("sdk-v1.9.0.json"),
            br#"{"schema_version":2,"tag":"sdk-v1.9.0","source":{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"distribution":{"status":[]},"approved_at":"2025-01-02"}"#,
        )]);
        let result = answer(&d, r#"{"tag":"sdk-v1.9.0"}"#)?;
        assert_eq!(
            dumps(&result["release"]["records"]),
            r#"[{"path":"docs/legal/release-decisions/sdk-v1.9.0.json","format":"unrecognized"}]"#
        );
        Ok(())
    }

    #[test]
    fn reports_no_root_or_release_directory() -> TestResult {
        let no_root = discovery(&catalogue_fixture(), None);
        let without_directory = with_files(&[]);
        for (d, reason) in [
            (
                &no_root,
                "No --repo-root: historical approval records are read only from a configured checkout",
            ),
            (
                &without_directory,
                "docs/legal/release-decisions unavailable beneath --repo-root",
            ),
        ] {
            let result = answer(d, SOURCE_REQUEST)?;
            let release = &result["release"];
            assert_eq!(release["state"].as_str(), Some("unavailable"));
            assert_eq!(dumps(&release["records"]), "[]");
            assert_eq!(release["reason"].as_str(), Some(reason));
        }
        Ok(())
    }

    macro_rules! many_records {
        ($($patch:literal),* $(,)?) => {
            &[
                (release_path!("sdk-v1.2.3.json"), MATCHING),
                $((
                    concat!("docs/legal/release-decisions/sdk-v4.0.", stringify!($patch), ".json"),
                    LEGACY,
                ),)*
            ]
        };
    }

    #[test]
    fn caps_only_source_scans() -> TestResult {
        static MANY: &[(&str, &[u8])] = many_records!(
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
            24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45,
            46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
        );
        let full = answer(&with_files(&MANY[..64]), SOURCE_REQUEST)?;
        assert_eq!(
            full["release"]["state"].as_str(),
            Some("matching_approval_record")
        );
        let d = with_files(MANY);
        let over = answer(&d, SOURCE_REQUEST)?;
        assert_eq!(over["release"]["state"].as_str(), Some("unavailable"));
        assert_eq!(
            over["release"]["reason"].as_str(),
            Some("More than 64 approval records; pass tag")
        );
        let tag = answer(&d, r#"{"tag":"sdk-v1.2.3"}"#)?;
        assert_eq!(
            tag["release"]["state"].as_str(),
            Some("matching_approval_record")
        );
        Ok(())
    }

    #[test]
    fn inventories_candidate_records_and_their_v2_signatures() {
        assert_eq!(
            root_inputs(&with_files(RELEASES)),
            [
                release_path!("sdk-v1.10.0.json"),
                release_path!("sdk-v1.10.0.json.sig"),
                release_path!("sdk-v1.2.3.json"),
                release_path!("sdk-v1.2.3.json.sig"),
                release_path!("sdk-v1.3.0.json"),
                release_path!("sdk-v1.3.0.json.sig"),
                release_path!("sdk-v1.4.0.json"),
                release_path!("sdk-v1.5.0.json"),
                release_path!("sdk-v1.6.0.json"),
                release_path!("sdk-v1.7.0.json"),
                release_path!("sdk-v1.8.0.json"),
                release_path!("sdk-v1.8.0.json.sig"),
            ]
        );
    }
}
