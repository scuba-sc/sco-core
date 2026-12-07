// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod wasm;

use sco_project::{
    Action, Cause, Code, Diagnostic, Execution, NewProject, Outcome, ProjectRequest, TestRequest,
};
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::iter::Peekable;
use std::path::{self, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
sco — author tools for native Rust extensions on Windows x64

Usage: sco [OPTIONS] <COMMAND> [COMMAND OPTIONS]

Commands:
  new    Create a first-load project in an empty or missing directory
  build  Compile the project and stage the native artifact
  check  Validate source or staged build inputs without loading the extension
  test   Run the first-load case under the separate headless host
  run    Start a locked profile under the native or opted-in Wasm host
  wasm   Manage the optional prebuilt Wasm host (status, enable, import, remove)

Execution options (before or after the command):
  --json                 Emit one JSON outcome
  --timeout SECONDS      Action deadline, 1–7200 (default 600)
  --output-limit BYTES   Child output tail, 256–262144 (default 32768)

Information:
  -h, --help             Show help, or run sco <COMMAND> --help
  -V, --version          Show CLI and SDK version coordinates (standalone)

Paths are relative to the invocation directory.
For new, use --sdk DIR (or SCO_SDK) to select the source kit copied into the project.
";

const VERSION: &str = concat!(
    "sco CLI ",
    env!("CARGO_PKG_VERSION"),
    "\nRequired SDK: ",
    env!("CARGO_PKG_VERSION"),
    " (no kit inspected)\nCatalogue schema/digest: not embedded\n",
    "Source revision: not embedded\nOptional pack: none\n",
);

fn command_help(action: Action) -> &'static str {
    match action {
        Action::New => "\
Usage: sco new [--dest DIR] [--id ID] [--sdk DIR] [--lang rust] [--runtime native] [--cap ID@RANGE]...
Defaults to the current directory, its basename as the ID, and no service dependencies.
",
        Action::Build => "\
Usage: sco build [--project DIR] [--sdk DIR]
Compiles the project (default: current directory) and writes a staged build receipt.
",
        Action::Check => "\
Usage: sco check [--project DIR] [--sdk DIR] [--built]
Defaults to the current project and checks source only unless --built is supplied.
",
        Action::Test => "\
Usage: sco test [--project DIR] [--sdk DIR] [--host FILE] [--report FILE] [--suite first-load]
Runs the first-load suite in the current project by default; requires a current build.
",
    }
}

type Parsed<T> = Result<T, Diagnostic>;

#[derive(Default)]
struct Arguments {
    action: Option<Action>,
    error: Option<Diagnostic>,
    help: bool,
    version: bool,
    json: bool,
    timeout: Option<u64>,
    output_limit: Option<usize>,
    dest: Option<PathBuf>,
    project: Option<PathBuf>,
    sdk: Option<PathBuf>,
    id: Option<String>,
    lang: Option<String>,
    runtime: Option<String>,
    capabilities: Vec<String>,
    built: bool,
    host: Option<PathBuf>,
    report: Option<PathBuf>,
    suite: Option<String>,
}

impl Arguments {
    fn parse(input: impl Iterator<Item = OsString>) -> Self {
        let mut args = Self::default();
        let mut input = input.peekable();
        let mut saw_command = false;
        while let Some(arg) = input.next() {
            let parsed = if option_like(&arg) {
                args.option(&arg, &mut input)
            } else if saw_command {
                Err(argument_error(format_args!("unexpected argument {arg:?}")))
            } else {
                saw_command = true;
                args.action = match arg.to_str() {
                    Some("new") => Some(Action::New),
                    Some("build") => Some(Action::Build),
                    Some("check") => Some(Action::Check),
                    Some("test") => Some(Action::Test),
                    _ => None,
                };
                args.action
                    .map(|_| ())
                    .ok_or_else(|| argument_error(format_args!("unknown command {arg:?}")))
            };
            // Continue scanning after a syntax error so a later --json can select its rendering.
            if let Err(error) = parsed {
                args.error.get_or_insert(error);
            }
        }
        args
    }

    fn option(
        &mut self,
        option: &OsStr,
        input: &mut Peekable<impl Iterator<Item = OsString>>,
    ) -> Parsed<()> {
        let Some(flag) = option.to_str() else {
            return Err(argument_error(format_args!("unknown option {option:?}")));
        };
        let mut next = || value(input, flag);
        match flag {
            "--json" => enable(&mut self.json, "--json"),
            "-h" | "--help" => enable(&mut self.help, "--help"),
            "-V" | "--version" => enable(&mut self.version, "--version"),
            "--timeout" => set(&mut self.timeout, number(next()?, flag)?, flag),
            "--output-limit" => set(&mut self.output_limit, number(next()?, flag)?, flag),
            "--dest" => set(&mut self.dest, PathBuf::from(next()?), flag),
            "--project" => set(&mut self.project, PathBuf::from(next()?), flag),
            "--sdk" => set(&mut self.sdk, PathBuf::from(next()?), flag),
            "--id" => set(&mut self.id, text(next()?, flag)?, flag),
            "--lang" => set(&mut self.lang, text(next()?, flag)?, flag),
            "--runtime" => set(&mut self.runtime, text(next()?, flag)?, flag),
            "--cap" => {
                self.capabilities.push(text(next()?, flag)?);
                Ok(())
            }
            "--built" => enable(&mut self.built, flag),
            "--host" => set(&mut self.host, PathBuf::from(next()?), flag),
            "--report" => set(&mut self.report, PathBuf::from(next()?), flag),
            "--suite" => set(&mut self.suite, text(next()?, flag)?, flag),
            _ => Err(argument_error(format_args!("unknown option {option:?}"))),
        }
    }

    fn command(mut self) -> Parsed<Command> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        let new = matches!(self.action, Some(Action::New));
        let project = self.action.is_some() && !new;
        let check = matches!(self.action, Some(Action::Check));
        let test = matches!(self.action, Some(Action::Test));
        for (present, allowed, flag) in [
            (self.dest.is_some(), new, "--dest"),
            (self.id.is_some(), new, "--id"),
            (self.lang.is_some(), new, "--lang"),
            (self.runtime.is_some(), new, "--runtime"),
            (!self.capabilities.is_empty(), new, "--cap"),
            (self.project.is_some(), project, "--project"),
            (self.sdk.is_some(), self.action.is_some(), "--sdk"),
            (self.built, check, "--built"),
            (self.host.is_some(), test, "--host"),
            (self.report.is_some(), test, "--report"),
            (self.suite.is_some(), test, "--suite"),
            (self.json, self.action.is_some(), "--json"),
            (self.timeout.is_some(), self.action.is_some(), "--timeout"),
            (
                self.output_limit.is_some(),
                self.action.is_some(),
                "--output-limit",
            ),
        ] {
            if !present {
                continue;
            }
            if self.help || self.version {
                return Err(argument_error(format_args!(
                    "{flag} cannot be combined with --help or --version"
                )));
            }
            if !allowed {
                return Err(argument_error(match self.action {
                    Some(action) => format!("{flag} is not an option for {action}"),
                    None => format!("{flag} requires a command"),
                }));
            }
        }
        if self.version {
            if self.help || self.action.is_some() {
                return Err(argument_error("--version must be used on its own"));
            }
            return Ok(Command::Info(VERSION));
        }
        let Some(action) = self.action else {
            return Ok(Command::Info(USAGE));
        };
        if self.help {
            return Ok(Command::Info(command_help(action)));
        }
        if let Some(lang) = self.lang.filter(|lang| lang != "rust") {
            return Err(Diagnostic::new(
                Code::Missing,
                "selection",
                format_args!("no {lang:?} scaffold is shipped; use --lang rust"),
            ));
        }
        if let Some(runtime) = self.runtime.filter(|runtime| runtime != "native") {
            return Err(Diagnostic::new(
                Code::Mismatch,
                "selection",
                format_args!(
                    "runtime {runtime:?} does not match the Rust starter; use --runtime native"
                ),
            ));
        }
        if let Some(suite) = self.suite.filter(|suite| suite != "first-load") {
            return Err(Diagnostic::new(
                Code::NoCase,
                "selection",
                format_args!("suite {suite:?} has no runnable cases; use --suite first-load"),
            ));
        }

        let defaults = Execution::default();
        let execution = Execution {
            timeout_secs: self.timeout.unwrap_or(defaults.timeout_secs),
            output_limit: self.output_limit.unwrap_or(defaults.output_limit),
        };
        let root = self.dest.or(self.project).unwrap_or_else(|| ".".into());
        let request = ProjectRequest {
            project: invocation_path(root)?,
            sdk: resolve_optional(self.sdk)?,
            execution,
        };
        match action {
            Action::New => Ok(Command::New(NewProject {
                dest: request.project,
                id: self.id,
                sdk: request.sdk,
                capabilities: self.capabilities,
                execution,
            })),
            Action::Build => Ok(Command::Build(request)),
            Action::Check => Ok(Command::Check(request, self.built)),
            Action::Test => Ok(Command::Test(TestRequest {
                project: request,
                host: resolve_optional(self.host)?,
                report: resolve_optional(self.report)?,
            })),
        }
    }
}

fn option_like(arg: &OsStr) -> bool {
    arg.as_encoded_bytes().starts_with(b"-")
}

fn argument_error(message: impl ToString) -> Diagnostic {
    Diagnostic::new(Code::Arguments, "arguments", message)
}

fn value(input: &mut Peekable<impl Iterator<Item = OsString>>, flag: &str) -> Parsed<OsString> {
    input
        .next_if(|arg| !option_like(arg))
        .filter(|arg| !arg.is_empty())
        .ok_or_else(|| argument_error(format_args!("{flag} requires a value")))
}

fn text(value: OsString, flag: &str) -> Parsed<String> {
    value
        .into_string()
        .map_err(|_| argument_error(format_args!("{flag} requires a UTF-8 value")))
}

fn number<T: std::str::FromStr>(value: OsString, flag: &str) -> Parsed<T> {
    value
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| argument_error(format_args!("{flag} requires a decimal integer")))
}

fn set<T>(slot: &mut Option<T>, value: T, flag: &str) -> Parsed<()> {
    if slot.is_some() {
        return Err(argument_error(format_args!(
            "{flag} may be supplied only once"
        )));
    }
    *slot = Some(value);
    Ok(())
}

fn enable(slot: &mut bool, flag: &str) -> Parsed<()> {
    if *slot {
        return Err(argument_error(format_args!(
            "{flag} may be supplied only once"
        )));
    }
    *slot = true;
    Ok(())
}

fn invocation_path(path: PathBuf) -> Parsed<PathBuf> {
    path::absolute(&path).map_err(|error| {
        Diagnostic::new(
            Code::Io,
            "arguments",
            format_args!(
                "cannot resolve {} from the invocation directory: {error}",
                path.display()
            ),
        )
    })
}

fn resolve_optional(path: Option<PathBuf>) -> Parsed<Option<PathBuf>> {
    path.map(invocation_path).transpose()
}

enum Command {
    Info(&'static str),
    New(NewProject),
    Build(ProjectRequest),
    Check(ProjectRequest, bool),
    Test(TestRequest),
}

fn write_diagnostic(out: &mut impl Write, diagnostic: &Diagnostic) -> io::Result<()> {
    write!(out, "{diagnostic}")?;
    match diagnostic.cause {
        Some(Cause::Package(code)) if !diagnostic.message.starts_with(code) => {
            write!(out, " (package cause: {code})")?
        }
        Some(Cause::Abi(code)) => write!(out, " (ABI result: {code})")?,
        _ => {}
    }
    writeln!(out)
}

fn render(outcome: Outcome, json: bool) -> io::Result<u8> {
    if json {
        // Serialize before writing so encoding errors cannot leave a partial result on stdout.
        let (exit, mut bytes) = match serde_json::to_vec(&outcome) {
            Ok(bytes) => (outcome.exit_code, bytes),
            Err(error) => {
                let error = Diagnostic::new(Code::Receipt, "output", error);
                let refusal = Outcome::refused(outcome.action, error);
                let bytes = serde_json::to_vec(&refusal).map_err(io::Error::other)?;
                (refusal.exit_code, bytes)
            }
        };
        bytes.push(b'\n');
        let mut stdout = io::stdout().lock();
        stdout.write_all(&bytes)?;
        stdout.flush()?;
        return Ok(exit);
    }
    if outcome.ok {
        let mut stdout = io::stdout().lock();
        writeln!(
            stdout,
            "{}: {}",
            outcome.action,
            outcome.inputs.project.display()
        )?;
        for evidence in outcome.evidence {
            writeln!(stdout, "  evidence: {evidence}")?;
        }
        for artifact in outcome.artifacts {
            writeln!(stdout, "  {}: {}", artifact.role, artifact.path.display())?;
        }
        stdout.flush()?;
    }
    let mut stderr = io::stderr().lock();
    for diagnostic in &outcome.diagnostics {
        write_diagnostic(&mut stderr, diagnostic)?;
    }
    if !outcome.ok {
        for step in &outcome.steps {
            write!(
                stderr,
                "  {}: {} ({})",
                step.stage,
                step.program.display(),
                step.state
            )?;
            if let Some(exit) = step.exit_code {
                write!(stderr, ", child exit {exit}")?;
            } else if let Some(reason) = &step.termination {
                write!(stderr, ", {reason}")?;
            }
            writeln!(stderr)?;
            if step.state == "failed" {
                for stream in [&step.stdout, &step.stderr].into_iter().flatten() {
                    if !stream.tail.is_empty() {
                        writeln!(stderr, "{}", stream.tail.trim_end())?;
                    }
                }
            }
        }
    }
    Ok(outcome.exit_code)
}

fn run(args: Arguments) -> io::Result<u8> {
    let action = args.action;
    let json = args.json;
    let outcome = match args.command() {
        Ok(Command::Info(text)) => {
            io::stdout().lock().write_all(text.as_bytes())?;
            return Ok(0);
        }
        Ok(Command::New(request)) => sco_project::new_project(request),
        Ok(Command::Build(request)) => sco_project::build(request),
        Ok(Command::Check(request, built)) => sco_project::check(request, built),
        Ok(Command::Test(request)) => sco_project::test(request),
        Err(error) => match action {
            Some(action) => Outcome::refused(action, error),
            None => {
                let mut stderr = io::stderr().lock();
                write_diagnostic(&mut stderr, &error)?;
                writeln!(stderr, "Run sco --help for usage.")?;
                return Ok(2);
            }
        },
    };
    render(outcome, json)
}

fn main() -> ExitCode {
    type HostCommand = fn(&[OsString]) -> Result<u8, String>;
    let mut args = std::env::args_os().skip(1).peekable();
    let route: Option<HostCommand> = if args.next_if(|arg| arg == "wasm").is_some() {
        Some(wasm::command)
    } else if args.next_if(|arg| arg == "run").is_some() {
        Some(wasm::run)
    } else {
        None
    };
    if let Some(route) = route {
        return match route(&args.collect::<Vec<_>>()) {
            Ok(exit) => ExitCode::from(exit),
            Err(error) => {
                eprintln!("sco: {error}");
                ExitCode::FAILURE
            }
        };
    }
    match run(Arguments::parse(args)) {
        Ok(exit) => ExitCode::from(exit),
        Err(error) => {
            let diagnostic = Diagnostic::new(Code::Receipt, "output", error);
            let _ = write_diagnostic(&mut io::stderr().lock(), &diagnostic);
            ExitCode::from(7)
        }
    }
}
