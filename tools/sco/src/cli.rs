// SPDX-License-Identifier: GPL-3.0-only
//! Command-line parsing and diagnostics, without process or filesystem access.

use std::fmt::{Display, Write as _};
use std::path::PathBuf;

use sco_discovery::core::py_repr;

use self::Action::{Integer, Store, Switch};

#[derive(Debug, PartialEq, Eq)]
pub struct McpArgs {
    pub catalogue: Option<String>,
    pub repo_root: Option<String>,
    pub minimal_tools: bool,
    pub workflows: Option<String>,
    pub guides: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Mcp(McpArgs),
    Setup {
        home: Option<PathBuf>,
        dry_run: bool,
        no_install: bool,
    },
    Doctor {
        home: Option<PathBuf>,
    },
    Version,
    Help(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct CliExit {
    pub code: u8,
    pub stderr: String,
}

pub fn parse(
    args: &[String],
    env_catalogue: Option<&str>,
    has_embedded: bool,
) -> Result<Command, CliExit> {
    let Some((command, args)) = args.split_first() else {
        return Ok(TOP.help());
    };
    match command.as_str() {
        "mcp" => MCP.parse(args, |parsed| parsed.mcp(env_catalogue, has_embedded)),
        "setup" => SETUP.parse(args, |parsed| {
            Ok(Command::Setup {
                home: parsed.home.map(PathBuf::from),
                dry_run: parsed.dry_run,
                no_install: parsed.no_install,
            })
        }),
        "doctor" => DOCTOR.parse(args, |parsed| {
            Ok(Command::Doctor {
                home: parsed.home.map(PathBuf::from),
            })
        }),
        "-h" | "--help" | "help" => Ok(TOP.help()),
        "-V" | "--version" => Ok(Command::Version),
        _ => Err(TOP.error(format_args!("unknown command {}", argv_repr(command)))),
    }
}

#[derive(Default)]
struct Parsed<'a> {
    catalogue: Option<&'a str>,
    repo_root: Option<&'a str>,
    minimal_tools: bool,
    workflow_tools: bool,
    workflows: Option<&'a str>,
    extended_tools: bool,
    guides: Option<&'a str>,
    enable_dev_tools: bool,
    has_project_root: bool,
    plugin_check: &'a str,
    cmake: &'a str,
    ctest: &'a str,
    cmake_generator: &'a str,
    cmake_platform: &'a str,
    sco_sdk: &'a str,
    dev_timeout_changed: bool,
    dev_output_limit_changed: bool,
    home: Option<&'a str>,
    dry_run: bool,
    no_install: bool,
}

impl Parsed<'_> {
    fn mcp(self, env_catalogue: Option<&str>, has_embedded: bool) -> Result<Command, CliExit> {
        let catalogue = self.catalogue.or(env_catalogue);
        if catalogue == Some("") || (catalogue.is_none() && !has_embedded) {
            return Err(MCP.error("--catalogue or SCO_CORE_CATALOGUE is required"));
        }
        if self.minimal_tools
            && (self.extended_tools
                || self.workflow_tools
                || self.workflows.is_some_and(|path| !path.is_empty()))
        {
            return Err(
                MCP.error("--minimal-tools cannot be combined with extended/workflow options")
            );
        }
        if self.has_project_root {
            return Err(CliExit {
                code: 2,
                stderr: PROJECT_ROOT_ERROR.to_owned(),
            });
        }
        if !self.enable_dev_tools
            && ([
                self.plugin_check,
                self.cmake,
                self.ctest,
                self.cmake_generator,
                self.cmake_platform,
                self.sco_sdk,
            ]
            .iter()
            .any(|s| !s.is_empty())
                || self.dev_timeout_changed
                || self.dev_output_limit_changed)
        {
            return Err(MCP.error("development tool options need at least one --project-root"));
        }
        if self.enable_dev_tools {
            return Err(MCP.error("--enable-dev-tools needs at least one --project-root"));
        }
        Ok(Command::Mcp(McpArgs {
            catalogue: catalogue.map(str::to_owned),
            repo_root: self.repo_root.map(str::to_owned),
            minimal_tools: self.minimal_tools,
            workflows: self.workflows.map(str::to_owned),
            guides: self.guides.map(str::to_owned),
        }))
    }
}

#[derive(Clone, Copy)]
enum Action {
    Help,
    Switch(fn(&mut Parsed<'_>)),
    Store(for<'a> fn(&mut Parsed<'a>, &'a str)),
    Integer {
        default: u32,
        set_changed: fn(&mut Parsed<'_>, bool),
    },
}

enum Token<'a> {
    Value,
    End,
    Unknown,
    Ambiguous(&'a str),
    Matched {
        name: &'static str,
        action: Action,
        explicit: Option<&'a str>,
    },
}

struct Parser {
    prog: &'static str,
    usage: &'static str,
    help_body: &'static str,
    options: &'static [(&'static str, Action)],
}

impl Parser {
    fn choices(&self) -> impl Iterator<Item = (&'static str, Action)> + '_ {
        [("-h", Action::Help), ("--help", Action::Help)]
            .into_iter()
            .chain(self.options.iter().copied())
    }

    fn token<'a>(&self, arg: &'a str) -> Token<'a> {
        let Some(tail) = arg.strip_prefix('-') else {
            return Token::Value;
        };
        match tail {
            "" => return Token::Value,
            "-" => return Token::End,
            _ => {}
        }
        if let Some(tail) = tail.strip_prefix('h') {
            // The only short switch is help. Argparse checks the whole cluster
            // before firing it; an unknown short suffix becomes an ignored extra.
            let tail = tail.trim_start_matches('h');
            return Token::Matched {
                name: "-h",
                action: Action::Help,
                explicit: tail
                    .strip_prefix('=')
                    .or_else(|| tail.starts_with('-').then_some(tail)),
            };
        }
        if tail.starts_with(['-', '=']) {
            let (prefix, explicit) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg, None),
            };
            let mut candidate = None;
            let mut ambiguous = false;
            for (name, action) in self.choices() {
                if name.starts_with(prefix) {
                    let matched = Token::Matched {
                        name,
                        action,
                        explicit,
                    };
                    if name == prefix {
                        return matched;
                    }
                    ambiguous |= candidate.replace(matched).is_some();
                }
            }
            if ambiguous {
                return Token::Ambiguous(prefix);
            }
            if let Some(matched) = candidate {
                return matched;
            }
        }

        // CPython 3.14 checks the prefix `-\.?\d`, not the whole token.
        let after_dot = tail.strip_prefix('.').unwrap_or(tail);
        if arg.contains(' ') || after_dot.chars().next().and_then(decimal_digit).is_some() {
            Token::Value
        } else {
            Token::Unknown
        }
    }

    fn parse<'a>(
        &self,
        args: &'a [String],
        finish: impl FnOnce(Parsed<'a>) -> Result<Command, CliExit>,
    ) -> Result<Command, CliExit> {
        let mut parsed = Parsed::default();
        let mut extras = Vec::new();
        let mut args = args.iter().map(String::as_str).peekable();
        while let Some(arg) = args.next() {
            let (name, action, explicit) = match self.token(arg) {
                Token::Value | Token::Unknown => {
                    extras.push(arg);
                    continue;
                }
                Token::End => {
                    // There are no positional actions to consume the marker.
                    extras.push(arg);
                    extras.extend(args);
                    break;
                }
                Token::Ambiguous(prefix) => {
                    let names = self
                        .choices()
                        .map(|(name, _)| name)
                        .filter(|name| name.starts_with(prefix));
                    return Err(self.error_with_list(
                        format_args!("ambiguous option: {arg} could match "),
                        names,
                        ", ",
                    ));
                }
                Token::Matched {
                    name,
                    action,
                    explicit,
                } => (name, action, explicit),
            };
            let value = if explicit.is_none() && matches!(action, Store(_) | Integer { .. }) {
                args.next_if(|arg| matches!(self.token(arg), Token::Value))
            } else {
                explicit
            };
            match (action, value) {
                (Action::Help, None) => return Ok(self.help()),
                (Action::Help, Some(value)) => {
                    return Err(self.ignored_argument("-h/--help", value));
                }
                (Switch(set), None) => set(&mut parsed),
                (Switch(_), Some(value)) => return Err(self.ignored_argument(name, value)),
                (Store(set), Some(value)) => set(&mut parsed, value),
                (
                    Integer {
                        default,
                        set_changed,
                    },
                    Some(value),
                ) => {
                    let changed = int_is_non_default(value, default).ok_or_else(|| {
                        self.argument_error(
                            name,
                            format_args!("invalid int value: {}", argv_repr(value)),
                        )
                    })?;
                    set_changed(&mut parsed, changed);
                }
                (Store(_) | Integer { .. }, None) => {
                    return Err(self.argument_error(name, "expected one argument"));
                }
            }
        }
        // Like parse_args(), only report extras after the actions have run.
        if !extras.is_empty() {
            return Err(self.error_with_list("unrecognized arguments: ", extras, " "));
        }
        finish(parsed)
    }

    fn help(&self) -> Command {
        Command::Help(format!("{}{}", self.usage, self.help_body))
    }

    fn error(&self, message: impl Display) -> CliExit {
        self.error_with_list(message, [], "")
    }

    fn error_with_list<'a>(
        &self,
        message: impl Display,
        items: impl IntoIterator<Item = &'a str>,
        separator: &str,
    ) -> CliExit {
        let mut stderr = format!("{}{}: error: {message}", self.usage, self.prog);
        let mut items = items.into_iter();
        if let Some(first) = items.next() {
            stderr.push_str(first);
        }
        for item in items {
            stderr.push_str(separator);
            stderr.push_str(item);
        }
        stderr.push('\n');
        CliExit { code: 2, stderr }
    }

    fn argument_error(&self, option: &str, message: impl Display) -> CliExit {
        self.error(format_args!("argument {option}: {message}"))
    }

    fn ignored_argument(&self, option: &str, value: &str) -> CliExit {
        self.argument_error(
            option,
            format_args!("ignored explicit argument {}", argv_repr(value)),
        )
    }
}

fn argv_repr(text: &str) -> String {
    let repr = py_repr(text);
    // Unlike JSON strings, argv is not encoded with surrogate stand-ins.
    // The shared helper escapes these actual scalars as surrogate units.
    let count = text.chars().filter(|&c| c >= '\u{10f800}').count();
    if count == 0 {
        return repr;
    }
    let mut out = String::with_capacity(repr.len() + count * 4);
    let mut rest = repr.as_str();
    while let Some((literal, escape)) = rest.split_once('\\') {
        out.push_str(literal);
        if let Some(unit) = escape
            .strip_prefix('u')
            .and_then(|digits| digits.get(..4))
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
            .filter(|unit| (0xd800..=0xdfff).contains(unit))
        {
            let scalar = 0x10f800 + unit - 0xd800;
            // Formatting into String cannot fail.
            write!(out, "\\U{scalar:08x}").expect("writing to String");
            rest = &escape[5..];
        } else {
            // Each backslash from py_repr introduces an ASCII escape. Skip the
            // introducer to avoid rewriting literal text such as `\\ud800`.
            out.push('\\');
            out.push_str(&escape[..1]);
            rest = &escape[1..];
        }
    }
    out.push_str(rest);
    out
}

fn decimal_digit(c: char) -> Option<u32> {
    if c.is_ascii() {
        return c.to_digit(10);
    }
    // Each non-ASCII decimal block in CPython 3.14's Unicode 16.0 data
    // starts with a zero and contains ten consecutive characters.
    const ZEROES: &[u32] = &[
        0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66, 0xde6,
        0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10, 0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450,
        0x114d0, 0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0, 0x11950, 0x11bf0, 0x11c50,
        0x11d50, 0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50, 0x16d70, 0x1ccf0, 0x1d7ce,
        0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
    ];
    let code = u32::from(c);
    let block = ZEROES
        .partition_point(|&zero| zero <= code)
        .checked_sub(1)?;
    let digit = code - ZEROES[block];
    (digit < 10).then_some(digit)
}

fn int_is_non_default(value: &str, default: u32) -> Option<bool> {
    // int() accepts Unicode whitespace but not the ASCII information separators
    // that str.isspace() additionally accepts.
    let value = value.trim();
    let (negative, value) = if let Some(value) = value.strip_prefix('-') {
        (true, value)
    } else {
        (false, value.strip_prefix('+').unwrap_or(value))
    };
    let mut digits = 0;
    let mut needs_digit = true;
    let mut magnitude = Some(0u32);
    for ch in value.chars() {
        if ch == '_' && !needs_digit {
            needs_digit = true;
            continue;
        }
        let digit = decimal_digit(ch)?;
        digits += 1;
        if digits > 4300 {
            // CPython's default int limit counts digits, not underscores or signs.
            return None;
        }
        // Large valid integers need not fit a machine word; only equality with
        // the small positive default is observable.
        magnitude = magnitude.and_then(|n| n.checked_mul(10)?.checked_add(digit));
        needs_digit = false;
    }
    (!needs_digit).then_some(magnitude != Some(default) || (negative && default != 0))
}

const TOP: Parser = Parser {
    prog: "sco",
    usage: "usage: sco {mcp,setup,doctor} [options]\n",
    help_body: r"
commands:
  mcp      Serve SDK discovery tools over stdio.
  setup    Register sco with coding agents.
  doctor   Check coding-agent configuration.

Use sco <command> --help for command options, or sco --version for the version.
",
    options: &[],
};

const SETUP: Parser = Parser {
    prog: "sco setup",
    usage: "usage: sco setup [-h] [--home DIR] [--dry-run] [--no-install]\n",
    help_body: r"
options:
  -h, --help    show this help message and exit
  --home DIR    home directory for agent configuration
  --dry-run     show changes without writing them
  --no-install  use the current executable without installing it
",
    options: &[
        ("--home", Store(|p, v| p.home = Some(v))),
        ("--dry-run", Switch(|p| p.dry_run = true)),
        ("--no-install", Switch(|p| p.no_install = true)),
    ],
};

const DOCTOR: Parser = Parser {
    prog: "sco doctor",
    usage: "usage: sco doctor [-h] [--home DIR]\n",
    help_body: r"
options:
  -h, --help  show this help message and exit
  --home DIR  home directory for agent configuration
",
    options: &[("--home", Store(|p, v| p.home = Some(v)))],
};

const PROJECT_ROOT_ERROR: &str = "sco: the project tools (run_plugin_check, build_plugin_project, \
    test_plugin_project) are served only by the Python server: python \
    tools/sco-core-mcp/server.py --project-root <dir>\n";

// CPython 3.14's format_usage() and format_help() with prog="sco mcp".
const MCP: Parser = Parser {
    prog: "sco mcp",
    usage: r"usage: sco mcp [-h] [--catalogue CATALOGUE] [--repo-root REPO_ROOT]
               [--minimal-tools] [--workflow-tools] [--workflows WORKFLOWS]
               [--extended-tools] [--guides GUIDES] [--enable-dev-tools]
               [--project-root PROJECT_ROOT] [--plugin-check PLUGIN_CHECK]
               [--cmake CMAKE] [--ctest CTEST]
               [--cmake-generator CMAKE_GENERATOR]
               [--cmake-platform CMAKE_PLATFORM] [--sco-sdk SCO_SDK]
               [--dev-timeout DEV_TIMEOUT]
               [--dev-output-limit DEV_OUTPUT_LIMIT]
",
    help_body: r"
Tools-only dual-era MCP stdio server for SDK catalogue schemas 1-2; configured
project roots enable local development tools. By default: no SDK invocation,
subprocesses, network access, or filesystem writes. Stdout is reserved for
newline-delimited UTF-8 JSON-RPC; diagnostics go to stderr. Besides the
catalogue and record-listed examples, only sdk/status_registry.json (else
docs/game/status.md), docs/legal/release-decisions/ and, with --extended-
tools, sdk/native_index.json and sdk/tools/sco-new-plugin.py are read, and
only beneath --repo-root. With --extended-tools the guide tools also read sdk-
guides.json beside the catalogue (or --guides); without one, they build the
guide sections in memory from --repo-root's tools/sdk_guides.py and the public
docs it allowlists. Those two generators are the only repository code this
process runs, on the first call that needs them, in-process. Extended and
workflow discovery are on by default; --minimal-tools retains only the
original six catalogue tools. With --workflow-tools, sdk-workflows.json beside
the catalogue (or --workflows) is loaded once as bounded data, with matching
catalogue SDK/source coordinates. Tool arguments can retrieve only its
embedded indexed text; no code is run. With at least one operator-configured
--project-root (or the compatibility flag --enable-dev-tools plus those
roots), three more tools run operator-configured programs (sco-plugin-check,
cmake, ctest) with fixed arguments on a folder inside a project root, with a
timeout, an output cap and a process-tree kill. Callers never supply commands,
flags or environment, and batch files (.bat, .cmd) are never run.

options:
  -h, --help            show this help message and exit
  --catalogue CATALOGUE
  --repo-root REPO_ROOT
  --minimal-tools       offer only the original six catalogue tools
  --workflow-tools      compatibility alias; workflow discovery is on by
                        default
  --workflows WORKFLOWS
                        sdk-workflows.json (default: beside catalogue)
  --extended-tools      compatibility alias; extended discovery is on by
                        default
  --guides GUIDES       sdk-guides.json for the guide tools (default: sdk-
                        guides.json beside the catalogue, else built in memory
                        from --repo-root)

development tools:
  run_plugin_check, build_plugin_project and test_plugin_project run
  programs on this machine; they are offered when at least one --project-
  root is configured

  --enable-dev-tools    compatibility flag; project roots enable these tools
  --project-root PROJECT_ROOT
                        a folder whose plugin folders and projects the tools
                        may use (repeatable)
  --plugin-check PLUGIN_CHECK
                        sco-plugin-check program (default: the SDK folder's
                        bin/ or out/bin/)
  --cmake CMAKE         cmake program (default: cmake on PATH)
  --ctest CTEST         ctest program (default: ctest beside cmake, else on
                        PATH)
  --cmake-generator CMAKE_GENERATOR
                        passed as -G when configuring (default: cmake's own)
  --cmake-platform CMAKE_PLATFORM
                        passed as -A when configuring, e.g. x64 (default:
                        none)
  --sco-sdk SCO_SDK     SDK folder passed as -DSCO_SDK (default: --repo-root,
                        else its sdk/)
  --dev-timeout DEV_TIMEOUT
                        seconds per call before the process tree is killed
                        (default 600)
  --dev-output-limit DEV_OUTPUT_LIMIT
                        bytes of output tail returned per step (default 32768)
",
    options: &[
        ("--catalogue", Store(|p, v| p.catalogue = Some(v))),
        ("--repo-root", Store(|p, v| p.repo_root = Some(v))),
        ("--minimal-tools", Switch(|p| p.minimal_tools = true)),
        ("--workflow-tools", Switch(|p| p.workflow_tools = true)),
        ("--workflows", Store(|p, v| p.workflows = Some(v))),
        ("--extended-tools", Switch(|p| p.extended_tools = true)),
        ("--guides", Store(|p, v| p.guides = Some(v))),
        ("--enable-dev-tools", Switch(|p| p.enable_dev_tools = true)),
        // Only the nonemptiness of the append list is observable in sco.
        ("--project-root", Store(|p, _| p.has_project_root = true)),
        ("--plugin-check", Store(|p, v| p.plugin_check = v)),
        ("--cmake", Store(|p, v| p.cmake = v)),
        ("--ctest", Store(|p, v| p.ctest = v)),
        ("--cmake-generator", Store(|p, v| p.cmake_generator = v)),
        ("--cmake-platform", Store(|p, v| p.cmake_platform = v)),
        ("--sco-sdk", Store(|p, v| p.sco_sdk = v)),
        (
            "--dev-timeout",
            Integer {
                default: 600,
                set_changed: |p, v| p.dev_timeout_changed = v,
            },
        ),
        (
            "--dev-output-limit",
            Integer {
                default: 32768,
                set_changed: |p, v| p.dev_output_limit_changed = v,
            },
        ),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    // Captured independently from the Python parser with prog="sco mcp".
    const REFERENCE_USAGE: &str = r"usage: sco mcp [-h] [--catalogue CATALOGUE] [--repo-root REPO_ROOT]
               [--minimal-tools] [--workflow-tools] [--workflows WORKFLOWS]
               [--extended-tools] [--guides GUIDES] [--enable-dev-tools]
               [--project-root PROJECT_ROOT] [--plugin-check PLUGIN_CHECK]
               [--cmake CMAKE] [--ctest CTEST]
               [--cmake-generator CMAKE_GENERATOR]
               [--cmake-platform CMAKE_PLATFORM] [--sco-sdk SCO_SDK]
               [--dev-timeout DEV_TIMEOUT]
               [--dev-output-limit DEV_OUTPUT_LIMIT]
";

    fn run(words: &[&str], env: Option<&str>, embedded: bool) -> Result<Command, CliExit> {
        let args: Vec<_> = words.iter().map(|&word| word.to_owned()).collect();
        parse(&args, env, embedded)
    }

    fn mcp(words: &[&str], env: Option<&str>, embedded: bool) -> Result<Command, CliExit> {
        let args = std::iter::once("mcp")
            .chain(words.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        parse(&args, env, embedded)
    }

    fn mcp_args(catalogue: Option<&str>) -> McpArgs {
        McpArgs {
            catalogue: catalogue.map(str::to_owned),
            repo_root: None,
            minimal_tools: false,
            workflows: None,
            guides: None,
        }
    }

    fn mcp_error(words: &[&str], env: Option<&str>, embedded: bool, message: &str) {
        assert_eq!(
            mcp(words, env, embedded),
            Err(CliExit {
                code: 2,
                stderr: format!("{REFERENCE_USAGE}sco mcp: error: {message}\n"),
            }),
            "{words:?}"
        );
    }

    #[test]
    fn catalogue_default_and_embedding() {
        let required = "--catalogue or SCO_CORE_CATALOGUE is required";
        mcp_error(&[], None, false, required);
        assert_eq!(mcp(&[], None, true), Ok(Command::Mcp(mcp_args(None))));
        for embedded in [false, true] {
            assert_eq!(
                mcp(&[], Some("env.json"), embedded),
                Ok(Command::Mcp(mcp_args(Some("env.json"))))
            );
            assert_eq!(
                mcp(&["--catalogue", " "], Some("env.json"), embedded),
                Ok(Command::Mcp(mcp_args(Some(" "))))
            );
            mcp_error(&[], Some(""), embedded, required);
            mcp_error(&["--catalogue="], Some("env.json"), embedded, required);
        }
    }

    #[test]
    fn mcp_refusal_order() {
        let conflict = "--minimal-tools cannot be combined with extended/workflow options";
        let requires_root = "development tool options need at least one --project-root";
        let enable_requires_root = "--enable-dev-tools needs at least one --project-root";
        let env = Some("kit.json");
        let overlapping = ["--minimal-tools", "--extended-tools", "--ctest=x"];
        mcp_error(
            &overlapping,
            None,
            false,
            "--catalogue or SCO_CORE_CATALOGUE is required",
        );
        mcp_error(&overlapping, env, false, conflict);
        mcp_error(&overlapping, None, true, conflict);
        for option in [
            "--workflow-tools",
            "--workflows=other.json",
            "--extended-tools",
        ] {
            mcp_error(&["--minimal-tools", option], env, false, conflict);
        }
        mcp_error(&["--ctest=x"], env, false, requires_root);
        mcp_error(&["--enable-dev-tools"], env, false, enable_requires_root);
        mcp_error(
            &["--enable-dev-tools", "--ctest=x"],
            env,
            false,
            enable_requires_root,
        );
        mcp_error(
            &["--unknown"],
            None,
            false,
            "unrecognized arguments: --unknown",
        );
        assert_eq!(
            mcp(
                &["--minimal-tools", "--min", "--workflows=", "--guides="],
                env,
                false
            ),
            Ok(Command::Mcp(McpArgs {
                minimal_tools: true,
                workflows: Some(String::new()),
                guides: Some(String::new()),
                ..mcp_args(env)
            }))
        );
    }

    #[test]
    fn mcp_prefixes_equals_and_repeated_values() {
        let args = [
            "--catalogue",
            "first.json",
            "--cat=a=b.json",
            "--rep",
            "--path with space",
            "--workflow-t",
            "--extended-t",
            "--workflows",
            "old.json",
            "--workflows=new.json",
            "--gui=guide.json",
            "--cmake=",
        ];
        assert_eq!(
            mcp(&args, Some("env.json"), true),
            Ok(Command::Mcp(McpArgs {
                repo_root: Some("--path with space".to_owned()),
                workflows: Some("new.json".to_owned()),
                guides: Some("guide.json".to_owned()),
                ..mcp_args(Some("a=b.json"))
            }))
        );
        for root in ["", "-", "-٣suffix", "-.٣suffix"] {
            assert_eq!(
                mcp(&["--repo-root=old", "--rep", root], Some("kit.json"), false),
                Ok(Command::Mcp(McpArgs {
                    repo_root: Some(root.to_owned()),
                    ..mcp_args(Some("kit.json"))
                }))
            );
        }
    }

    #[test]
    fn mcp_development_defaults_and_integer_grammar() {
        let env = Some("kit.json");
        let default = Ok(Command::Mcp(mcp_args(env)));
        let requires_root = "development tool options need at least one --project-root";
        for option in [
            "--plugin-check",
            "--cmake",
            "--ctest",
            "--cmake-generator",
            "--cmake-platform",
            "--sco-sdk",
        ] {
            mcp_error(&[option, "x"], env, false, requires_root);
            assert_eq!(mcp(&[option, "x", option, ""], env, false), default);
        }
        assert_eq!(
            mcp(
                &[
                    "--dev-timeout=601",
                    "--dev-t=060_0",
                    "--dev-output-limit=+３２_７６８",
                ],
                env,
                false,
            ),
            default
        );
        assert_eq!(
            mcp(&["--dev-timeout=\u{85}600\u{202f}"], env, false),
            default
        );
        for words in [
            &["--dev-timeout=601"][..],
            &["--dev-output-limit=32767"],
            &["--dev-timeout", "-6_00"],
            &["--dev-timeout=99999999999999999999999999999"],
        ] {
            mcp_error(words, env, false, requires_root);
        }
        let value = format!("{}600", "0_".repeat(4297));
        assert_eq!(mcp(&["--dev-timeout", &value], env, false), default);
        let value = format!("0{value}");
        mcp_error(
            &["--dev-timeout", &value],
            env,
            false,
            &format!("argument --dev-timeout: invalid int value: '{value}'"),
        );
    }

    #[test]
    fn mcp_syntax_errors_match_argparse() {
        let cases: &[(&[&str], &str)] = &[
            (
                &["--c=x"],
                "ambiguous option: --c=x could match --catalogue, --cmake, --ctest, \
                 --cmake-generator, --cmake-platform",
            ),
            (
                &["--dev"],
                "ambiguous option: --dev could match --dev-timeout, --dev-output-limit",
            ),
            (
                &["--work"],
                "ambiguous option: --work could match --workflow-tools, --workflows",
            ),
            (&["--rep"], "argument --repo-root: expected one argument"),
            (
                &["--repo-root", "--c"],
                "argument --repo-root: expected one argument",
            ),
            (
                &["--repo-root", "--"],
                "argument --repo-root: expected one argument",
            ),
            (
                &["--repo-root", "--help"],
                "argument --repo-root: expected one argument",
            ),
            (
                &["--repo-root", "--tab\there"],
                "argument --repo-root: expected one argument",
            ),
            (
                &["--min=yes"],
                "argument --minimal-tools: ignored explicit argument 'yes'",
            ),
            (
                &["--h="],
                "argument -h/--help: ignored explicit argument ''",
            ),
            (
                &["-h--help"],
                "argument -h/--help: ignored explicit argument '--help'",
            ),
            (
                &["-hh=abc"],
                "argument -h/--help: ignored explicit argument 'abc'",
            ),
            (
                &["--dev-t=1__2"],
                "argument --dev-timeout: invalid int value: '1__2'",
            ),
            (
                &["--dev-timeout", "-.３"],
                "argument --dev-timeout: invalid int value: '-.３'",
            ),
            (
                &["--dev-timeout=\x1c600"],
                "argument --dev-timeout: invalid int value: '\\x1c600'",
            ),
            (
                &["--dev-timeout=oops", "--dev-timeout=600"],
                "argument --dev-timeout: invalid int value: 'oops'",
            ),
            (
                &["--dev-output-limit=can't", "--enable-dev-tools"],
                "argument --dev-output-limit: invalid int value: \"can't\"",
            ),
            (
                &["--dev-timeout=\\ud800\u{10f800}"],
                r"argument --dev-timeout: invalid int value: '\\ud800\U0010f800'",
            ),
            (
                &["--", "--help", "loose"],
                "unrecognized arguments: -- --help loose",
            ),
            (&["--"], "unrecognized arguments: --"),
            (
                &["word", "--unknown=λ", "", "--"],
                "unrecognized arguments: word --unknown=λ  --",
            ),
            (&["-V"], "unrecognized arguments: -V"),
        ];
        for &(args, message) in cases {
            mcp_error(args, Some("kit.json"), false, message);
        }
    }

    #[test]
    fn mcp_project_root_refusal_follows_parse_and_post_checks() {
        let env = Some("kit.json");
        let options = ["--project-root=", "--project-r", "one", "--cmake=x"];
        let refused = Err(CliExit {
            code: 2,
            stderr: "sco: the project tools (run_plugin_check, build_plugin_project, \
                     test_plugin_project) are served only by the Python server: python \
                     tools/sco-core-mcp/server.py --project-root <dir>\n"
                .to_owned(),
        });
        assert_eq!(mcp(&["--project-root="], env, false), refused);
        assert_eq!(mcp(&options, env, false), refused);
        mcp_error(
            &options,
            None,
            false,
            "--catalogue or SCO_CORE_CATALOGUE is required",
        );
        mcp_error(
            &[
                "--project-root=one",
                "--minimal-tools",
                "--workflows=index.json",
            ],
            env,
            false,
            "--minimal-tools cannot be combined with extended/workflow options",
        );
        mcp_error(
            &["--project-root", "one", "--dev-timeout=invalid"],
            env,
            false,
            "argument --dev-timeout: invalid int value: 'invalid'",
        );
    }

    #[test]
    fn mcp_help_short_circuits_later_syntax_and_post_checks() {
        let variants: &[&[&str]] = &[
            &["-h"],
            &["--help"],
            &["--h"],
            &["-hx"],
            &["--unknown", "--help"],
            &["--help", "--c"],
        ];
        for args in variants {
            let Ok(Command::Help(help)) = mcp(args, None, false) else {
                panic!("expected MCP help for {args:?}");
            };
            assert!(help.starts_with(REFERENCE_USAGE));
            // FNV-1a of the entire captured format_help(), including every
            // space and the final newline, without a second 4 KiB literal.
            let fingerprint = help.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            });
            assert_eq!(fingerprint, 0xb4f6_7ce9_285b_4616, "{help}");
        }
        mcp_error(
            &["--c", "--help"],
            None,
            false,
            "ambiguous option: --c could match --catalogue, --cmake, --ctest, \
             --cmake-generator, --cmake-platform",
        );
    }

    #[test]
    fn setup_and_doctor_flags_and_diagnostics() {
        assert_eq!(
            run(
                &[
                    "setup",
                    "--home",
                    "old",
                    "--ho=new",
                    "--dry",
                    "--no-install"
                ],
                None,
                false
            ),
            Ok(Command::Setup {
                home: Some(PathBuf::from("new")),
                dry_run: true,
                no_install: true,
            })
        );
        assert_eq!(
            run(&["setup"], None, false),
            Ok(Command::Setup {
                home: None,
                dry_run: false,
                no_install: false,
            })
        );
        assert_eq!(
            run(&["doctor", "--home=a=b"], None, false),
            Ok(Command::Doctor {
                home: Some(PathBuf::from("a=b")),
            })
        );
        assert_eq!(
            run(&["doctor"], None, false),
            Ok(Command::Doctor { home: None })
        );
        let setup_usage = "usage: sco setup [-h] [--home DIR] [--dry-run] [--no-install]\n";
        let doctor_usage = "usage: sco doctor [-h] [--home DIR]\n";
        let errors: &[(&[&str], &str, &str)] = &[
            (
                &["setup", "--ho"],
                setup_usage,
                "sco setup: error: argument --home: expected one argument\n",
            ),
            (
                &["setup", "--dry-run="],
                setup_usage,
                "sco setup: error: argument --dry-run: ignored explicit argument ''\n",
            ),
            (
                &["setup", "--no-install", "--", "other"],
                setup_usage,
                "sco setup: error: unrecognized arguments: -- other\n",
            ),
            (
                &["doctor", "--dry-run", "false"],
                doctor_usage,
                "sco doctor: error: unrecognized arguments: --dry-run false\n",
            ),
            (
                &["doctor", "-=x"],
                doctor_usage,
                "sco doctor: error: ambiguous option: -=x could match -h, --help, --home\n",
            ),
        ];
        for &(args, usage, error) in errors {
            assert_eq!(
                run(args, None, false),
                Err(CliExit {
                    code: 2,
                    stderr: format!("{usage}{error}"),
                })
            );
        }
        for (subcommand, usage) in [("setup", setup_usage), ("doctor", doctor_usage)] {
            for option in ["-h", "--help"] {
                let Ok(Command::Help(help)) = run(&[subcommand, option], None, false) else {
                    panic!("expected {subcommand} help");
                };
                assert!(help.starts_with(usage));
                assert!(help.contains("home directory for agent configuration\n"));
            }
        }
    }

    #[test]
    fn top_level_help_version_and_unknown_command() {
        for args in [&[][..], &["help"], &["-h"], &["--help"]] {
            let Ok(Command::Help(help)) = run(args, None, false) else {
                panic!("expected top-level help for {args:?}");
            };
            assert!(help.contains("\n  mcp "));
            assert!(help.contains("\n  setup "));
            assert!(help.contains("\n  doctor "));
        }
        for flag in ["-V", "--version"] {
            assert_eq!(run(&[flag], None, false), Ok(Command::Version));
        }
        assert_eq!(
            run(&["other"], None, false),
            Err(CliExit {
                code: 2,
                stderr:
                    "usage: sco {mcp,setup,doctor} [options]\nsco: error: unknown command 'other'\n"
                        .to_owned(),
            })
        );
    }
}
