// SPDX-License-Identifier: GPL-3.0-only
use super::catalogue_tools::symbol_for_args;
use crate::core::{
    casefold, example_parts, posix_suffix, read_recorded_example, Map, RootError, ToolError, Value,
    MAX_EXAMPLE,
};
use crate::registry::Discovery;

const MAX_EXAMPLES: usize = 16;
const EXTENSIONS: [(&str, &[&str]); 4] = [
    ("c", &[".c", ".h"]),
    ("cpp", &[".cpp", ".cc", ".cxx", ".hpp", ".hxx"]),
    ("csharp", &[".cs"]),
    ("lua", &[".lua"]),
];

fn example_paths(record: &Value) -> impl ExactSizeIterator<Item = &str> {
    // Catalogue validation requires the examples array and checks every element is a string.
    record["examples"]
        .as_array()
        .expect("validated example array")
        .iter()
        .map(|path| path.as_str().expect("validated example path string"))
}

fn example_read_error(error: RootError) -> ToolError {
    match error {
        RootError::Refused(error) => error,
        // Python catches OSError and UnicodeError (decode and encode failures alike) here.
        RootError::Io(_) | RootError::UnicodeDecode(_) | RootError::UnicodeEncode(_) => {
            ToolError::new(
                "Example unavailable: requires a contained regular UTF-8 file without symlinks",
            )
        }
    }
}

pub fn get_example(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let record = symbol_for_args(d, args)?;
    let paths = example_paths(record);
    if paths.len() > MAX_EXAMPLES {
        return Err(ToolError::new("Example result exceeds 16 files"));
    }
    // The input schema requires a string if the language argument is present.
    let language = args
        .get("language")
        .map(|value| value.as_str().expect("validated example language"));
    let root = d.root();
    let mut items = Vec::new();
    let mut available = [false; EXTENSIONS.len()];
    for path in paths {
        let parts = example_parts(path)?;
        if let Some(language) = language {
            // The parser rejects paths with no components.
            let name = parts.last().expect("validated final component");
            let suffix = casefold(posix_suffix(name));
            let Some(index) = EXTENSIONS
                .iter()
                .position(|(_, suffixes)| suffixes.contains(&suffix.as_str()))
            else {
                continue;
            };
            available[index] = true;
            if EXTENSIONS[index].0 != language {
                continue;
            }
        }
        let content = root
            .map(|root| {
                read_recorded_example(root, &parts, MAX_EXAMPLE).map_err(example_read_error)
            })
            .transpose()?;
        let mut item = Map::with_capacity(1 + usize::from(content.is_some()));
        item.insert("path".to_owned(), Value::from(path));
        if let Some(content) = content {
            item.insert("content".to_owned(), Value::from(content));
        }
        items.push(Value::Object(item));
    }

    let missed_language = language.filter(|_| items.is_empty());
    let mut answer = Map::with_capacity(if missed_language.is_some() { 4 } else { 2 });
    answer.insert("examples".to_owned(), Value::Array(items));
    answer.insert("paths_only".to_owned(), Value::Bool(root.is_none()));
    if let Some(language) = missed_language {
        add_language_hint(&mut answer, language, available);
    }
    Ok(Value::Object(answer))
}

fn add_language_hint(answer: &mut Map, language: &str, available: [bool; EXTENSIONS.len()]) {
    let mut present = Vec::new();
    let hint = if available.contains(&true) {
        let mut hint = format!("This contract has no {language} example; it has examples in: ");
        for ((name, _), has_examples) in EXTENSIONS.into_iter().zip(available) {
            if has_examples {
                if !present.is_empty() {
                    hint.push_str(", ");
                }
                hint.push_str(name);
                present.push(Value::from(name));
            }
        }
        hint.push_str(". Call get_example without a language, or with one of those.");
        hint
    } else {
        "This contract lists no examples in any language.".to_owned()
    };
    answer.insert("languages_with_examples".to_owned(), Value::Array(present));
    answer.insert("hint".to_owned(), Value::String(hint));
}

pub fn root_inputs(d: &Discovery) -> Vec<String> {
    let mut names = Vec::new();
    for path in d.catalogue().records().iter().flat_map(example_paths) {
        // Invalid paths are refused before any root lookup; embed only readable spellings.
        let Ok(parts) = example_parts(path) else {
            continue;
        };
        names.push(parts.join("/"));
        if parts.len() > 1 && parts[0] == "sdk" {
            names.push(parts[1..].join("/"));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sco_pyjson::dumps;

    use super::*;
    use crate::core::MemoryRoot;
    use crate::registry::testing::{catalogue_fixture, discovery};

    const MIXED_PATHS: &[&str] = &[
        "./sdk//examples/./probe.HXX",
        "examples/third.LUA",
        "sdk/examples/probe.c",
        "extras/read.H",
    ];

    fn with_paths(paths: &[&str]) -> Value {
        let mut catalogue = catalogue_fixture();
        catalogue["records"][0]["examples"] = paths.iter().copied().collect();
        catalogue
    }

    fn example_args(language: Option<&str>) -> Map {
        let mut args = Map::from_iter([("symbol_or_id".to_owned(), Value::from("probe-read"))]);
        if let Some(language) = language {
            args.insert("language".to_owned(), Value::from(language));
        }
        args
    }

    fn example(d: &Discovery, language: Option<&str>) -> Result<String, ToolError> {
        get_example(d, &example_args(language)).map(|reply| dumps(&reply))
    }

    #[test]
    fn example_filters_archive_files_but_returns_the_recorded_path() {
        let root = MemoryRoot::new(&[("examples/probe.HXX", b"alpha\r\nbeta\rgamma\n")]);
        let d = discovery(&with_paths(MIXED_PATHS), Some(Arc::new(root)));
        assert_eq!(
            example(&d, Some("cpp")).as_deref(),
            Ok(concat!(
                r#"{"examples":[{"path":"./sdk//examples/./probe.HXX","content":"alpha\nbeta\ngamma\n"}],"#,
                r#""paths_only":false}"#
            ))
        );
        assert_eq!(
            root_inputs(&d),
            [
                "sdk/examples/probe.HXX",
                "examples/probe.HXX",
                "examples/third.LUA",
                "sdk/examples/probe.c",
                "examples/probe.c",
                "extras/read.H",
                "sdk/examples/meter.lua",
                "examples/meter.lua",
            ]
        );
    }

    #[test]
    fn example_without_root_returns_paths_and_ordered_language_hints() {
        let d = discovery(&catalogue_fixture(), None);
        assert_eq!(
            example(&d, None).as_deref(),
            Ok(r#"{"examples":[{"path":"sdk/examples/probe.c"}],"paths_only":true}"#)
        );

        let d = discovery(&with_paths(MIXED_PATHS), None);
        assert_eq!(
            example(&d, Some("csharp")).as_deref(),
            Ok(concat!(
                r#"{"examples":[],"paths_only":true,"languages_with_examples":["c","cpp","lua"],"#,
                r#""hint":"This contract has no csharp example; it has examples in: c, cpp, lua. "#,
                r#"Call get_example without a language, or with one of those."}"#
            ))
        );

        let d = discovery(&with_paths(&["examples/read.txt"]), None);
        assert_eq!(
            example(&d, Some("c")).as_deref(),
            Ok(concat!(
                r#"{"examples":[],"paths_only":true,"languages_with_examples":[],"#,
                r#""hint":"This contract lists no examples in any language."}"#
            ))
        );
    }

    #[test]
    fn example_refuses_a_missing_checkout_file_or_invalid_utf8() {
        let missing = MemoryRoot::new(&[
            ("sdk/other.txt", b""),
            ("examples/probe.c", b"not the checkout"),
        ]);
        let invalid = MemoryRoot::new(&[("sdk/examples/probe.c", b"\xff")]);
        for root in [missing, invalid] {
            let d = discovery(&catalogue_fixture(), Some(Arc::new(root)));
            assert_eq!(
                example(&d, None),
                Err(ToolError::new(
                    "Example unavailable: requires a contained regular UTF-8 file without symlinks"
                ))
            );
        }
    }

    #[test]
    fn example_count_and_path_safety_are_checked_before_filtering() {
        let at_limit = discovery(&with_paths(&["sdk/examples/probe.c"; 16]), None);
        assert_eq!(
            get_example(&at_limit, &example_args(None))
                .map(|reply| reply["examples"].as_array().map(Vec::len)),
            Ok(Some(16))
        );

        let wrong_paths = ["lost/../probe.c"; 17];
        let one = discovery(&with_paths(&wrong_paths[..1]), None);
        assert_eq!(
            example(&one, Some("cpp")),
            Err(ToolError::new(
                "Example path must stay inside the repository root"
            ))
        );
        let too_many = discovery(&with_paths(&wrong_paths), None);
        assert_eq!(
            example(&too_many, Some("cpp")),
            Err(ToolError::new("Example result exceeds 16 files"))
        );
    }
}
