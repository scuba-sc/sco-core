// SPDX-License-Identifier: GPL-3.0-only
//! Typed author actions. Cargo and the headless host always run as separate processes.
#![forbid(unsafe_code)]

mod build;
mod files;
mod process;
mod project;
mod synthetic;

pub use files::{Artifact, FileId};
pub use process::{Step, Stream};
pub use synthetic::Witness;

use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");
const TARGET: &str = "windows-x86_64";
const TRIPLE: &str = "x86_64-pc-windows-msvc";
const MANIFEST: &str = "sco-extension.toml";
const CASE: &str = "sco-first-load.toml";
const OUTPUT: &str = ".sco";
type Result<T> = std::result::Result<T, Diagnostic>;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    New,
    Build,
    Check,
    Test,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::New => "new",
            Self::Build => "build",
            Self::Check => "check",
            Self::Test => "test",
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub stage: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Cause>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "layer", content = "code", rename_all = "lowercase")]
pub enum Cause {
    Package(&'static str),
    Abi(sco_contracts::ResultCode),
}

// One definition owns the textual ID and process exit of every supported project failure.
macro_rules! errors {
    ($( $name:ident => ($id:literal, $exit:literal) ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug)]
        pub enum Code { $( $name ),+ }
        impl Code {
            pub fn id(self) -> &'static str { match self { $( Self::$name => $id ),+ } }
        }
        fn exit_for(id: &str) -> u8 { match id { $( $id => $exit, )+ _ => 7 } }
    };
}
errors! {
    Arguments => ("CLI-001", 2), Selection => ("CLI-002", 2), Missing => ("CLI-003", 3),
    Mismatch => ("CLI-004", 3), Io => ("CLI-005", 4), Invalid => ("CLI-006", 4),
    Collision => ("CLI-007", 4), ChildFailed => ("CLI-008", 5), Deadline => ("CLI-009", 6),
    NoCase => ("CLI-010", 5), Observation => ("CLI-011", 5), Artifact => ("CLI-012", 4),
    Receipt => ("CLI-014", 7), ChildLost => ("CLI-015", 5),
}

impl Diagnostic {
    pub fn new(code: Code, stage: &'static str, message: impl ToString) -> Self {
        Self {
            code: code.id(),
            stage,
            message: message.to_string(),
            cause: None,
        }
    }
    fn io(stage: &'static str, path: &Path, error: std::io::Error) -> Self {
        Self::new(Code::Io, stage, format_args!("{}: {error}", path.display()))
    }
    fn package(stage: &'static str, code: Code, error: sco_package::PackageError) -> Self {
        Self {
            cause: Some(Cause::Package(error.code())),
            ..Self::new(code, stage, error)
        }
    }
}
impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}]: {}", self.code, self.stage, self.message)
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Execution {
    pub timeout_secs: u64,
    pub output_limit: usize,
}
impl Default for Execution {
    fn default() -> Self {
        Self {
            timeout_secs: 600,
            output_limit: 32_768,
        }
    }
}
#[derive(Debug)]
pub struct NewProject {
    pub dest: PathBuf,
    pub id: Option<String>,
    pub sdk: Option<PathBuf>,
    pub capabilities: Vec<String>,
    pub execution: Execution,
}
#[derive(Debug)]
pub struct ProjectRequest {
    pub project: PathBuf,
    pub sdk: Option<PathBuf>,
    pub execution: Execution,
}
#[derive(Debug)]
pub struct TestRequest {
    pub project: ProjectRequest,
    pub host: Option<PathBuf>,
    pub report: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Inputs {
    pub project: PathBuf,
    pub sdk: Option<PathBuf>,
    pub requested_sdk_version: &'static str,
    pub target: &'static str,
    pub rust_target: &'static str,
    pub execution: Execution,
}
#[derive(Debug, Serialize)]
pub struct Outcome {
    pub schema: u32,
    pub action: Action,
    pub ok: bool,
    pub exit_code: u8,
    pub inputs: Inputs,
    pub diagnostics: Vec<Diagnostic>,
    pub steps: Vec<Step>,
    pub artifacts: Vec<Artifact>,
    pub evidence: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_load: Option<Witness>,
}
impl Outcome {
    fn new(action: Action, project: PathBuf, sdk: Option<PathBuf>, execution: Execution) -> Self {
        Self {
            schema: 1,
            action,
            ok: true,
            exit_code: 0,
            inputs: Inputs {
                project,
                sdk,
                requested_sdk_version: SDK_VERSION,
                target: TARGET,
                rust_target: TRIPLE,
                execution,
            },
            diagnostics: Vec::new(),
            steps: Vec::new(),
            artifacts: Vec::new(),
            evidence: Vec::new(),
            first_load: None,
        }
    }
    fn fail(&mut self, error: Diagnostic) {
        self.ok = false;
        self.exit_code = exit_for(error.code);
        self.diagnostics.push(error);
    }
    pub fn refused(action: Action, error: Diagnostic) -> Self {
        let mut out = Self::new(action, ".".into(), None, Execution::default());
        out.fail(error);
        out
    }
}
struct Run {
    outcome: Outcome,
    deadline: Instant,
}

pub fn new_project(req: NewProject) -> Outcome {
    decide(Action::New, req.dest, req.sdk, req.execution, |run| {
        project::scaffold(run, req.id.as_deref(), &req.capabilities)
    })
}
pub fn check(req: ProjectRequest, built: bool) -> Outcome {
    execute(Action::Check, req, |run, project| {
        build::check(run, project, built)
    })
}
pub fn build(req: ProjectRequest) -> Outcome {
    execute(Action::Build, req, build::build)
}
pub fn test(req: TestRequest) -> Outcome {
    execute(Action::Test, req.project, |run, project| {
        synthetic::test(run, project, req.host.as_deref(), req.report.as_deref())
    })
}
fn execute(
    action: Action,
    req: ProjectRequest,
    op: impl FnOnce(&mut Run, project::Project) -> Result<()>,
) -> Outcome {
    decide(action, req.project, req.sdk, req.execution, |run| {
        let project = project::inspect(run)?;
        op(run, project)
    })
}
fn decide(
    action: Action,
    path: PathBuf,
    sdk: Option<PathBuf>,
    execution: Execution,
    op: impl FnOnce(&mut Run) -> Result<()>,
) -> Outcome {
    let mut outcome = Outcome::new(action, path, sdk, execution);
    if !(1..=7200).contains(&execution.timeout_secs)
        || !(256..=262_144).contains(&execution.output_limit)
    {
        outcome.fail(Diagnostic::new(
            Code::Arguments,
            "request",
            "expected --timeout 1–7200 seconds and --output-limit 256–262144 bytes",
        ));
        return outcome;
    }
    let mut run = Run {
        outcome,
        deadline: Instant::now() + Duration::from_secs(execution.timeout_secs),
    };
    if let Err(err) = op(&mut run) {
        run.outcome.fail(err);
    }
    run.outcome
}
