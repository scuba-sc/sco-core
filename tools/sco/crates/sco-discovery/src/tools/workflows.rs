// SPDX-License-Identifier: GPL-3.0-only
use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::Path;

use sco_pyjson::{has_surrogate_stand_in, is_surrogate_stand_in, LoadError};
use unicode_general_category::{get_general_category, GeneralCategory};

use crate::catalogue::Catalogue;
use crate::core::{
    codepoint_len, open_readonly, py_repr, read_bounded, sha256_hex, Map, ToolError, Value,
};
use crate::registry::{Discovery, StartupError, WorkflowSource};

const MAX_INDEX: usize = 2 * 1024 * 1024;
const MAX_TEXT: usize = 64 * 1024;
const WARNING: &str =
    "sco-core-mcp: warning: workflow index refused, list_workflows and get_workflow are disabled: ";
const INDEX_KEYS: [&str; 9] = [
    "schema_version",
    "bundle_version",
    "baseline_sdk",
    "sdk_version",
    "source_sha",
    "manifest_path",
    "manifest_sha256",
    "workflows",
    "content_sha256",
];
const PROVENANCE_KEYS: [&str; 7] = [
    "bundle_version",
    "baseline_sdk",
    "sdk_version",
    "source_sha",
    "manifest_path",
    "manifest_sha256",
    "content_sha256",
];

/// A validated startup snapshot. The indexed text is never read from disk at call time.
pub struct WorkflowIndex {
    provenance: Value,
    workflows: Vec<Value>,
}

pub fn startup(
    catalogue: &Catalogue,
    source: &WorkflowSource,
    catalogue_path: Option<&Path>,
    warn: &mut dyn FnMut(&str),
) -> Option<WorkflowIndex> {
    let result = match source {
        WorkflowSource::Disabled => return None,
        WorkflowSource::Bytes(raw) => load(raw, catalogue),
        WorkflowSource::Explicit(name) if !name.is_empty() => load_path(Path::new(name), catalogue),
        WorkflowSource::Default | WorkflowSource::Explicit(_) => {
            // Catalogue::path supplies the lexical absolute path, not its symlink target.
            let path = catalogue_path?.with_file_name("sdk-workflows.json");
            if fs::symlink_metadata(&path).is_err() {
                return None;
            }
            load_path(&path, catalogue)
        }
    };
    match result {
        Ok(index) => Some(index),
        Err(error) => {
            warn(&format!("{WARNING}{error}"));
            None
        }
    }
}

fn load_path(path: &Path, catalogue: &Catalogue) -> Result<WorkflowIndex, StartupError> {
    require(!is_symlink(path), "Workflow index must not be a symlink")?;
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(StartupError::value("open: embedded null character in path"));
    }
    let file = open_readonly(path, true)?;
    let raw = read_workflow_file(&file)?;
    load(&raw, catalogue)
}

fn is_symlink(path: &Path) -> bool {
    // pathlib ignores trailing separators and dot components for this check; os.open
    // still receives the original spelling.
    let path = path.components().as_path();
    if !path.is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        // Rust also calls junctions symlinks; pathlib only counts the symbolic-link tag.
        fs::read_link(path).is_ok() && junction::get_target(path).is_err()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn read_workflow_file(file: &File) -> Result<Vec<u8>, StartupError> {
    #[cfg(windows)]
    require(
        winapi_util::file::typ(file)?.is_disk(),
        "Workflow index must be a regular file",
    )?;
    let info = file.metadata()?;
    if info.is_dir() {
        // On POSIX fdopen("rb") rejects a directory before the loader checks fstat.
        return Err(io::Error::from(io::ErrorKind::IsADirectory).into());
    }
    require(info.is_file(), "Workflow index must be a regular file")?;
    read_bounded(file, info.len(), MAX_INDEX).map_err(StartupError::from)
}

fn load(raw: &[u8], catalogue: &Catalogue) -> Result<WorkflowIndex, StartupError> {
    require(raw.len() <= MAX_INDEX, "Workflow index exceeds 2 MiB")?;
    let mut data = sco_pyjson::loads(raw).map_err(decoder_error)?;
    require(
        exact_keys(&data, &INDEX_KEYS),
        "Invalid workflow index keys",
    )?;
    require(
        data["schema_version"].as_u64() == Some(1),
        "Invalid workflow schema",
    )?;
    for key in ["bundle_version", "baseline_sdk"] {
        require(
            data[key].as_str().is_some_and(version),
            "Invalid workflow version",
        )?;
    }
    let sdk = data["sdk_version"]
        .as_str()
        .filter(|text| sdk_version(text))
        .ok_or_else(|| StartupError::value("Invalid workflow version"))?;
    require(
        sdk == catalogue.sdk_version()
            && data["source_sha"].as_str() == Some(catalogue.source_sha()),
        "Workflow SDK/source does not match catalogue",
    )?;
    require(
        safe_name(&data["manifest_path"]).is_some() && sha(&data["manifest_sha256"]).is_some(),
        "Invalid workflow manifest identity",
    )?;
    let workflows = &data["workflows"];
    let items = workflows
        .as_array()
        .filter(|items| (1..=32).contains(&items.len()))
        .ok_or_else(|| StartupError::value("Invalid workflow list"))?;
    require(
        data["content_sha256"].as_str() == Some(content_hash(workflows).as_str()),
        "Workflow content hash mismatch",
    )?;
    validate_workflows(items)?;

    let mut provenance = Map::with_capacity(PROVENANCE_KEYS.len() + 1);
    for key in PROVENANCE_KEYS {
        provenance.insert(key.to_owned(), data[key].take());
    }
    provenance.insert("index_sha256".to_owned(), Value::String(sha256_hex(raw)));
    let Value::Array(workflows) = data["workflows"].take() else {
        unreachable!("the workflow list has passed validation");
    };
    Ok(WorkflowIndex {
        provenance: Value::Object(provenance),
        workflows,
    })
}

fn validate_workflows(items: &[Value]) -> Result<(), StartupError> {
    let mut ids = HashSet::with_capacity(items.len());
    let mut paths = HashSet::new();
    for item in items {
        require(
            exact_keys(item, &["id", "description", "entry", "files"]),
            "Invalid workflow",
        )?;
        let id = item["id"]
            .as_str()
            .filter(|id| valid_id(id) && ids.insert(*id))
            .ok_or_else(|| StartupError::value("Invalid or duplicate workflow ID"))?;
        require(
            item["description"]
                .as_str()
                .is_some_and(|text| (1..=1024).contains(&codepoint_len(text))),
            "Invalid workflow description",
        )?;
        let files = item["files"]
            .as_array()
            .filter(|files| (1..=16).contains(&files.len()))
            .ok_or_else(|| StartupError::value("Invalid workflow files"))?;
        for record in files {
            require(
                exact_keys(record, &["path", "text", "sha256"]),
                "Invalid workflow file",
            )?;
            require(
                safe_name(&record["path"])
                    .is_some_and(|name| paths.insert(name) && name.ends_with(".md")),
                "Invalid or duplicate workflow path",
            )?;
            let text = checked_text(&record["text"])?;
            require(
                sha(&record["sha256"]).is_some_and(|hash| sha256_hex(text.as_bytes()) == hash),
                "Workflow file hash mismatch",
            )?;
        }
        let entry = &item["entry"];
        if matches!(entry, Value::Array(_) | Value::Object(_)) {
            // Python tests set membership first, which raises for unhashable entries.
            return Err(StartupError {
                class: "TypeError".to_owned(),
                detail: None,
            });
        }
        require(
            entry.as_str().is_some_and(|entry| {
                files
                    .iter()
                    .any(|record| record["path"].as_str() == Some(entry))
                    && entry
                        .strip_suffix("/SKILL.md")
                        .and_then(|path| path.rsplit_once('/'))
                        .is_some_and(|(_, name)| name == id)
            }),
            "Invalid workflow entry",
        )?;
    }
    Ok(())
}

fn checked_text(value: &Value) -> Result<&str, StartupError> {
    let text = value
        .as_str()
        .ok_or_else(|| StartupError::value("Invalid workflow text"))?;
    if has_surrogate_stand_in(text) {
        return Err(encode_error(text));
    }
    require(text.len() <= MAX_TEXT, "Invalid workflow text")?;
    Ok(text)
}

fn encode_error(text: &str) -> StartupError {
    let mut chars = text.char_indices().enumerate();
    // The caller has already located a stand-in through the codec.
    let (start, (offset, first)) = chars
        .find(|&(_, (_, ch))| is_surrogate_stand_in(ch))
        .expect("text contains an unpaired surrogate");
    let rest = chars
        .take_while(|&(_, (_, ch))| is_surrogate_stand_in(ch))
        .count();
    let span = if rest == 0 {
        let escaped = py_repr(&text[offset..offset + first.len_utf8()]);
        format!("character {escaped} in position {start}")
    } else {
        format!("characters in position {start}-{}", start + rest)
    };
    StartupError {
        class: "UnicodeEncodeError".to_owned(),
        detail: Some(format!(
            "'utf-8' codec can't encode {span}: surrogates not allowed"
        )),
    }
}

fn decoder_error(error: LoadError) -> StartupError {
    let class = error.python_class();
    StartupError {
        class: class.to_owned(),
        detail: (class != "RecursionError").then_some(error.message),
    }
}

fn content_hash(workflows: &Value) -> String {
    let mut canonical = sco_pyjson::dumps_sorted_indent2(workflows);
    canonical.push('\n');
    sha256_hex(canonical.as_bytes())
}

fn require(condition: bool, reason: &'static str) -> Result<(), StartupError> {
    if condition {
        Ok(())
    } else {
        Err(StartupError::value(reason))
    }
}

fn exact_keys(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|&key| map.contains_key(key)))
}

fn safe_name(value: &Value) -> Option<&str> {
    value.as_str().filter(|name| {
        name.len() <= 256
            && name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'.' | b'/' | b'-'))
            && !name.split('/').any(|part| matches!(part, "" | "." | ".."))
    })
}

fn sha(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        text.len() == 64
            && text
                .bytes()
                .all(|ch| ch.is_ascii_digit() || matches!(ch, b'a'..=b'f'))
    })
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("sco-").is_some_and(|suffix| {
        (1..=60).contains(&suffix.len())
            && suffix
                .bytes()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-')
    })
}

fn decimal_digit(ch: char) -> bool {
    // Python \d is the Decimal_Number category in Unicode 16, not all numeric characters.
    ch.is_ascii_digit()
        || (!ch.is_ascii() && get_general_category(ch) == GeneralCategory::DecimalNumber)
}

fn version(text: &str) -> bool {
    let mut parts = text.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.chars().all(decimal_digit))
    }) && parts.next().is_none()
}

fn sdk_version(text: &str) -> bool {
    match text.split_once("-dev.") {
        Some((base, serial)) => {
            version(base)
                && serial
                    .strip_prefix(|ch| matches!(ch, '1'..='9'))
                    .is_some_and(|tail| tail.chars().all(decimal_digit))
        }
        None => version(text),
    }
}

fn available(d: &Discovery) -> Result<&WorkflowIndex, ToolError> {
    d.workflows().ok_or_else(|| {
        ToolError::new(
            "Workflow index unavailable; use a matching SDK kit or build sdk-workflows.json beside the catalogue",
        )
    })
}

fn project(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|&key| (key.to_owned(), value[key].clone()))
            .collect(),
    )
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

pub fn list_workflows(d: &Discovery, _args: &Map) -> Result<Value, ToolError> {
    let index = available(d)?;
    let workflows = index
        .workflows
        .iter()
        .map(|item| project(item, &["id", "description", "entry"]));
    Ok(object([
        ("workflow_provenance", index.provenance.clone()),
        ("workflows", Value::Array(workflows.collect())),
    ]))
}

pub fn get_workflow(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let index = available(d)?;
    // The registry requires id before dispatch.
    let id = &args["id"];
    let item = index
        .workflows
        .iter()
        .find(|item| &item["id"] == id)
        .ok_or_else(|| ToolError::new("Unknown workflow ID; use list_workflows"))?;
    let path = args.get("path").unwrap_or(&item["entry"]);
    // The startup gate validated the files array in every indexed item.
    let files = item["files"].as_array().expect("validated workflow files");
    let file = files
        .iter()
        .find(|record| &record["path"] == path)
        .ok_or_else(|| ToolError::new("Path is not indexed for this workflow"))?;
    let resources = files
        .iter()
        .map(|record| project(record, &["path", "sha256"]));
    Ok(object([
        ("workflow_provenance", index.provenance.clone()),
        ("id", item["id"].clone()),
        ("file", file.clone()),
        ("resources", Value::Array(resources.collect())),
    ]))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use serde_json::json;

    use super::*;
    use crate::registry::testing::{catalogue_fixture, discovery};
    use crate::registry::{CatalogueSource, Options};

    const ENTRY: &str = "sample/sco-zebra/SKILL.md";
    const NOTES: &str = "sample/sco-zebra/notes.md";
    const OTHER_ENTRY: &str = "sample/sco-alpha/SKILL.md";
    const ENTRY_HASH: &str = "53d2dbafdd10ab7844bc061eb4e6fc2b17764f08ab757e0ec9615419f719ad54";
    const NOTES_HASH: &str = "7b49b9e063bd91a4f9252b413261f5557b9c570aa61516989499f64a62dbcdd6";
    const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const CONTENT_HASH: &str = "32a5617049b6930cf55f46791568e50a6e785cbdd15c945bd3f2f57663c0c88f";
    const COMPACT_HASH: &str = "f93ba894032d9fbae980fc1ba318556da3a3a6e1e77f848e7842798d27a61b49";
    const PRETTY_HASH: &str = "7690027dddfb2e87dce23dd6be8831f50eca3c4c9c98768d2e4cfd7a4a1daf4f";

    fn fixture() -> Value {
        // Hashes and answers were captured from the Python producer and server.
        json!({
            "manifest_path": "sample/manifest.json",
            "schema_version": 1,
            "bundle_version": "2.3.4",
            "baseline_sdk": "\u{0661}.\u{0662}.\u{0663}",
            "sdk_version": "1.0.0",
            "source_sha": "a".repeat(40),
            "manifest_sha256": "b".repeat(64),
            "workflows": [
                {
                    "description": "Plan \u{2603}", "entry": ENTRY, "id": "sco-zebra",
                    "files": [
                        {"sha256": ENTRY_HASH, "text": "\u{03c0}\r\n", "path": ENTRY},
                        {"text": "caf\u{00e9}\n", "path": NOTES, "sha256": NOTES_HASH}
                    ]
                },
                {
                    "id": "sco-alpha", "entry": OTHER_ENTRY, "description": " ",
                    "files": [{"path": OTHER_ENTRY, "sha256": EMPTY_HASH, "text": ""}]
                }
            ],
            "content_sha256": CONTENT_HASH
        })
    }

    fn expected_context() -> Value {
        json!({
            "bundle_version": "2.3.4",
            "baseline_sdk": "\u{0661}.\u{0662}.\u{0663}",
            "sdk_version": "1.0.0",
            "source_sha": "a".repeat(40),
            "manifest_path": "sample/manifest.json",
            "manifest_sha256": "b".repeat(64),
            "content_sha256": CONTENT_HASH,
            "index_sha256": COMPACT_HASH
        })
    }

    fn catalogue() -> Result<Catalogue, StartupError> {
        Catalogue::from_bytes(sco_pyjson::dumps(&catalogue_fixture()).as_bytes())
    }

    fn bytes(data: &Value) -> WorkflowSource {
        WorkflowSource::Bytes(Cow::Owned(sco_pyjson::dumps(data).into_bytes()))
    }

    fn explicit(path: &Path) -> WorkflowSource {
        // Fixture paths are the Unicode temporary directory and ASCII filenames.
        WorkflowSource::Explicit(path.to_str().expect("Unicode fixture path").to_owned())
    }

    fn no_warning(line: &str) {
        panic!("unexpected startup warning: {line}");
    }

    fn assert_refusal(
        catalogue: &Catalogue,
        source: &WorkflowSource,
        path: Option<&Path>,
        expected: &str,
    ) {
        let mut warnings = Vec::new();
        assert!(startup(catalogue, source, path, &mut |line| warnings
            .push(line.to_owned()))
        .is_none());
        assert_eq!(
            warnings,
            [format!("sco-core-mcp: warning: workflow index refused, list_workflows and get_workflow are disabled: {expected}")]
        );
    }

    fn assert_ordered(actual: Value, expected: Value) {
        assert_eq!(sco_pyjson::dumps(&actual), sco_pyjson::dumps(&expected));
    }

    #[test]
    fn lists_and_reads_the_byte_index_in_python_order() -> Result<(), Box<dyn std::error::Error>> {
        let options = Options {
            catalogue: CatalogueSource::Bytes {
                catalogue: Cow::Owned(sco_pyjson::dumps(&catalogue_fixture()).into_bytes()),
                workflows: Some(Cow::Owned(sco_pyjson::dumps(&fixture()).into_bytes())),
                guides: None,
            },
            root: None,
            minimal_tools: false,
            workflows: None,
            guides: None,
        };
        let d = Discovery::open(options, &mut no_warning)?;
        assert_ordered(
            list_workflows(&d, &Map::new())?,
            json!({
                "workflow_provenance": expected_context(),
                "workflows": [
                    {"id": "sco-zebra", "description": "Plan \u{2603}", "entry": ENTRY},
                    {"id": "sco-alpha", "description": " ", "entry": OTHER_ENTRY}
                ]
            }),
        );

        let mut args = Map::new();
        args.insert("id".to_owned(), Value::from("sco-zebra"));
        let resources =
            json!([{"path": ENTRY, "sha256": ENTRY_HASH}, {"path": NOTES, "sha256": NOTES_HASH}]);
        assert_ordered(
            get_workflow(&d, &args)?,
            json!({
                "workflow_provenance": expected_context(),
                "id": "sco-zebra",
                "file": {"sha256": ENTRY_HASH, "text": "\u{03c0}\r\n", "path": ENTRY},
                "resources": resources
            }),
        );
        args.insert("path".to_owned(), Value::from(NOTES));
        assert_ordered(
            get_workflow(&d, &args)?,
            json!({
                "workflow_provenance": expected_context(),
                "id": "sco-zebra",
                "file": {"text": "caf\u{00e9}\n", "path": NOTES, "sha256": NOTES_HASH},
                "resources": resources
            }),
        );
        args.insert("path".to_owned(), Value::from(OTHER_ENTRY));
        assert_eq!(
            get_workflow(&d, &args),
            Err(ToolError::new("Path is not indexed for this workflow"))
        );
        args.insert("id".to_owned(), Value::from("sco-missing"));
        assert_eq!(
            get_workflow(&d, &args),
            Err(ToolError::new("Unknown workflow ID; use list_workflows"))
        );
        Ok(())
    }

    #[test]
    fn file_source_hashes_raw_bytes_and_explicit_overrides_default(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let catalogue = catalogue()?;
        let catalogue_path = dir.path().join("catalogue.json");
        let sibling = dir.path().join("sdk-workflows.json");
        let chosen = dir.path().join("different.json");
        fs::write(
            &sibling,
            format!("{}\n", sco_pyjson::dumps_sorted_indent2(&fixture())),
        )?;
        let sources = [WorkflowSource::Default, explicit(&chosen)];
        for source in &sources {
            if matches!(source, WorkflowSource::Explicit(_)) {
                fs::rename(&sibling, &chosen)?;
                fs::write(&sibling, b"{")?;
            }
            // Both sources point to the same valid fixture in different locations.
            let index = startup(&catalogue, source, Some(&catalogue_path), &mut no_warning)
                .expect("valid workflow file");
            assert_eq!(
                index.provenance["content_sha256"].as_str(),
                Some(CONTENT_HASH)
            );
            assert_eq!(index.provenance["index_sha256"].as_str(), Some(PRETTY_HASH));
        }
        Ok(())
    }

    #[test]
    fn default_is_silent_only_when_absent_or_disabled() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let catalogue = catalogue()?;
        let catalogue_path = dir.path().join("catalogue.json");
        let path = Some(catalogue_path.as_path());
        let sibling = dir.path().join("sdk-workflows.json");
        assert!(startup(&catalogue, &WorkflowSource::Default, path, &mut no_warning).is_none());
        assert!(startup(
            &catalogue,
            &WorkflowSource::Explicit(String::new()),
            path,
            &mut no_warning
        )
        .is_none());
        assert_refusal(&catalogue, &explicit(&sibling), path, "FileNotFoundError");
        fs::write(sibling, b"{")?;
        assert!(startup(&catalogue, &WorkflowSource::Disabled, path, &mut no_warning).is_none());
        assert_refusal(
            &catalogue,
            &WorkflowSource::Default,
            path,
            "JSONDecodeError: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
        );
        Ok(())
    }

    #[test]
    fn unavailable_tools_have_the_python_guard() {
        let d = discovery(&catalogue_fixture(), None);
        let mut args = Map::new();
        args.insert("id".to_owned(), Value::from("sco-zebra"));
        let expected = Err(ToolError::new(
            "Workflow index unavailable; use a matching SDK kit or build sdk-workflows.json beside the catalogue",
        ));
        assert_eq!(list_workflows(&d, &Map::new()), expected);
        assert_eq!(get_workflow(&d, &args), expected);
    }

    #[test]
    fn refuses_directory_and_embedded_nul() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let catalogue = catalogue()?;
        let directory_error = if cfg!(windows) {
            "PermissionError"
        } else {
            "IsADirectoryError"
        };
        assert_refusal(&catalogue, &explicit(dir.path()), None, directory_error);
        assert_refusal(
            &catalogue,
            &WorkflowSource::Explicit("x\0x".to_owned()),
            None,
            "ValueError: open: embedded null character in path",
        );
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn refuses_dangling_default_symlink_before_opening() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let catalogue = catalogue()?;
        let link = dir.path().join("sdk-workflows.json");
        let target = dir.path().join("missing.json");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link)?;
        #[cfg(windows)]
        {
            let result = std::os::windows::fs::symlink_file(&target, &link);
            // Some Windows environments cannot create symlinks without elevation.
            if result
                .as_ref()
                .is_err_and(|error| error.raw_os_error() == Some(1314))
            {
                return Ok(());
            }
            result?;
        }
        let expected = "ValueError: Workflow index must not be a symlink";
        assert_refusal(
            &catalogue,
            &WorkflowSource::Default,
            Some(&dir.path().join("catalogue.json")),
            expected,
        );
        assert_refusal(&catalogue, &explicit(&link.join(".")), None, expected);
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn refuses_a_nonregular_open_handle() -> Result<(), Box<dyn std::error::Error>> {
        let (reader, writer) = io::pipe()?;
        drop(writer);
        #[cfg(unix)]
        let file = File::from(std::os::fd::OwnedFd::from(reader));
        #[cfg(windows)]
        let file = File::from(std::os::windows::io::OwnedHandle::from(reader));
        assert_eq!(
            read_workflow_file(&file)
                .expect_err("an anonymous pipe is not a regular file")
                .to_string(),
            "ValueError: Workflow index must be a regular file"
        );
        Ok(())
    }

    #[test]
    fn refuses_bad_encoding_and_oversize_before_schema() -> Result<(), StartupError> {
        let catalogue = catalogue()?;
        let cases: &[(&[u8], &str)] = &[
            (b"\xff", "UnicodeDecodeError: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"),
            (b"{", "JSONDecodeError: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"),
            (br#"{"x":0,"x":1}"#, "ValueError: Duplicate JSON object key"),
            (b"[NaN]", "ValueError: Non-finite JSON number"),
            (b"[]", "ValueError: Invalid workflow index keys"),
        ];
        for &(raw, expected) in cases {
            assert_refusal(
                &catalogue,
                &WorkflowSource::Bytes(Cow::Borrowed(raw)),
                None,
                expected,
            );
        }
        assert_refusal(
            &catalogue,
            &WorkflowSource::Bytes(Cow::Owned(vec![b'9'; 4301])),
            None,
            "ValueError: Exceeds the limit (4300 digits) for integer string conversion: value has 4301 digits; use sys.set_int_max_str_digits() to increase the limit",
        );
        let depth = 32_768;
        let mut nested = vec![b'['; depth];
        nested.resize(depth * 2, b']');
        assert_refusal(
            &catalogue,
            &WorkflowSource::Bytes(Cow::Owned(nested)),
            None,
            "RecursionError",
        );
        assert_refusal(
            &catalogue,
            &WorkflowSource::Bytes(Cow::Owned(vec![b'#'; MAX_INDEX + 1])),
            None,
            "ValueError: Workflow index exceeds 2 MiB",
        );
        Ok(())
    }

    fn edited(pointer: &str, value: Value, sign: bool) -> Value {
        let mut data = fixture();
        // Each test pointer names an existing field or item in the fixture.
        *data.pointer_mut(pointer).expect("fixture pointer") = value;
        if sign {
            data["content_sha256"] = Value::String(content_hash(&data["workflows"]));
        }
        data
    }

    #[test]
    fn refuses_index_fields_and_content_hash_in_order() -> Result<(), StartupError> {
        let catalogue = catalogue()?;
        for (key, value, reason) in [
            ("/schema_version", json!(true), "Invalid workflow schema"),
            ("/schema_version", json!(1.0), "Invalid workflow schema"),
            (
                "/bundle_version",
                json!("2.3.4\n"),
                "Invalid workflow version",
            ),
            (
                "/baseline_sdk",
                json!("\u{00b2}.2.3"),
                "Invalid workflow version",
            ),
            (
                "/sdk_version",
                json!("1.0.0-dev.\u{0661}"),
                "Invalid workflow version",
            ),
            (
                "/sdk_version",
                json!("1.0.1"),
                "Workflow SDK/source does not match catalogue",
            ),
            (
                "/source_sha",
                json!("c".repeat(40)),
                "Workflow SDK/source does not match catalogue",
            ),
            (
                "/manifest_path",
                json!("sample//manifest.json"),
                "Invalid workflow manifest identity",
            ),
            (
                "/manifest_sha256",
                json!("B".repeat(64)),
                "Invalid workflow manifest identity",
            ),
            ("/workflows", json!([]), "Invalid workflow list"),
            (
                "/workflows",
                Value::Array(vec![Value::Null; 33]),
                "Invalid workflow list",
            ),
            ("/workflows/0", json!({}), "Workflow content hash mismatch"),
        ] {
            assert_refusal(
                &catalogue,
                &bytes(&edited(key, value, false)),
                None,
                &format!("ValueError: {reason}"),
            );
        }
        Ok(())
    }

    #[test]
    fn refuses_signed_malformed_items_and_files() -> Result<(), StartupError> {
        let catalogue = catalogue()?;
        for (key, value, reason) in [
            ("/workflows/0", json!({}), "Invalid workflow"),
            (
                "/workflows/0/id",
                json!("sco-Bad"),
                "Invalid or duplicate workflow ID",
            ),
            (
                "/workflows/1/id",
                json!("sco-zebra"),
                "Invalid or duplicate workflow ID",
            ),
            (
                "/workflows/0/description",
                json!(""),
                "Invalid workflow description",
            ),
            (
                "/workflows/0/description",
                json!("\u{1f642}".repeat(1025)),
                "Invalid workflow description",
            ),
            ("/workflows/0/files", json!([]), "Invalid workflow files"),
            (
                "/workflows/0/files",
                Value::Array(vec![Value::Null; 17]),
                "Invalid workflow files",
            ),
            ("/workflows/0/files/0", json!({}), "Invalid workflow file"),
            (
                "/workflows/0/files/0/path",
                json!("sample/sco-zebra/../SKILL.md"),
                "Invalid or duplicate workflow path",
            ),
            (
                "/workflows/0/files/0/path",
                json!("sample/sco-zebra/SKILL.MD"),
                "Invalid or duplicate workflow path",
            ),
            (
                "/workflows/1/files/0/path",
                json!(NOTES),
                "Invalid or duplicate workflow path",
            ),
            (
                "/workflows/0/files/0/text",
                json!(7),
                "Invalid workflow text",
            ),
            (
                "/workflows/0/files/0/text",
                json!("\u{00e9}".repeat(32769)),
                "Invalid workflow text",
            ),
            (
                "/workflows/0/files/0/sha256",
                json!("a".repeat(64)),
                "Workflow file hash mismatch",
            ),
            (
                "/workflows/0/files/0/sha256",
                json!("B".repeat(64)),
                "Workflow file hash mismatch",
            ),
            (
                "/workflows/0/entry",
                json!(OTHER_ENTRY),
                "Invalid workflow entry",
            ),
            ("/workflows/0/entry", json!(NOTES), "Invalid workflow entry"),
            ("/workflows/0/entry", Value::Null, "Invalid workflow entry"),
        ] {
            assert_refusal(
                &catalogue,
                &bytes(&edited(key, value, true)),
                None,
                &format!("ValueError: {reason}"),
            );
        }
        for entry in [json!([]), json!({})] {
            assert_refusal(
                &catalogue,
                &bytes(&edited("/workflows/0/entry", entry, true)),
                None,
                "TypeError",
            );
        }
        Ok(())
    }

    #[test]
    fn accepts_inclusive_limits_and_unicode_dev_serial() -> Result<(), StartupError> {
        let sdk = "1.0.0-dev.1\u{0662}";
        let mut cat = catalogue_fixture();
        cat["sdk_version"] = Value::from(sdk);
        let catalogue = Catalogue::from_bytes(sco_pyjson::dumps(&cat).as_bytes())?;
        let id = format!("sco-{}", "x".repeat(60));
        let entry = format!("{}/{id}/SKILL.md", "d".repeat(182));
        let mut data = fixture();
        data["sdk_version"] = Value::from(sdk);
        data["workflows"] = json!([{
            "description": "\u{1f642}".repeat(1024), "entry": entry, "id": id,
            "files": [{
                "sha256": "128aa33e2b2a9cc17140c904bba15f270326397bcc62cbc5e4e59b196bd880c4",
                "text": "\u{03c0}".repeat(32768), "path": entry
            }]
        }]);
        data["content_sha256"] =
            Value::from("b5607be65c20baf0d39264549ed26f15549ef282b10bf1d7a4316668457083b8");
        let mut raw = sco_pyjson::dumps(&data).into_bytes();
        raw.resize(2 * 1024 * 1024, b' ');
        let index = load(&raw, &catalogue)?;
        assert_eq!(
            index.provenance["index_sha256"].as_str(),
            Some("7955a63c5d26f6c9eefafbdd68ac83189679137aba8f25b65ac851de3218904c")
        );
        Ok(())
    }

    #[test]
    fn handles_escaped_surrogates_like_python() -> Result<(), Box<dyn std::error::Error>> {
        let catalogue = catalogue()?;
        let cases: &[(&[u8], &str)] = &[
            (br#""\u03c0\ud800""#, r"UnicodeEncodeError: 'utf-8' codec can't encode character '\ud800' in position 1: surrogates not allowed"),
            (br#""\ud83d\ude42\ud800\ud800x\udc00""#, "UnicodeEncodeError: 'utf-8' codec can't encode characters in position 1-2: surrogates not allowed"),
        ];
        for &(raw, expected) in cases {
            let data = edited("/workflows/0/files/0/text", sco_pyjson::loads(raw)?, true);
            assert_refusal(&catalogue, &bytes(&data), None, expected);
        }
        let data = edited(
            "/workflows/0/description",
            sco_pyjson::loads(br#""\ud800""#)?,
            true,
        );
        assert!(startup(&catalogue, &bytes(&data), None, &mut no_warning).is_some());
        Ok(())
    }
}
