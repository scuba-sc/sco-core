// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod cli;
mod embedded;
mod mcp;

use std::borrow::Cow;
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use cli::{Command, McpArgs};
use embedded::Embedded;
use sco_agents::{AgentKind, AgentReport, Env, Outcome, SetupOptions};
use sco_discovery::core::{DiskRoot, MemoryRoot, RootFs};
use sco_discovery::registry::{CatalogueSource, Discovery, Options, StartupError};
use sco_pyjson::Value;

#[cfg(windows)]
const HOME_VAR: &str = "USERPROFILE";
#[cfg(not(windows))]
const HOME_VAR: &str = "HOME";

// argv cannot contain NUL. This tag lets the text parser select a non-Unicode
// environment path without converting its OS spelling lossily or overriding a flag.
const NATIVE_CATALOGUE: &str = "\0";

fn main() -> ExitCode {
    let Ok(args) = env::args_os()
        .skip(1)
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("sco: command-line argument is not valid Unicode");
        return ExitCode::from(2);
    };
    let catalogue = env::var_os("SCO_CORE_CATALOGUE");
    let default = catalogue
        .as_deref()
        .map(|path| path.to_str().unwrap_or(NATIVE_CATALOGUE));
    let command = match cli::parse(&args, default, embedded::DATA.is_some()) {
        Ok(command) => command,
        Err(exit) => {
            eprint!("{}", exit.stderr);
            return ExitCode::from(exit.code);
        }
    };
    match run(command, catalogue) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command, env_catalogue: Option<OsString>) -> Result<ExitCode, String> {
    let data = embedded::DATA.as_ref();
    match command {
        Command::Help(text) => {
            print!("{text}");
            Ok(ExitCode::SUCCESS)
        }
        Command::Version => {
            println!("sco {}", env!("CARGO_PKG_VERSION"));
            if let Some(data) = data {
                println!(
                    "SDK {} (source {})",
                    data.sdk_version.escape_debug(),
                    data.source_sha
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Mcp(args) => {
            let discovery = open(discovery_options(args, data, env_catalogue))?;
            Ok(mcp::serve_stdio(Arc::new(discovery)))
        }
        Command::Setup {
            home,
            dry_run,
            no_install,
        } => setup(home, dry_run, no_install),
        Command::Doctor { home } => {
            let data = data.ok_or(
                "sco doctor: no SDK catalogue is embedded; cannot determine the expected tools",
            )?;
            doctor(home, data)
        }
    }
}

fn discovery_options(
    args: McpArgs,
    data: Option<&Embedded>,
    env_catalogue: Option<OsString>,
) -> Result<Options, StartupError> {
    let (catalogue, files) = match args.catalogue {
        Some(name) => {
            let path = if name == NATIVE_CATALOGUE {
                // Only main can supply this tag, and only for a present environment path.
                PathBuf::from(env_catalogue.expect("native catalogue path"))
            } else {
                PathBuf::from(name)
            };
            (CatalogueSource::Path(path), None)
        }
        None => {
            // The parser requires a catalogue in a build without embedded data.
            let data = data.expect("an embedded catalogue was selected");
            (
                CatalogueSource::Bytes {
                    catalogue: Cow::Borrowed(data.catalogue),
                    workflows: Some(Cow::Borrowed(data.workflows)),
                    guides: None,
                },
                Some(data.root_files),
            )
        }
    };
    let root = match args.repo_root {
        Some(path) => Some(Arc::new(DiskRoot::new(path)?) as Arc<dyn RootFs>),
        None => files.map(|files| Arc::new(MemoryRoot::new(files)) as Arc<dyn RootFs>),
    };
    Ok(Options {
        catalogue,
        root,
        minimal_tools: args.minimal_tools,
        workflows: args.workflows,
        guides: args.guides,
    })
}

fn open(options: Result<Options, StartupError>) -> Result<Discovery, String> {
    options
        .and_then(|options| Discovery::open(options, &mut |line| eprintln!("{line}")))
        .map_err(|error| format!("sco-core-mcp: catalogue refused: {error}"))
}

impl mcp::Backend for Discovery {
    fn tools(&self) -> Vec<Value> {
        self.tool_definitions().to_vec()
    }

    fn call(&self, name: &str, arguments: Option<&Value>) -> Result<Value, mcp::BackendError> {
        Discovery::call(self, name, arguments).map_err(|error| mcp::BackendError {
            code: error.code,
            message: error.message,
            data: error.data,
        })
    }

    fn error_result(&self, text: &str) -> Value {
        Discovery::error_result(self, text)
    }
}

fn resolve_home(explicit: Option<PathBuf>, system: Option<OsString>) -> Result<Env, String> {
    let home = explicit
        .or_else(|| system.filter(|value| !value.is_empty()).map(PathBuf::from))
        .ok_or_else(|| {
            format!("sco: home directory is not set; use --home DIR or set {HOME_VAR}")
        })?;
    // Agent processes need an absolute command even if setup received a relative --home.
    let path = if home.as_os_str().is_empty() {
        Path::new(".")
    } else {
        &home
    };
    let home = std::path::absolute(path)
        .map_err(|error| format!("sco: cannot resolve the home directory: {error}"))?;
    Ok(Env { home })
}

fn home_display<'a>(path: &'a Path, home: &Path) -> Cow<'a, Path> {
    match path.strip_prefix(home) {
        Ok(tail) if tail.as_os_str().is_empty() => Cow::Borrowed(Path::new("~")),
        Ok(tail) => Cow::Owned(Path::new("~").join(tail)),
        Err(_) => Cow::Borrowed(path),
    }
}

fn setup(home: Option<PathBuf>, dry_run: bool, no_install: bool) -> Result<ExitCode, String> {
    let env = resolve_home(home, env::var_os(HOME_VAR))?;
    let binary = if dry_run && !no_install {
        sco_agents::installed_binary_path(&env)
    } else {
        let running = env::current_exe()
            .map_err(|error| format!("sco setup: cannot locate the running binary: {error}"))?;
        if no_install {
            running
        } else {
            sco_agents::install_binary(&running, &env)
                .map_err(|error| format!("sco setup: could not install sco: {error}"))?
        }
    };
    let reports = sco_agents::setup(&env, &SetupOptions { binary, dry_run });
    write_setup_reports(io::stdout().lock(), &env.home, &reports)
        .map_err(|error| format!("sco setup: could not write the report: {error}"))
}

fn write_setup_reports(
    mut out: impl Write,
    home: &Path,
    reports: &[AgentReport],
) -> io::Result<ExitCode> {
    let mut ok = true;
    for report in reports {
        let agent = match report.agent {
            AgentKind::ClaudeCode => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::OpenCode => "OpenCode",
            AgentKind::Omp => "OMP",
        };
        let outcome = match report.outcome {
            Outcome::Updated => "updated",
            Outcome::AlreadyCurrent => "already current",
            Outcome::WouldUpdate => "would update",
            Outcome::ConfigMissing => "configuration missing",
            Outcome::Refused => {
                ok = false;
                "refused"
            }
        };
        write!(
            out,
            "{agent}: {outcome} {}",
            home_display(&report.config_path, home).display()
        )?;
        if let Some(backup) = &report.backup {
            // setup returns a backup only for a file it wrote beside the configuration.
            let name = backup.file_name().expect("backup has a file name");
            write!(out, "; backup: {}", Path::new(name).display())?;
        }
        if !report.detail.is_empty() && report.detail != outcome {
            let detail = report
                .detail
                .strip_prefix(outcome)
                .and_then(|tail| tail.strip_prefix("; "))
                .unwrap_or(&report.detail);
            write!(out, "; {detail}")?;
        }
        writeln!(out)?;
    }
    Ok(status(ok))
}

fn default_profile() -> McpArgs {
    McpArgs {
        catalogue: None,
        repo_root: None,
        minimal_tools: false,
        workflows: None,
        guides: None,
    }
}

fn doctor(home: Option<PathBuf>, data: &Embedded) -> Result<ExitCode, String> {
    let env = resolve_home(home, env::var_os(HOME_VAR))?;
    let names = open(discovery_options(default_profile(), Some(data), None))?
        .tool_definitions()
        .iter()
        .map(|tool| {
            // The registry's built-in definitions each have a string name.
            tool.get("name")
                .and_then(Value::as_str)
                .expect("tool definition has a name")
                .to_owned()
        })
        .collect::<Vec<_>>();
    let report = sco_agents::doctor(&env, &sco_agents::installed_binary_path(&env), &names);
    for line in report.lines {
        let state = if line.ok { "ok" } else { "not ok" };
        println!("{}: {state}: {}", line.subject, line.detail);
    }
    Ok(status(report.ok))
}

fn status(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    static BUNDLE: Embedded = Embedded {
        catalogue: b"catalogue bytes",
        workflows: b"workflow bytes",
        sdk_version: "test",
        source_sha: "0000000000000000000000000000000000000000",
        root_files: &[("sample/item", b"a\r\nb")],
    };

    #[test]
    fn relative_home_is_resolved_for_registration_and_the_flag_wins() -> Result<(), String> {
        let chosen = resolve_home(Some("chosen".into()), Some("from-env".into()))?;
        let system = resolve_home(None, Some("from-env".into()))?;
        assert!(chosen.home.is_absolute() && chosen.home.ends_with("chosen"));
        assert!(system.home.is_absolute() && system.home.ends_with("from-env"));
        assert!(resolve_home(None, None).is_err());
        assert!(resolve_home(None, Some(OsString::new())).is_err());
        Ok(())
    }

    #[test]
    fn home_display_abbreviates_only_complete_components() {
        let home = Path::new("sample");
        assert_eq!(home_display(home, home).display().to_string(), "~");
        let child = home.join(".codex").join("config.toml");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            home_display(&child, home).display().to_string(),
            format!("~{sep}.codex{sep}config.toml")
        );
        let sibling = Path::new("sample-other").join("item");
        assert_eq!(&*home_display(&sibling, home), sibling);
    }

    #[test]
    fn setup_reports_all_agents_after_a_refusal_but_only_shows_the_backup_name() -> io::Result<()> {
        let home = Path::new("sample");
        let reports = [
            AgentReport {
                agent: AgentKind::Codex,
                config_path: home.join(".codex").join("config.toml"),
                outcome: Outcome::Refused,
                backup: None,
                detail: "configuration is not UTF-8".into(),
            },
            AgentReport {
                agent: AgentKind::ClaudeCode,
                config_path: home.join("two"),
                outcome: Outcome::Updated,
                backup: Some(home.join("two.bak-sco-20000101T000000Z")),
                detail: "updated".into(),
            },
            AgentReport {
                agent: AgentKind::Omp,
                config_path: home.join("three"),
                outcome: Outcome::ConfigMissing,
                backup: None,
                detail: "not installed".into(),
            },
        ];
        let mut output = Vec::new();
        assert_eq!(
            write_setup_reports(&mut output, home, &reports)?,
            ExitCode::FAILURE
        );
        let sep = std::path::MAIN_SEPARATOR;
        let expected = format!(
            "Codex: refused ~{sep}.codex{sep}config.toml; configuration is not UTF-8\nClaude Code: updated ~{sep}two; backup: two.bak-sco-20000101T000000Z\nOMP: configuration missing ~{sep}three; not installed\n",
        );
        assert_eq!(output, expected.as_bytes());
        assert_eq!(
            write_setup_reports(io::sink(), home, &reports[1..])?,
            ExitCode::SUCCESS
        );
        Ok(())
    }

    #[test]
    fn disk_catalogue_does_not_inherit_embedded_files_or_indexes() -> Result<(), StartupError> {
        let args = McpArgs {
            catalogue: Some("selected.json".into()),
            workflows: Some("selected-workflows.json".into()),
            guides: Some("selected-guides.json".into()),
            ..default_profile()
        };
        let options = discovery_options(args, Some(&BUNDLE), None)?;
        assert!(
            matches!(options.catalogue, CatalogueSource::Path(path) if path == Path::new("selected.json"))
        );
        assert!(options.root.is_none());
        assert_eq!(
            options.workflows.as_deref(),
            Some("selected-workflows.json")
        );
        assert_eq!(options.guides.as_deref(), Some("selected-guides.json"));
        Ok(())
    }

    #[test]
    fn embedded_catalogue_keeps_its_workflows_when_repo_root_is_overridden(
    ) -> Result<(), Box<dyn Error>> {
        for repo_root in [None, Some("selected-dir".to_owned())] {
            let disk = repo_root.is_some();
            let args = McpArgs {
                repo_root,
                minimal_tools: disk,
                ..default_profile()
            };
            let options = discovery_options(args, Some(&BUNDLE), None)?;
            let CatalogueSource::Bytes {
                catalogue,
                workflows,
                guides,
            } = options.catalogue
            else {
                panic!("expected embedded catalogue");
            };
            assert_eq!(catalogue.as_ref(), BUNDLE.catalogue);
            assert_eq!(workflows.as_deref(), Some(BUNDLE.workflows));
            assert!(guides.is_none());
            assert_eq!(options.minimal_tools, disk);
            let root = options.root.ok_or("missing root")?;
            if disk {
                assert!(root
                    .path()
                    .is_some_and(|path| path.ends_with("selected-dir")));
            } else {
                assert!(root.path().is_none());
                assert_eq!(root.read_bytes(&["sample", "item"], 4)?.as_ref(), b"a\r\nb");
            }
        }
        Ok(())
    }
}
