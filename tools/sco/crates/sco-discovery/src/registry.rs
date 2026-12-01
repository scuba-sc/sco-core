// SPDX-License-Identifier: GPL-3.0-only
//! Discovery profiles, startup snapshots, argument dispatch and MCP tool result envelopes.

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::catalogue::Catalogue;
use crate::core::{python_os_error_class, ArgumentSchema, Map, RootFs, ToolError, Value};
use crate::tools::{
    catalogue_tools, compat, examples, guides, manifest, natives, scaffold, status, workflows,
};

pub enum CatalogueSource {
    Path(PathBuf),
    Bytes {
        catalogue: Cow<'static, [u8]>,
        workflows: Option<Cow<'static, [u8]>>,
        guides: Option<Cow<'static, [u8]>>,
    },
}

pub enum WorkflowSource {
    Default,
    Explicit(String),
    Bytes(Cow<'static, [u8]>),
    Disabled,
}

pub struct Options {
    pub catalogue: CatalogueSource,
    pub root: Option<Arc<dyn RootFs>>,
    pub minimal_tools: bool,
    pub workflows: Option<String>,
    pub guides: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupError {
    pub class: String,
    pub detail: Option<String>,
}

impl StartupError {
    pub(crate) fn value(detail: impl Into<String>) -> Self {
        Self {
            class: "ValueError".to_owned(),
            detail: Some(detail.into()),
        }
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.class)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for StartupError {}

impl From<io::Error> for StartupError {
    fn from(error: io::Error) -> Self {
        Self {
            class: python_os_error_class(&error).to_owned(),
            detail: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    fn invalid(message: &str) -> Self {
        Self {
            code: -32602,
            message: message.to_owned(),
            data: None,
        }
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcError {}

type Handler = fn(&Discovery, &Map) -> Result<Value, ToolError>;

struct Profiles {
    definitions: Vec<Value>,
    minimal_end: usize,
    extended_end: usize,
}

static PROFILES: LazyLock<Profiles> = LazyLock::new(|| {
    // The included JSON is the fixed, captured tools/list response grouped by profile.
    let mut source = sco_pyjson::loads(include_str!("../data/tool-definitions.json").as_bytes())
        .expect("built-in tool definitions are strict JSON");
    let mut group = |key: &str| match source[key].take() {
        Value::Array(definitions) => definitions,
        _ => unreachable!("built-in tool profile is an array"),
    };
    let mut definitions = group("minimal");
    let minimal_end = definitions.len();
    definitions.extend(group("extended"));
    let extended_end = definitions.len();
    definitions.extend(group("workflow"));
    Profiles {
        definitions,
        minimal_end,
        extended_end,
    }
});

struct Registered {
    index: usize,
    schema: ArgumentSchema<'static>,
    handler: Handler,
}

static REGISTERED: LazyLock<HashMap<&'static str, Registered>> = LazyLock::new(|| {
    PROFILES
        .definitions
        .iter()
        .enumerate()
        .map(|(index, definition)| {
            // Only the fixed discovery profiles above enter this registry.
            let name = definition["name"].as_str().expect("built-in tool name");
            let handler: Handler = match name {
                "search_api" => catalogue_tools::search_api,
                "get_symbol" => catalogue_tools::get_symbol,
                "list_services" => catalogue_tools::list_services,
                "get_example" => examples::get_example,
                "get_capability_status" => catalogue_tools::get_capability_status,
                "check_compatibility" => compat::check_compatibility,
                "get_service_status" => status::get_service_status,
                "list_engine_natives" => natives::list_engine_natives,
                "get_engine_native" => natives::get_engine_native,
                "validate_manifest_and_widgets" => manifest::validate_manifest_and_widgets,
                "generate_plugin_scaffold" => scaffold::generate_plugin_scaffold,
                "search_guides" => guides::search_guides,
                "get_guide_section" => guides::get_guide_section,
                "list_workflows" => workflows::list_workflows,
                "get_workflow" => workflows::get_workflow,
                _ => unreachable!("built-in discovery tool has no handler: {name}"),
            };
            (
                name,
                Registered {
                    index,
                    schema: ArgumentSchema::new(&definition["inputSchema"]),
                    handler,
                },
            )
        })
        .collect()
});

const CALL_LIMIT: usize = 120;
const WINDOW: Duration = Duration::from_secs(60);
const TOO_MANY_CALLS: &str = "Tool rate limit: 120 calls per 60 seconds; retry later";

type Extension = Arc<OnceLock<Arc<dyn Any + Send + Sync>>>;

pub struct Discovery {
    catalogue: Catalogue,
    options: Options,
    workflows: Option<workflows::WorkflowIndex>,
    enabled: usize,
    calls: Mutex<VecDeque<Instant>>,
    extensions: Mutex<HashMap<TypeId, Extension>>,
}

impl Discovery {
    pub fn open(mut options: Options, warn: &mut dyn FnMut(&str)) -> Result<Self, StartupError> {
        let catalogue = match &options.catalogue {
            CatalogueSource::Path(path) => Catalogue::from_path(path)?,
            CatalogueSource::Bytes { catalogue, .. } => Catalogue::from_bytes(catalogue)?,
        };
        let source = if options.minimal_tools {
            WorkflowSource::Disabled
        } else if options
            .workflows
            .as_ref()
            .is_some_and(|name| !name.is_empty())
        {
            // The presence check above also preserves a supplied empty string in Options.
            WorkflowSource::Explicit(options.workflows.take().expect("nonempty workflow path"))
        } else if let CatalogueSource::Bytes {
            workflows: Some(bytes),
            ..
        } = &mut options.catalogue
        {
            WorkflowSource::Bytes(std::mem::take(bytes))
        } else {
            WorkflowSource::Default
        };
        let workflows = workflows::startup(&catalogue, &source, catalogue.path(), warn);
        // An owned in-memory index can be large. Lend it to startup, then restore the options.
        match (&mut options.catalogue, source) {
            (_, WorkflowSource::Explicit(name)) => options.workflows = Some(name),
            (CatalogueSource::Bytes { workflows, .. }, WorkflowSource::Bytes(bytes)) => {
                *workflows = Some(bytes)
            }
            _ => {}
        }
        let enabled = if options.minimal_tools {
            PROFILES.minimal_end
        } else if workflows.is_some() {
            PROFILES.definitions.len()
        } else {
            PROFILES.extended_end
        };
        let discovery = Self {
            catalogue,
            options,
            workflows,
            enabled,
            calls: Mutex::new(VecDeque::new()),
            extensions: Mutex::new(HashMap::new()),
        };
        status::startup(&discovery);
        if !discovery.options.minimal_tools {
            natives::startup(&discovery);
        }
        Ok(discovery)
    }

    pub fn tool_definitions(&self) -> &[Value] {
        &PROFILES.definitions[..self.enabled]
    }

    pub fn call(&self, name: &str, arguments: Option<&Value>) -> Result<Value, RpcError> {
        let tool = REGISTERED
            .get(name)
            .filter(|tool| tool.index < self.enabled)
            .ok_or_else(|| RpcError::invalid("Unknown tool"))?;
        let empty;
        let arguments = match arguments {
            Some(value) => value
                .as_object()
                .ok_or_else(|| RpcError::invalid("Tool arguments must be an object"))?,
            None => {
                empty = Map::new();
                &empty
            }
        };
        let reservation = {
            // Only deque operations run under this mutex. Validation and handlers execute outside it.
            let mut calls = self.calls.lock().expect("rate-limit state is not poisoned");
            admit(&mut calls, Instant::now())
        };
        let answer = reservation
            .and_then(|()| tool.schema.validate(arguments))
            .and_then(|()| (tool.handler)(self, arguments));
        Ok(match answer {
            Ok(data) => self.render(data, false),
            Err(ToolError(message)) => {
                self.render(object([("error", Value::String(message))]), true)
            }
        })
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    pub fn root(&self) -> Option<&dyn RootFs> {
        self.options.root.as_deref()
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    pub fn workflows(&self) -> Option<&workflows::WorkflowIndex> {
        self.workflows.as_ref()
    }

    pub fn ext<T: Send + Sync + 'static>(&self, init: impl FnOnce(&Discovery) -> T) -> Arc<T> {
        let cell = {
            // No module code runs while the type map is locked.
            let mut map = self
                .extensions
                .lock()
                .expect("type registry is not poisoned");
            Arc::clone(map.entry(TypeId::of::<T>()).or_default())
        };
        let extension = Arc::clone(cell.get_or_init(|| Arc::new(init(self))));
        // A TypeId is inserted only through this method, together with its matching Arc<T>.
        match extension.downcast::<T>() {
            Ok(typed) => typed,
            Err(_) => unreachable!("extension type matches its TypeId"),
        }
    }

    pub fn error_result(&self, text: &str) -> Value {
        self.render(object([("error", Value::from(text))]), true)
    }

    fn render(&self, data: Value, is_error: bool) -> Value {
        let Value::Object(mut fields) = data else {
            unreachable!("tool handlers return data objects")
        };
        fields.insert("provenance".to_owned(), self.catalogue.provenance().clone());
        let data = Value::Object(fields);
        let content = object([
            ("type", Value::from("text")),
            ("text", Value::String(sco_pyjson::dumps(&data))),
        ]);
        object([
            ("content", Value::Array(vec![content])),
            ("structuredContent", data),
            ("isError", Value::Bool(is_error)),
        ])
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn admit(timestamps: &mut VecDeque<Instant>, now: Instant) -> Result<(), ToolError> {
    while timestamps
        .front()
        .is_some_and(|&old| now.duration_since(old) >= WINDOW)
    {
        timestamps.pop_front();
    }
    if timestamps.len() >= CALL_LIMIT {
        return Err(ToolError::new(TOO_MANY_CALLS));
    }
    timestamps.push_back(now);
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use serde_json::json;

    /// A schema-1 catalogue with independent neutral and game-pack records.
    pub(crate) fn catalogue_fixture() -> Value {
        fn table(service: &str, header: &str, member: &str) -> Value {
            json!({
                "source_header": header, "version_macro": "TABLE_VERSION", "members": [member],
                "size": 16, "version": 65537, "service": service, "context": "Sample table."
            })
        }
        fn record(
            id: &str,
            name: &str,
            member: &str,
            service: &str,
            header: &str,
            example: &str,
        ) -> Value {
            let mapping = json!({
                "status": "direct", "evidence": [{"path": header, "token": format!("{member}(")}],
                "tests": ["check.c"]
            });
            json!({
                "id": id, "kind": "table-method", "symbol": format!("{name}.{member}"),
                "table": name, "service": service, "version_macro": "TABLE_VERSION",
                "source_header": header, "signature": format!("int {member}(void)"),
                "member_extent": 16, "table_size": 16, "since": "1.0",
                "purpose": format!("Read the {member} value."), "buffer_contract": "No buffer.",
                "ownership": "Caller-owned.", "thread_affinity": "Any thread.",
                "callback_context": "No callback.", "reentrancy": "Reentrant.",
                "results": "An integer.", "absent_capability": "Unavailable.",
                "cleanup": "None.", "language_mappings": {
                    "c": mapping, "cpp": mapping, "csharp": mapping, "lua": mapping
                },
                "examples": [example], "tests": ["check.c"], "limitations": ["Static contract."]
            })
        }
        json!({
            "schema_version": 1, "sdk_version": "1.0.0", "game_pack_version": "1.2.0",
            "source_sha": "a".repeat(40),
            "contract_context": {
                "source": "notes", "reading_rules": "", "entrypoint_context": "", "remaining_gaps": ""
            },
            "tables": {
                "probe": table("example.probe", "include/probe.h", "read"),
                "sc_meter_v1": table("game.meter", "include/sc_meter.h", "sample")
            },
            "records": [
                record("probe-read", "probe", "read", "example.probe", "include/probe.h", "sdk/examples/probe.c"),
                record("meter-sample", "sc_meter_v1", "sample", "game.meter", "include/sc_meter.h", "sdk/examples/meter.lua")
            ]
        })
    }

    /// Start a default-profile server over a caller-modified catalogue and optional fake or disk root.
    pub(crate) fn discovery(catalogue: &Value, root: Option<Arc<dyn RootFs>>) -> Discovery {
        with_profile(catalogue, root, false)
    }

    pub(super) fn with_profile(
        catalogue: &Value,
        root: Option<Arc<dyn RootFs>>,
        minimal: bool,
    ) -> Discovery {
        let options = Options {
            catalogue: CatalogueSource::Bytes {
                catalogue: Cow::Owned(sco_pyjson::dumps(catalogue).into_bytes()),
                workflows: None,
                guides: None,
            },
            root,
            minimal_tools: minimal,
            workflows: None,
            guides: None,
        };
        // Test fixtures must be valid; no workflow source is supplied that could generate a warning.
        Discovery::open(options, &mut |line| {
            panic!("unexpected startup warning: {line}")
        })
        .expect("valid synthetic catalogue")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    // Unwraps assert only literal fixture shape, expected result variants and worker success.
    fn open(minimal: bool, bound: bool) -> Discovery {
        let mut fixture = testing::catalogue_fixture();
        if bound {
            fixture["schema_version"] = json!(2);
            fixture["status_registry_sha256"] = json!("c".repeat(64));
        }
        if minimal {
            testing::with_profile(&fixture, None, true)
        } else {
            testing::discovery(&fixture, None)
        }
    }

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn check_envelope(result: &Value, bound: bool) {
        assert_eq!(keys(result), ["content", "structuredContent", "isError"]);
        let data = &result["structuredContent"];
        assert_eq!(keys(data).last(), Some(&"provenance"));
        let mut provenance_keys = vec![
            "schema_version",
            "sdk_version",
            "game_pack_version",
            "source_sha",
        ];
        if bound {
            provenance_keys.push("status_registry_sha256");
        }
        assert_eq!(keys(&data["provenance"]), provenance_keys);
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(keys(&content[0]), ["type", "text"]);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(
            content[0]["text"].as_str(),
            Some(sco_pyjson::dumps(data).as_str())
        );
        assert_eq!(result["isError"], Value::Bool(data.get("error").is_some()));
    }

    #[test]
    fn calls_use_ordered_provenance_and_matching_text_content() {
        for bound in [false, true] {
            let d = open(true, bound);
            check_envelope(&d.call("list_services", None).unwrap(), bound);
            let refused = d.call("search_api", None).unwrap();
            check_envelope(&refused, bound);
            assert_eq!(
                refused["structuredContent"]["error"],
                "Unknown or missing argument; consult tools/list inputSchema"
            );
            assert_eq!(keys(&refused["structuredContent"]), ["error", "provenance"]);
            let success = d.render(json!({"sample":"é\n","value":1.0}), false);
            check_envelope(&success, bound);
            assert_eq!(success["isError"], false);
            assert!(success["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with(r#"{"sample":"\u00e9\n","value":1.0,"provenance":{"#));
        }
    }

    #[test]
    fn routing_errors_are_unmetered_but_schema_errors_spend_the_entire_budget() {
        let d = open(true, false);
        for name in [
            "",
            "unknown",
            "get_service_status",
            "get_workflow",
            "build_plugin_project",
        ] {
            assert_eq!(
                d.call(name, Some(&Value::Null)),
                Err(RpcError::invalid("Unknown tool"))
            );
        }
        for non_object in [Value::Null, json!(false), json!(1), json!(""), json!([])] {
            assert_eq!(
                d.call("list_services", Some(&non_object)),
                Err(RpcError::invalid("Tool arguments must be an object"))
            );
        }
        for _ in 0..CALL_LIMIT {
            let refusal = d.call("get_symbol", None).unwrap();
            assert_eq!(
                refusal["structuredContent"]["error"],
                "Unknown or missing argument; consult tools/list inputSchema"
            );
        }
        let refusal = d.call("get_symbol", None).unwrap();
        assert_eq!(refusal, d.error_result(TOO_MANY_CALLS));
        assert_eq!(refusal["isError"], true);
        assert_eq!(
            d.call("get_symbol", Some(&Value::Null)),
            Err(RpcError::invalid("Tool arguments must be an object"))
        );
    }

    #[test]
    fn only_calls_at_least_sixty_seconds_old_expire() {
        let first = Instant::now();
        let later = first + Duration::from_millis(1);
        let mut times = VecDeque::from([first]);
        times.extend(std::iter::repeat_n(later, CALL_LIMIT - 1));
        assert_eq!(
            admit(&mut times, first + WINDOW - Duration::from_nanos(1)),
            Err(ToolError::new(TOO_MANY_CALLS))
        );
        assert_eq!(admit(&mut times, first + WINDOW), Ok(()));
        assert_eq!(
            admit(&mut times, first + WINDOW),
            Err(ToolError::new(TOO_MANY_CALLS))
        );
        assert_eq!(admit(&mut times, later + WINDOW), Ok(()));
        assert_eq!(times.len(), 2);
    }

    #[test]
    fn profiles_omit_absent_workflows_and_never_offer_project_tools() {
        let names = |d: &Discovery| {
            d.tool_definitions()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let minimal = names(&open(true, false));
        assert_eq!(
            minimal,
            [
                "search_api",
                "get_symbol",
                "list_services",
                "get_example",
                "get_capability_status",
                "check_compatibility"
            ]
        );
        let extended = names(&open(false, false));
        assert_eq!(extended[..minimal.len()], minimal[..]);
        assert_eq!(
            extended[minimal.len()..],
            [
                "get_service_status",
                "list_engine_natives",
                "get_engine_native",
                "validate_manifest_and_widgets",
                "generate_plugin_scaffold",
                "search_guides",
                "get_guide_section"
            ]
        );
    }

    #[test]
    fn concurrent_extensions_initialize_once_and_may_use_other_extensions() {
        struct Length(usize);
        let d = open(true, false);
        let count = AtomicUsize::new(0);
        let start = Barrier::new(4);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        d.ext(|d| {
                            count.fetch_add(1, Ordering::SeqCst);
                            Length(d.ext(|_| String::from("abc")).len())
                        })
                    })
                })
                .collect();
            let values: Vec<_> = workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect();
            assert_eq!(values[0].0, 3);
            assert!(values.iter().all(|v| Arc::ptr_eq(&values[0], v)));
        });
        assert_eq!(count.into_inner(), 1);
    }
}
