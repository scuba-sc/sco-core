// SPDX-License-Identifier: GPL-3.0-only
//! Generate the checked-in scaffolder's files without executing code from the repository root.

use std::borrow::Cow;
use std::fmt;

use crate::core::{
    py_repr, py_strip, read_recorded_example, sha256_hex, Map, ToolError, Value, MAX_EXAMPLE,
};
use crate::registry::Discovery;

use super::scaffold_c::render_c;
use super::scaffold_cpp::render_cpp;
use super::scaffold_cs::{cs_class, render_cs, render_cs_readme, render_csproj};
use super::scaffold_spec::{lookups, Lang, Service, Spec};
use super::scaffold_templates::{render_cmake, render_cmake_lua, render_ini, render_lua};

const SOURCE: &str = "sdk/tools/sco-new-plugin.py";
const SOURCE_PARTS: &[&str] = &["sdk", "tools", "sco-new-plugin.py"];
const SOURCE_SHA256: &str = "01075c97733b912bac88870c3c28d9d17c9610fdf5455433bfb1a3f66df8bc32";
const MAX_SERVICES: usize = 16;

enum Scaffolder {
    Available,
    Unavailable(&'static str),
}

impl Scaffolder {
    fn load(d: &Discovery) -> Self {
        let Some(root) = d.root() else {
            return Self::Unavailable("No --repo-root: sdk/tools/sco-new-plugin.py is not loaded");
        };
        let Ok(source) = read_recorded_example(root, SOURCE_PARTS, MAX_EXAMPLE) else {
            return Self::Unavailable(concat!(
                "sdk/tools/sco-new-plugin.py unavailable beneath --repo-root ",
                "(missing, symlink, not a regular file or over 256 KiB)"
            ));
        };
        if sha256_hex(source.as_bytes()) != SOURCE_SHA256 {
            return Self::Unavailable(concat!(
                "sdk/tools/sco-new-plugin.py beneath --repo-root is not the revision sco reproduces ",
                "(sco does not execute Python; use tools/sco-core-mcp/server.py with this checkout)"
            ));
        }
        Self::Available
    }
}

pub fn root_inputs(d: &Discovery) -> Vec<String> {
    let mut paths = vec![SOURCE.to_owned()];
    if d.root().is_some_and(|root| !root.lexists(&["sdk"])) {
        paths.push("tools/sco-new-plugin.py".to_owned());
    }
    paths
}

fn conclusions(lang: Option<&str>) -> Value {
    let instructions = match lang {
        Some("csharp") => concat!(
            "dotnet publish DIR -c Release -r win-x64 -o DIR/out/<id> -p:ScoSdk=<SDK folder>, ",
            "then sco-plugin-check DIR/out/<id>, with and without --short-tables (README.md in the files)."
        ),
        Some("lua") => concat!(
            "cmake -S DIR -B DIR/build -DSCO_SDK=<SDK folder> and cmake --build DIR/build --target check; ",
            "with Lua 5.4, lua5.4 <SDK folder>/tools/lua-check.lua DIR runs the script against a stand-in."
        ),
        _ => "cmake -S DIR -B DIR/build -DSCO_SDK=<SDK folder> and cmake --build DIR/build --target check.",
    };
    Value::Array(vec![
        concat!(
            "files maps each relative path to the text sdk/tools/sco-new-plugin.py's render_plugin ",
            "returns for this spec; nothing was written, built or checked."
        ).into(),
        format!("To use them, write the files into a missing or empty folder, then: {instructions}").into(),
        "The generator is read from --repo-root and run in this server process; it is not bound to the catalogue source_sha.".into(),
        concat!(
            "Native/C++/C# plugins declare API 1.1 to match exported info; Lua declares API 1.0. ",
            "Every service is optional; nothing generated here has been loaded by a host or run in game."
        ).into(),
    ])
}

fn refused(reason: impl fmt::Display) -> ToolError {
    ToolError::new(format!("Spec refused by sco-new-plugin: {reason}"))
}

/// Python `!r` for any JSON value in a spec diagnostic.
struct Repr<'a>(&'a Value);

impl fmt::Display for Repr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Null => f.write_str("None"),
            Value::Bool(b) => f.write_str(if *b { "True" } else { "False" }),
            Value::Number(_) => f.write_str(&sco_pyjson::dumps(self.0)),
            Value::String(s) => f.write_str(&py_repr(s)),
            Value::Array(entries) => {
                f.write_str("[")?;
                for (i, entry) in entries.iter().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}", Repr(entry))?;
                }
                f.write_str("]")
            }
            Value::Object(entries) => {
                f.write_str("{")?;
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}: {}", py_repr(key), Repr(value))?;
                }
                f.write_str("}")
            }
        }
    }
}

fn python_ord(c: char) -> u32 {
    if sco_pyjson::is_surrogate_stand_in(c) {
        u32::from(c) - 0x10f800 + 0xd800
    } else {
        u32::from(c)
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn id_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
}

// Python's regex `match` with a final `$` also accepts a match right before one final LF.
fn dollar_end(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

fn version_part(s: &str) -> Option<u32> {
    if (1..=5).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse::<u16>().ok().map(u32::from)
    } else {
        None
    }
}

fn parse_service(text: &str) -> Result<Service, ToolError> {
    let stripped = py_strip(text);
    let (name, version) = stripped.split_once('@').unwrap_or((stripped, ""));
    if name.len() > 63
        || !dollar_end(name)
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(id_byte))
    {
        return Err(refused(format_args!(
            "service '{text}': use 1-63 characters from a-z, 0-9, _ and ., no empty dotted parts"
        )));
    }
    let (major, minor) = if version.is_empty() {
        (1, 0)
    } else {
        dollar_end(version)
            .split_once('.')
            .and_then(|(major, minor)| version_part(major).zip(version_part(minor)))
            .ok_or_else(|| {
                refused(format_args!(
                    "service '{text}': the version is MAJOR.MINOR, each 0-65535"
                ))
            })?
    };
    Ok(Service {
        name: name.to_owned(),
        major,
        minor,
    })
}

fn services(value: &Value) -> Result<Vec<Service>, ToolError> {
    let mut result = Vec::new();
    let mut add = |text: &str| {
        let service = parse_service(text)?;
        if result.iter().any(|s: &Service| s.name == service.name) {
            return Err(refused(format_args!(
                "service '{}' is listed twice",
                service.name
            )));
        }
        result.push(service);
        Ok(())
    };
    // normalize iterates `spec.get("services") or ()`; the MCP schema admits arrays only.
    match value {
        Value::Array(entries) => {
            for entry in entries {
                let text = entry.as_str().ok_or_else(|| {
                    refused(format_args!("service {} must be a string", Repr(entry)))
                })?;
                add(text)?;
            }
        }
        Value::String(s) => {
            let mut buf = [0; 4];
            for c in s.chars() {
                add(c.encode_utf8(&mut buf))?;
            }
        }
        Value::Object(o) => {
            for key in o.keys() {
                add(key)?;
            }
        }
        Value::Bool(true) => return Err(ToolError::new("'bool' object is not iterable")),
        Value::Number(n) if truthy(value) => {
            let kind = if n.is_f64() { "float" } else { "int" };
            return Err(ToolError::new(format!("'{kind}' object is not iterable")));
        }
        Value::Null | Value::Bool(false) | Value::Number(_) => {}
    }
    // Later entries can be malformed or repeated: those refusals precede the count check.
    if result.len() > MAX_SERVICES {
        return Err(refused(format_args!("at most {MAX_SERVICES} services")));
    }
    Ok(result)
}

fn default_name(id: &str) -> String {
    let mut name = String::with_capacity(id.len());
    for word in id.split('_').filter(|word| !word.is_empty()) {
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
    }
    if name.is_empty() {
        name.push_str(id);
    } else {
        // The id pattern has already admitted only ASCII lowercase letters, digits, `_` and final LF.
        name[..1].make_ascii_uppercase();
    }
    name
}

fn text_error(label: &str, value_repr: impl fmt::Display) -> ToolError {
    refused(format_args!(
        "{label} {value_repr}: 1-63 characters from A-Z, a-z, 0-9, space and _.,()+-"
    ))
}

fn label_text<'a>(
    args: &'a Map,
    label: &str,
    default: impl FnOnce() -> Cow<'a, str>,
) -> Result<String, ToolError> {
    let text = match args.get(label).filter(|v| truthy(v)) {
        Some(Value::String(s)) => Cow::Borrowed(s.as_str()),
        Some(value) => return Err(text_error(label, Repr(value))),
        None => default(),
    };
    if !(1..=63).contains(&text.len())
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" _.,()+-".contains(&b))
        || py_strip(&text) != text.as_ref()
    {
        return Err(text_error(label, py_repr(&text)));
    }
    Ok(text.into_owned())
}

fn normalize(args: &Map) -> Result<Spec, ToolError> {
    let mut extra: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|&key| {
            !matches!(
                key,
                "id" | "lang" | "with_menu" | "services" | "name" | "author"
            )
        })
        .collect();
    if !extra.is_empty() {
        extra.sort_unstable_by(|a, b| a.chars().map(python_ord).cmp(b.chars().map(python_ord)));
        return Err(refused(format_args!(
            "unknown spec key(s): {}",
            extra.join(", ")
        )));
    }
    let id_value = args.get("id").unwrap_or(&Value::Null);
    let id = id_value
        .as_str()
        .filter(|s| {
            let body = dollar_end(s);
            (1..=31).contains(&body.len()) && body.bytes().all(id_byte)
        })
        .ok_or_else(|| {
            refused(format_args!(
                "id {}: use 1-31 characters from a-z, 0-9 and _",
                Repr(id_value)
            ))
        })?;
    if matches!(id, "sco" | "host" | "menu" | "game") {
        return Err(refused(format_args!("id '{id}' is reserved")));
    }
    let lang_value = args.get("lang").unwrap_or(&Value::Null);
    let lang = match lang_value.as_str() {
        Some("c") => Lang::C,
        Some("cpp") => Lang::Cpp,
        Some("csharp") => Lang::Csharp,
        Some("lua") => Lang::Lua,
        _ => {
            return Err(refused(format_args!(
                "lang {}: use c, cpp, csharp or lua",
                Repr(lang_value)
            )))
        }
    };
    let with_menu = match args.get("with_menu") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(refused("with_menu must be true or false")),
    };
    let services = services(args.get("services").unwrap_or(&Value::Null))?;
    let name = label_text(args, "name", || Cow::Owned(default_name(id)))?;
    let author = label_text(args, "author", || Cow::Borrowed("you"))?;
    let spec = Spec {
        id: id.to_owned(),
        lang,
        with_menu,
        services,
        name,
        author,
    };
    if lang == Lang::Lua {
        let mut names = String::new();
        for service in lookups(&spec) {
            if !names.is_empty() {
                names.push_str(", ");
            }
            names.push_str(&service.name);
        }
        if !names.is_empty() {
            return Err(refused(format_args!(
                "lang lua can't look up services ({names}): the Lua sandbox has no query_service, \
                 only sco.widgets (with with_menu, --with-menu) and the sco.* tables in docs/lua.md. \
                 Drop services (--services), or use c, cpp or csharp"
            )));
        }
    }
    Ok(spec)
}

fn render_files(spec: &Spec) -> Map {
    let mut files = Map::with_capacity(if spec.lang == Lang::Csharp { 4 } else { 3 });
    files.insert("plugin.ini".into(), render_ini(spec).into());
    match spec.lang {
        Lang::Csharp => {
            files.insert(format!("{}.csproj", spec.id), render_csproj(spec).into());
            files.insert(format!("{}.cs", cs_class(&spec.id)), render_cs(spec).into());
            files.insert("README.md".into(), render_cs_readme(spec).into());
        }
        Lang::Lua => {
            files.insert("CMakeLists.txt".into(), render_cmake_lua(spec).into());
            files.insert("main.lua".into(), render_lua(spec).into());
        }
        Lang::C | Lang::Cpp => {
            files.insert("CMakeLists.txt".into(), render_cmake(spec).into());
            let (suffix, source) = if spec.lang == Lang::C {
                ("c", render_c(spec))
            } else {
                ("cpp", render_cpp(spec))
            };
            files.insert(format!("{}.{suffix}", spec.id), source.into());
        }
    }
    files
}

pub fn generate_plugin_scaffold(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let (state, detail_key, detail, files) = match d.ext(Scaffolder::load).as_ref() {
        Scaffolder::Unavailable(reason) => {
            ("unavailable", "reason", Value::from(*reason), Map::new())
        }
        Scaffolder::Available => {
            let spec = normalize(args)?;
            (
                "available",
                "spec",
                Value::Object(args.clone()),
                render_files(&spec),
            )
        }
    };
    Ok(Value::Object(
        [
            ("source", SOURCE.into()),
            ("written", Value::Bool(false)),
            (
                "conclusions",
                conclusions(args.get("lang").and_then(Value::as_str)),
            ),
            ("state", state.into()),
            (detail_key, detail),
            ("files", Value::Object(files)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::core::{DiskRoot, MemoryRoot, RootFs};
    use crate::registry::testing::{catalogue_fixture, discovery};

    use super::*;

    const REFERENCE_SCRIPT: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../sdk/tools/sco-new-plugin.py"
    ));

    fn args(json: &str) -> Map {
        match sco_pyjson::loads(json.as_bytes()) {
            Ok(Value::Object(fields)) => fields,
            other => panic!("expected a JSON object fixture: {other:?}"),
        }
    }

    fn keys(value: &Value) -> Vec<&str> {
        let Value::Object(fields) = value else {
            panic!("expected an object")
        };
        fields.keys().map(String::as_str).collect()
    }

    fn memory(files: &'static [(&'static str, &'static [u8])]) -> Arc<dyn RootFs> {
        Arc::new(MemoryRoot::new(files))
    }

    fn assert_refused(input: &Map, reason: &str) {
        assert_eq!(
            normalize(input),
            Err(ToolError::new(format!(
                "Spec refused by sco-new-plugin: {reason}"
            )))
        );
    }

    #[test]
    fn checked_in_generator_matches_the_ported_revision() -> Result<(), crate::core::RootError> {
        let root = MemoryRoot::new(&[(SOURCE, REFERENCE_SCRIPT)]);
        let text = read_recorded_example(&root, SOURCE_PARTS, MAX_EXAMPLE)?;
        assert_eq!(
            sha256_hex(text.as_bytes()),
            SOURCE_SHA256,
            "update the scaffold port for the new generator"
        );
        Ok(())
    }

    #[test]
    fn normalization_reports_the_first_python_spec_error() {
        for (input, reason) in [
            (r#"{"zz":null,"id":null,"aa":false}"#, "unknown spec key(s): aa, zz"),
            (r#"{"\ue000":1,"\ud800":2,"\u00e9":3}"#, "unknown spec key(s): é, \u{10f800}, \u{e000}"),
            ("{}", "id None: use 1-31 characters from a-z, 0-9 and _"),
            (r#"{"id":"no'good\u000b\ud800"}"#, r#"id "no'good\x0b\ud800": use 1-31 characters from a-z, 0-9 and _"#),
            (r#"{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#, "id 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa': use 1-31 characters from a-z, 0-9 and _"),
            (r#"{"id":"demo","lang":["c",null]}"#, "lang ['c', None]: use c, cpp, csharp or lua"),
            (r#"{"id":"demo","lang":"c","with_menu":0}"#, "with_menu must be true or false"),
            (r#"{"id":"demo","lang":"c","services":[{"tab\tkey":[null,true,false,-0.0,1.5e-05,18446744073709551615,"one'quote"]}]}"#,
             r#"service {'tab\tkey': [None, True, False, -0.0, 1.5e-05, 18446744073709551615, "one'quote"]} must be a string"#),
            (r#"{"id":"demo","lang":"c","services":["bad..name@65536.0"]}"#,
             "service 'bad..name@65536.0': use 1-63 characters from a-z, 0-9, _ and ., no empty dotted parts"),
            (r#"{"id":"demo","lang":"c","services":["demo.echo@1.65536"]}"#,
             "service 'demo.echo@1.65536': the version is MAJOR.MINOR, each 0-65535"),
            (r#"{"id":"demo","lang":"c","services":["demo.echo@000001.0"]}"#,
             "service 'demo.echo@000001.0': the version is MAJOR.MINOR, each 0-65535"),
            (r#"{"id":"demo","lang":"c","services":["demo.echo@1.0","demo.echo@2.0"]}"#,
             "service 'demo.echo' is listed twice"),
            (r#"{"id":"demo","lang":"c","services":["demo.echo@1.0","demo.echo@2.65536"]}"#,
             "service 'demo.echo@2.65536': the version is MAJOR.MINOR, each 0-65535"),
            (r#"{"id":"demo","lang":"c","name":" padded ","author":true}"#,
             "name ' padded ': 1-63 characters from A-Z, a-z, 0-9, space and _.,()+-"),
            (r#"{"id":"demo","lang":"c","author":true}"#,
             "author True: 1-63 characters from A-Z, a-z, 0-9, space and _.,()+-"),
            (r#"{"id":"demo\n","lang":"c"}"#,
             r"name 'Demo\n': 1-63 characters from A-Z, a-z, 0-9, space and _.,()+-"),
        ] {
            assert_refused(&args(input), reason);
        }
        for id in ["sco", "host", "menu", "game"] {
            assert_refused(
                &args(&format!(r#"{{"id":"{id}"}}"#)),
                &format!("id '{id}' is reserved"),
            );
        }
        let long = "a".repeat(64);
        assert_refused(
            &args(&format!(r#"{{"id":"demo","lang":"c","services":["{long}@1.0"]}}"#)),
            &format!("service '{long}@1.0': use 1-63 characters from a-z, 0-9, _ and ., no empty dotted parts"),
        );
        let mut input = args(r#"{"id":"demo","lang":"c"}"#);
        let entries = (0..17)
            .map(|i| Value::String(format!("demo.s{i}")))
            .collect();
        input.insert("services".to_owned(), Value::Array(entries));
        assert_refused(&input, "at most 16 services");
        // The fixture above inserted a services array.
        if let Value::Array(entries) = &mut input["services"] {
            entries.push("demo.s0".into());
        }
        assert_refused(&input, "service 'demo.s0' is listed twice");
    }

    #[test]
    fn names_authors_and_versions_follow_python_defaults() -> Result<(), ToolError> {
        let spec = normalize(&args(r#"{"id":"__alpha__beta_9_","lang":"c"}"#))?;
        assert_eq!(spec.name, "Alpha beta 9");
        assert_eq!(spec.author, "you");
        assert!(!spec.with_menu);
        assert!(spec.services.is_empty());

        let spec = normalize(&args(r#"{"id":"___","lang":"c","name":0,"author":[]}"#))?;
        assert_eq!(spec.name, "___");
        assert_eq!(spec.author, "you");

        let spec = normalize(&args(
            r#"{"id":"9_alpha","lang":"c","name":"A (B)-C.+_","author":"A Team, Inc.","services":["\u001f demo.echo@65535.00000 ","demo.other@","demo.third\n@00000.65535","demo.default"]}"#,
        ))?;
        assert_eq!(spec.name, "A (B)-C.+_");
        assert_eq!(spec.author, "A Team, Inc.");
        let rows: Vec<_> = spec
            .services
            .iter()
            .map(|s| (s.name.as_str(), s.major, s.minor))
            .collect();
        assert_eq!(
            rows,
            [
                ("demo.echo", 65535, 0),
                ("demo.other", 1, 0),
                ("demo.third\n", 0, 65535),
                ("demo.default", 1, 0)
            ]
        );
        Ok(())
    }

    #[test]
    fn lua_refuses_only_services_outside_its_menu() -> Result<(), ToolError> {
        let menu = normalize(&args(
            r#"{"id":"demo","lang":"lua","with_menu":true,"services":["sco.widgets@00.00002"]}"#,
        ))?;
        assert_eq!(
            menu.services,
            [Service {
                name: "sco.widgets".into(),
                major: 0,
                minor: 2
            }]
        );
        let reason = |names| {
            format!(
                "lang lua can't look up services ({names}): the Lua sandbox has no query_service, \
             only sco.widgets (with with_menu, --with-menu) and the sco.* tables in docs/lua.md. \
             Drop services (--services), or use c, cpp or csharp"
            )
        };
        assert_refused(
            &args(r#"{"id":"demo","lang":"lua","services":["sco.widgets"]}"#),
            &reason("sco.widgets"),
        );
        assert_refused(
            &args(
                r#"{"id":"demo","lang":"lua","with_menu":true,"services":["sco.widgets","demo.echo@1.0","demo.other"]}"#,
            ),
            &reason("demo.echo, demo.other"),
        );
        Ok(())
    }

    #[test]
    fn unavailable_precedes_normalization_and_preserves_the_response_shape() -> Result<(), ToolError>
    {
        let missing = "sdk/tools/sco-new-plugin.py unavailable beneath --repo-root (missing, symlink, not a regular file or over 256 KiB)";
        let different = "sdk/tools/sco-new-plugin.py beneath --repo-root is not the revision sco reproduces (sco does not execute Python; use tools/sco-core-mcp/server.py with this checkout)";
        let input = args(r#"{"id":"sco","lang":"lua"}"#);
        for (root, reason) in [
            (
                None,
                "No --repo-root: sdk/tools/sco-new-plugin.py is not loaded",
            ),
            (Some(memory(&[])), missing),
            (Some(memory(&[(SOURCE, b"\xff")])), missing),
            (
                Some(memory(&[(
                    SOURCE,
                    b"def render_plugin(spec): return {}\r\n",
                )])),
                different,
            ),
            (
                Some(memory(&[
                    ("sdk/marker", b""),
                    ("tools/sco-new-plugin.py", REFERENCE_SCRIPT),
                ])),
                missing,
            ),
        ] {
            let d = discovery(&catalogue_fixture(), root);
            let answer = generate_plugin_scaffold(&d, &input)?;
            assert_eq!(
                keys(&answer),
                [
                    "source",
                    "written",
                    "conclusions",
                    "state",
                    "reason",
                    "files"
                ]
            );
            assert_eq!(answer["source"], SOURCE);
            assert_eq!(answer["state"], "unavailable");
            assert_eq!(answer["reason"], reason);
            assert_eq!(answer["written"], false);
            assert_eq!(answer["files"], Value::Object(Map::new()));
            assert_eq!(answer["conclusions"][1], concat!(
                "To use them, write the files into a missing or empty folder, then: ",
                "cmake -S DIR -B DIR/build -DSCO_SDK=<SDK folder> and cmake --build DIR/build --target check; ",
                "with Lua 5.4, lua5.4 <SDK folder>/tools/lua-check.lua DIR runs the script against a stand-in."
            ));
        }
        Ok(())
    }

    #[test]
    fn available_preserves_spec_and_language_file_order() -> Result<(), ToolError> {
        let d = discovery(
            &catalogue_fixture(),
            Some(memory(&[("tools/sco-new-plugin.py", REFERENCE_SCRIPT)])),
        );
        assert_eq!(root_inputs(&d), [SOURCE, "tools/sco-new-plugin.py"]);
        let cases: &[(&str, &[&str])] = &[
            ("c", &["plugin.ini", "CMakeLists.txt", "9_small_demo.c"]),
            ("cpp", &["plugin.ini", "CMakeLists.txt", "9_small_demo.cpp"]),
            (
                "csharp",
                &[
                    "plugin.ini",
                    "9_small_demo.csproj",
                    "Plugin9SmallDemoPlugin.cs",
                    "README.md",
                ],
            ),
            ("lua", &["plugin.ini", "CMakeLists.txt", "main.lua"]),
        ];
        for &(lang, paths) in cases {
            let input = args(&format!(r#"{{"lang":"{lang}","id":"9_small_demo"}}"#));
            let answer = generate_plugin_scaffold(&d, &input)?;
            assert_eq!(
                keys(&answer),
                ["source", "written", "conclusions", "state", "spec", "files"]
            );
            assert_eq!(answer["state"], "available");
            assert_eq!(keys(&answer["spec"]), ["lang", "id"]);
            assert_eq!(answer["spec"], Value::Object(input));
            assert_eq!(keys(&answer["files"]), paths);
        }
        Ok(())
    }

    #[test]
    fn first_use_snapshots_success_and_failure() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("sdk/tools"))?;
        let path = dir.path().join(SOURCE);
        let root: Arc<dyn RootFs> = Arc::new(DiskRoot::new(dir.path())?);
        let catalogue = catalogue_fixture();
        let missing = discovery(&catalogue, Some(root.clone()));
        let present = discovery(&catalogue, Some(root));
        let input = args(r#"{"id":"sco","lang":"c"}"#);
        assert_eq!(root_inputs(&present), [SOURCE]);
        let unavailable = generate_plugin_scaffold(&missing, &input)?;
        assert_eq!(unavailable["state"], "unavailable");

        std::fs::write(&path, REFERENCE_SCRIPT)?;
        assert_eq!(generate_plugin_scaffold(&missing, &input)?, unavailable);
        let reserved = ToolError::new("Spec refused by sco-new-plugin: id 'sco' is reserved");
        assert_eq!(
            generate_plugin_scaffold(&present, &input),
            Err(reserved.clone())
        );
        std::fs::remove_file(path)?;
        assert_eq!(generate_plugin_scaffold(&present, &input), Err(reserved));
        Ok(())
    }
}
