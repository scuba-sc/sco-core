// SPDX-License-Identifier: GPL-3.0-only
//! Spool both streams directly to files: the child cannot block on an unread pipe, and the
//! parser can consume all of stdout independently of the bounded human-readable step receipt.

use super::{Code, Diagnostic, Result, Run};
use serde::Serialize;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Serialize)]
pub struct Stream {
    pub path: PathBuf,
    pub bytes: u64,
    pub tail: String,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct Step {
    pub stage: &'static str,
    pub program: PathBuf,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub target: &'static str,
    pub pid: Option<u32>,
    pub state: &'static str,
    pub elapsed_ms: u128,
    pub exit_code: Option<i32>,
    pub termination: Option<String>,
    pub stdout: Option<Stream>,
    pub stderr: Option<Stream>,
}

fn tail(path: &Path, limit: usize) -> io::Result<Stream> {
    let mut file = File::open(path)?;
    let bytes = file.metadata()?.len();
    let kept = bytes.min(limit as u64);
    if kept != bytes {
        file.seek(SeekFrom::Start(bytes - kept))?;
    }
    let mut buf = vec![0; kept as usize];
    file.read_exact(&mut buf)?;
    let mut text = String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    // Invalid UTF-8 (including a split leading character) can expand when rendered. Bound
    // the rendered tail too; never alter the spool consumed by the machine-readable parser.
    let mut truncated = kept != bytes;
    if text.len() > limit {
        let mut cut = text.len() - limit;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text.replace_range(..cut, "");
        truncated = true;
    }
    Ok(Stream {
        path: path.to_owned(),
        bytes,
        tail: text,
        truncated,
    })
}

fn create(path: &Path, stage: &'static str) -> Result<File> {
    File::create_new(path).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            Diagnostic::new(
                Code::Collision,
                stage,
                format!("{} already exists", path.display()),
            )
        } else {
            Diagnostic::io(stage, path, error)
        }
    })
}

fn abnormal(status: ExitStatus) -> bool {
    // Windows exposes exceptions (including warning-severity breakpoints) in the same
    // DWORD a program can explicitly supply to ExitProcess. Keep the raw value; do not
    // present a high-bit exception-shaped status as an ordinary compiler/test refusal.
    status.code().is_none_or(|n| cfg!(windows) && n < 0)
}

fn record_status(step: &mut Step, status: ExitStatus) {
    step.exit_code = status.code();
    step.termination = Some(status.to_string());
}

fn stop(child: &mut Child, step: &mut Step, mut reason: Diagnostic) -> Diagnostic {
    // std::process owns this direct child, not an OS job/process group. Tool-launched
    // grandchildren can survive and continue to change partial output. Never claim otherwise.
    let reaped = match child.kill() {
        Ok(()) => child.wait(),
        Err(kill_error) => match child.try_wait() {
            Ok(Some(status)) => Ok(status), // exited between try_wait and kill
            Ok(None) => Err(kill_error),
            Err(wait_error) => Err(io::Error::other(format!(
                "kill failed ({kill_error}); wait failed ({wait_error})"
            ))),
        },
    };
    match reaped {
        Ok(status) => {
            record_status(step, status);
            reason.message.push_str("; direct child reaped");
        }
        Err(error) => {
            step.state = "unknown";
            reason
                .message
                .push_str(&format!("; direct child termination unconfirmed: {error}"));
        }
    }
    reason
        .message
        .push_str("; descendant termination is not established; outputs may be partial");
    reason
}

fn wait(child: &mut Child, step: &mut Step, deadline: Instant) -> Result<()> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            step.state = "cancelled";
            let reason = Diagnostic::new(
                Code::Deadline,
                step.stage,
                format!("deadline expired running {}", step.program.display()),
            );
            return Err(stop(child, step, reason));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                record_status(step, status);
                if status.success() {
                    step.state = "complete";
                    return Ok(());
                }
                step.state = "failed";
                return Err(Diagnostic::new(
                    if abnormal(status) {
                        Code::ChildLost
                    } else {
                        Code::ChildFailed
                    },
                    step.stage,
                    format!(
                        "{} terminated with {status}; inspect this step's stdout/stderr",
                        step.program.display()
                    ),
                ));
            }
            Ok(None) => {}
            Err(error) => {
                step.state = "unknown";
                let reason = Diagnostic::new(
                    Code::ChildLost,
                    step.stage,
                    format!("could not wait for {}: {error}", step.program.display()),
                );
                return Err(stop(child, step, reason));
            }
        }
        std::thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10)),
        );
    }
}

/// `work` owns the capture files, not the command's working directory. The caller controls
/// their lifetime. The returned path contains original bytes, including invalid UTF-8.
pub(super) fn child(
    run: &mut Run,
    stage: &'static str,
    mut command: Command,
    work: &Path,
) -> Result<PathBuf> {
    let start = Instant::now();
    let cwd = command.get_current_dir().unwrap_or_else(|| Path::new("."));
    let cwd = std::path::absolute(cwd).map_err(|e| Diagnostic::io(stage, cwd, e))?;
    let mut step = Step {
        stage,
        program: command.get_program().into(),
        argv: command
            .get_args()
            .map(|arg| {
                arg.to_str().map(str::to_owned).ok_or_else(|| {
                    Diagnostic::new(
                        Code::Arguments,
                        stage,
                        "child argument cannot be represented in JSON as Unicode",
                    )
                })
            })
            .collect::<Result<_>>()?,
        cwd,
        target: run.outcome.inputs.target,
        pid: None,
        state: "not-run",
        elapsed_ms: 0,
        exit_code: None,
        termination: None,
        stdout: None,
        stderr: None,
    };
    let index = run.outcome.steps.len() + 1;
    let stdout = work.join(format!("{index}-stdout.log"));
    let stderr = work.join(format!("{index}-stderr.log"));
    let mut opened = [false; 2];
    let mut result = (|| {
        if Instant::now() >= run.deadline {
            return Err(Diagnostic::new(
                Code::Deadline,
                stage,
                "action deadline expired before launch",
            ));
        }
        let out = create(&stdout, stage)?;
        opened[0] = true;
        let err = create(&stderr, stage)?;
        opened[1] = true;
        let mut process = command
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| {
                let bare = step
                    .program
                    .file_name()
                    .is_some_and(|n| n == step.program.as_os_str());
                let absent = bare
                    || (step.program.is_absolute()
                        && matches!(step.program.try_exists(), Ok(false)));
                let code = if absent && e.kind() == io::ErrorKind::NotFound {
                    Code::Missing
                } else {
                    Code::ChildLost
                };
                Diagnostic::new(
                    code,
                    stage,
                    format!("could not launch {}: {e}", step.program.display()),
                )
            })?;
        drop(command);
        step.pid = Some(process.id());
        wait(&mut process, &mut step, run.deadline)
    })();
    step.elapsed_ms = start.elapsed().as_millis();
    let limit = run.outcome.inputs.execution.output_limit;
    for ((path, slot), opened) in [(&stdout, &mut step.stdout), (&stderr, &mut step.stderr)]
        .into_iter()
        .zip(opened)
    {
        if opened {
            match tail(path, limit) {
                Ok(stream) => *slot = Some(stream),
                Err(e) => {
                    let error = Diagnostic::io(stage, path, e);
                    match &mut result {
                        Ok(()) => result = Err(error),
                        Err(primary) => primary
                            .message
                            .push_str(&format!("; output capture: {error}")),
                    }
                }
            }
        }
    }
    run.outcome.steps.push(step);
    result.map(|()| stdout)
}
