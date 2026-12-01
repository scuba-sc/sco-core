// SPDX-License-Identifier: GPL-3.0-only

#![forbid(unsafe_code)]

mod handshake;
mod jsonfile;
mod tomlfile;

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use tempfile::NamedTempFile;

// Parser, I/O, and process diagnostics never carry input text or child output.
type Result<T, E = &'static str> = std::result::Result<T, E>;
const NAME: &str = "sco-core";
const ARGS: [&str; 1] = ["mcp"];
const AGENTS: [AgentKind; 4] = [
    AgentKind::ClaudeCode,
    AgentKind::Codex,
    AgentKind::OpenCode,
    AgentKind::Omp,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentKind {
    ClaudeCode,
    Codex,
    OpenCode,
    Omp,
}

impl AgentKind {
    fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Omp => "OMP",
        }
    }

    fn path(self, env: &Env) -> PathBuf {
        match self {
            Self::ClaudeCode => env.home.join(".claude.json"),
            Self::Codex => env.home.join(".codex").join("config.toml"),
            Self::OpenCode => env
                .home
                .join(".config")
                .join("opencode")
                .join("opencode.json"),
            Self::Omp => env.home.join(".omp").join("agent").join("mcp.json"),
        }
    }
}

#[derive(Debug)]
pub struct Env {
    pub home: PathBuf,
}

#[derive(Debug)]
pub struct SetupOptions {
    pub binary: PathBuf,
    pub dry_run: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Updated,
    AlreadyCurrent,
    WouldUpdate,
    ConfigMissing,
    Refused,
}

impl Outcome {
    fn detail(self, project_shadow: bool) -> String {
        let mut detail = match self {
            Self::Updated => "updated",
            Self::AlreadyCurrent => "already current",
            Self::WouldUpdate => "would update",
            Self::ConfigMissing => "not installed",
            Self::Refused => "refused",
        }
        .to_owned();
        if project_shadow {
            detail.push_str("; a project-level sco-core entry shadows the root registration");
        }
        detail
    }
}

#[derive(Debug)]
pub struct AgentReport {
    pub agent: AgentKind,
    pub config_path: PathBuf,
    pub outcome: Outcome,
    pub backup: Option<PathBuf>,
    pub detail: String,
}

#[derive(Debug)]
pub struct DoctorLine {
    pub subject: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug)]
pub struct DoctorReport {
    pub lines: Vec<DoctorLine>,
    pub ok: bool,
}

fn line_end(text: &str) -> &'static str {
    if text
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    }
}

enum Plan {
    Current,
    Stale,
    Replace(String),
}

fn plan(current: bool, render: bool, rewrite: impl FnOnce() -> Result<String>) -> Result<Plan> {
    if current {
        Ok(Plan::Current)
    } else if render {
        rewrite().map(Plan::Replace)
    } else {
        Ok(Plan::Stale)
    }
}

fn registration(agent: AgentKind, text: &str, binary: &Path, render: bool) -> Result<(Plan, bool)> {
    let binary = binary.to_str().ok_or("binary path is not valid Unicode")?;
    let (key, wanted) = match agent {
        AgentKind::Codex => {
            let entry = tomlfile::Entry::parse(text)?;
            let action = plan(entry.current(binary), render, || entry.rewrite(binary))?;
            return Ok((action, false));
        }
        AgentKind::OpenCode => (
            "mcp",
            json!({"type": "local", "command": [binary, ARGS[0]]}),
        ),
        AgentKind::ClaudeCode | AgentKind::Omp => (
            "mcpServers",
            json!({"type": "stdio", "command": binary, "args": ARGS, "env": {}}),
        ),
    };
    let entry = jsonfile::Entry::parse(text, key, NAME, agent == AgentKind::ClaudeCode)?;
    let action = plan(entry.current(&wanted)?, render, || entry.rewrite(&wanted))?;
    Ok((action, entry.project_shadow))
}

struct Snapshot {
    text: String,
    #[cfg(unix)]
    permissions: fs::Permissions,
}

fn read_config(path: &Path) -> Result<Option<Snapshot>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("could not read configuration"),
    };
    // Capture the mode from the same file as the bytes, not a later path lookup.
    #[cfg(unix)]
    let permissions = file
        .metadata()
        .map_err(|_| "could not inspect configuration permissions")?
        .permissions();
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => "configuration is not UTF-8",
        _ => "could not read configuration",
    })?;
    Ok(Some(Snapshot {
        text,
        #[cfg(unix)]
        permissions,
    }))
}

// All arithmetic is integral, including dates before the epoch (floor, not
// truncation). Split into March-based Gregorian eras of exactly 146097 days.
fn utc_stamp(time: SystemTime) -> String {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::from(d.as_secs()),
        Err(e) => {
            -i128::from(e.duration().as_secs()) - i128::from(e.duration().subsec_nanos() != 0)
        }
    };
    let z = seconds.div_euclid(86400) + 719468;
    let day_of_era = z.rem_euclid(146097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = month_index + if month_index < 10 { 3 } else { -9 };
    let year = 400 * z.div_euclid(146097) + year_of_era + i128::from(month <= 2);
    let within = seconds.rem_euclid(86400);
    let (h, m, s) = (within / 3600, within % 3600 / 60, within % 60);
    format!("{year:04}{month:02}{day:02}T{h:02}{m:02}{s:02}Z")
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

impl Snapshot {
    fn create_temp(&self, dir: &Path) -> io::Result<NamedTempFile> {
        #[cfg(unix)]
        {
            // Set the mode at open, before a single byte is written. Never grant
            // more than either the source mode or an owner-only temporary file.
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(self.permissions.mode() & 0o600))
                .tempfile_in(dir)
        }
        #[cfg(not(unix))]
        {
            // On Windows both new files inherit the folder's permissions, as in
            // the agents' own atomic configuration rewrites.
            NamedTempFile::new_in(dir)
        }
    }

    fn write_temp(&self, dir: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
        let mut file = self.create_temp(dir)?;
        file.as_file_mut().write_all(bytes)?;
        file.as_file().sync_all()?;
        Ok(file)
    }
}

fn backup(path: &Path, original: &Snapshot, now: SystemTime) -> io::Result<PathBuf> {
    let mut file = original.write_temp(directory(path), original.text.as_bytes())?;
    let mut base = path.as_os_str().to_owned();
    base.push(".bak-sco-");
    base.push(utc_stamp(now));
    let mut suffix = 0u64;
    loop {
        let mut name = base.clone();
        if suffix != 0 {
            name.push(format!(".{suffix}"));
        }
        let dest = PathBuf::from(name);
        match file.persist_noclobber(&dest) {
            Ok(_) => return Ok(dest),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                file = e.file;
                suffix = suffix
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("backup names exhausted"))?;
            }
            Err(e) => return Err(e.error),
        }
    }
}

fn same_bytes(mut a: impl BufRead, mut b: impl BufRead) -> io::Result<bool> {
    loop {
        let left = a.fill_buf()?;
        let right = b.fill_buf()?;
        let n = left.len().min(right.len());
        if n == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left[..n] != right[..n] {
            return Ok(false);
        }
        a.consume(n);
        b.consume(n);
    }
}

enum Saved {
    Written(PathBuf),
    Changed,
    Refused(PathBuf, &'static str),
}

fn destination(path: &Path) -> Result<Option<PathBuf>> {
    match fs::canonicalize(path) {
        Ok(real) => Ok(Some(real)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("could not locate original configuration"),
    }
}

enum Publication {
    Replaced,
    Changed,
    Blocked(&'static str),
}

fn publish_config(
    path: &Path,
    real: &Path,
    original: &[u8],
    stage: NamedTempFile,
) -> Result<Publication> {
    if destination(path)?.as_deref() != Some(real) {
        return Ok(Publication::Changed);
    }
    // Reopen the agent's path and compare the full contents immediately before
    // publishing. A rename alone cannot close the remaining comparison/rename gap.
    match fs::read(path) {
        Ok(current) if current.as_slice() == original => match stage.persist(real) {
            Ok(_) => Ok(Publication::Replaced),
            // PersistError owns the unpublished temporary file; dropping it cleans
            // up the stage. Windows can report plain ACCESS_DENIED for an open file.
            Err(e) => match (cfg!(windows), e.error.raw_os_error()) {
                (true, Some(32 | 33 | 1224)) => Ok(Publication::Blocked(
                    "configuration is open or locked by another program; original backup retained",
                )),
                (true, Some(5)) => Ok(Publication::Blocked(
                    "Windows denied replacement; the configuration may be open in another program or write-protected; original backup retained",
                )),
                _ => Err("could not replace configuration"),
            },
        },
        Ok(_) => Ok(Publication::Changed),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Publication::Changed),
        Err(_) => Err("could not recheck original configuration"),
    }
}

fn replace_config(path: &Path, original: &Snapshot, revised: &str) -> Result<Saved> {
    // Follow a dotfile symlink to replace the actual config, not the symlink.
    // The named backup belongs beside the configuration path the agent knows.
    let Some(real) = destination(path)? else {
        return Ok(Saved::Changed);
    };
    let backup = backup(path, original, SystemTime::now())
        .map_err(|_| "could not save configuration backup")?;
    let commit = || -> Result<Publication> {
        let stage = original
            .write_temp(directory(&real), revised.as_bytes())
            .map_err(|_| "could not stage configuration")?;
        #[cfg(unix)]
        stage
            .as_file()
            .set_permissions(original.permissions.clone())
            .map_err(|_| "could not preserve configuration permissions")?;
        publish_config(path, &real, original.text.as_bytes(), stage)
    };
    let result = match commit() {
        Ok(Publication::Replaced) => return Ok(Saved::Written(backup)),
        Ok(Publication::Blocked(detail)) => return Ok(Saved::Refused(backup, detail)),
        Ok(Publication::Changed) => Ok(Saved::Changed),
        Err(detail) => Err(detail),
    };
    fs::remove_file(&backup).map_err(|_| "could not remove unused configuration backup")?;
    result
}

type SetupResult = (Outcome, Option<PathBuf>, String);

fn setup_one(
    agent: AgentKind,
    path: &Path,
    options: &SetupOptions,
    mut replace: impl FnMut(&Path, &Snapshot, &str) -> Result<Saved>,
) -> Result<SetupResult> {
    // The initial read plus at most three retries, each with a fresh parse/plan.
    for _ in 0..=3 {
        let Some(original) = read_config(path)? else {
            return Ok((
                Outcome::ConfigMissing,
                None,
                Outcome::ConfigMissing.detail(false),
            ));
        };
        let (action, project_shadow) =
            registration(agent, &original.text, &options.binary, !options.dry_run)?;
        let (outcome, backup) = match action {
            Plan::Current => (Outcome::AlreadyCurrent, None),
            Plan::Stale => (Outcome::WouldUpdate, None),
            Plan::Replace(revised) => match replace(path, &original, &revised)? {
                Saved::Written(backup) => (Outcome::Updated, Some(backup)),
                Saved::Changed => continue,
                Saved::Refused(backup, reason) => {
                    let mut detail = Outcome::Refused.detail(project_shadow);
                    detail.push_str("; ");
                    detail.push_str(reason);
                    return Ok((Outcome::Refused, Some(backup), detail));
                }
            },
        };
        return Ok((outcome, backup, outcome.detail(project_shadow)));
    }
    Err("configuration kept changing; no update made")
}

pub fn setup(env: &Env, options: &SetupOptions) -> Vec<AgentReport> {
    AGENTS
        .into_iter()
        .map(|agent| {
            let config_path = agent.path(env);
            let (outcome, backup, detail) = setup_one(agent, &config_path, options, replace_config)
                .unwrap_or_else(|detail| (Outcome::Refused, None, detail.to_owned()));
            AgentReport {
                agent,
                config_path,
                outcome,
                backup,
                detail,
            }
        })
        .collect()
}

fn check(agent: AgentKind, path: &Path, binary: &Path, expected: &[String]) -> Result<bool> {
    let Some(original) = read_config(path)? else {
        return Ok(false);
    };
    let (action, project_shadow) = registration(agent, &original.text, binary, false)?;
    if project_shadow {
        return Err("a project-level sco-core entry shadows the root registration");
    }
    if !matches!(action, Plan::Current) {
        return Err("configuration present; registration missing or different");
    }
    if !binary.is_file() {
        return Err("registration matches; binary is missing or inaccessible");
    }
    // Equality above proved this exact program and argv are the agent's configured
    // command, including OpenCode's array form. Never execute an unrelated entry.
    if handshake::tools(binary, &ARGS)?.as_slice() != expected {
        return Err("handshake returned a different tool list");
    }
    Ok(true)
}

pub fn doctor(env: &Env, binary: &Path, expected_tools: &[String]) -> DoctorReport {
    let mut installed = false;
    let mut ok = true;
    let lines = AGENTS.into_iter().map(|agent| {
        let (line_ok, detail) = match check(agent, &agent.path(env), binary, expected_tools) {
            Ok(false) => (true, "not installed"),
            Ok(true) => {
                installed = true;
                (true, "configuration present; registration matches; binary exists; expected tools returned")
            }
            Err(detail) => {
                installed = true;
                ok = false;
                (false, detail)
            }
        };
        DoctorLine { subject: agent.label().to_owned(), ok: line_ok, detail: detail.to_owned() }
    }).collect();
    DoctorReport {
        lines,
        ok: installed && ok,
    }
}

pub fn installed_binary_path(env: &Env) -> PathBuf {
    env.home
        .join(".local")
        .join("bin")
        .join(format!("sco{}", std::env::consts::EXE_SUFFIX))
}

pub fn install_binary(current_exe: &Path, env: &Env) -> io::Result<PathBuf> {
    let dest = installed_binary_path(env);
    let mut source = File::open(current_exe)?;
    if current_exe == dest.as_path() {
        return Ok(dest);
    }
    let meta = source.metadata()?;
    let exists = match File::open(&dest) {
        Ok(existing) => {
            let installed = existing.metadata()?;
            if installed.len() == meta.len() {
                if same_bytes(BufReader::new(&source), BufReader::new(&existing))? {
                    #[cfg(unix)]
                    if installed.permissions().mode() & 0o111 == 0
                        && meta.permissions().mode() & 0o111 != 0
                    {
                        existing.set_permissions(meta.permissions())?;
                    }
                    return Ok(dest);
                }
                source.rewind()?;
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let dir = directory(&dest);
    fs::create_dir_all(dir)?;
    let mut stage = NamedTempFile::new_in(dir)?;
    io::copy(&mut source, stage.as_file_mut())?;
    #[cfg(unix)]
    stage.as_file().set_permissions(meta.permissions())?;
    stage.as_file().sync_all()?;
    if exists {
        #[cfg(windows)]
        replace_windows_binary(stage, &dest)?;
        #[cfg(not(windows))]
        stage.persist(&dest)?;
    } else {
        stage.persist_noclobber(&dest)?;
    }
    Ok(dest)
}

#[cfg(windows)]
fn replace_windows_binary(stage: NamedTempFile, dest: &Path) -> io::Result<()> {
    // A running image may be renamed but not overwritten. A private temporary
    // directory gives the displaced image an exclusive name on the same volume.
    let holding = tempfile::tempdir_in(directory(dest))?;
    let old = holding.path().join("previous.exe");
    fs::rename(dest, &old)?;
    if let Err(e) = stage.persist_noclobber(dest) {
        if dest.try_exists().is_ok_and(|exists| !exists) && fs::rename(&old, dest).is_ok() {
            return Err(e.error);
        }
        let saved = holding.keep();
        return Err(io::Error::new(
            e.error.kind(),
            format!(
                "install failed; previous executable retained in {}",
                saved.display()
            ),
        ));
    }
    // Best effort: Windows may keep the displaced image locked until process exit.
    let _ = holding.close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::tempdir;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn put(path: &Path, data: &[u8]) -> io::Result<()> {
        fs::create_dir_all(directory(path))?;
        fs::write(path, data)
    }

    #[test]
    fn setup_updates_four_shapes_and_second_run_writes_nothing() -> TestResult {
        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let options = SetupOptions {
            binary: env.home.join("bin with spaces").join("sco"),
            dry_run: false,
        };
        let original = [
            "{\r\n  \"account\": \"settings@example.com\"\r\n}\r\n",
            "# untouched\r\n[unrelated]\r\nkey='value'",
            "{\"mcp\":{ /* empty */ }}",
            "{\"mcpServers\":{\"sco-core\":false}}",
        ];
        for (agent, text) in AGENTS.into_iter().zip(original) {
            put(&agent.path(&env), text.as_bytes())?;
        }
        let first = setup(&env, &options);
        for (report, before) in first.iter().zip(original) {
            assert_eq!(report.outcome, Outcome::Updated);
            let backup = report.backup.as_ref().ok_or("missing backup")?;
            #[cfg(windows)]
            for path in [&report.config_path, backup] {
                assert!(!path
                    .strip_prefix(&env.home)?
                    .as_os_str()
                    .to_string_lossy()
                    .contains('/'));
            }
            assert_eq!(fs::read(backup)?, before.as_bytes());
            let text = fs::read_to_string(&report.config_path)?;
            let bin = options
                .binary
                .to_str()
                .ok_or("fixture path is not Unicode")?;
            match report.agent {
                AgentKind::Codex => assert!(tomlfile::Entry::parse(&text)?.current(bin)),
                AgentKind::OpenCode => assert!(jsonfile::Entry::parse(&text, "mcp", NAME, false)?
                    .current(&json!({"type":"local", "command":[bin,"mcp"]}))?),
                _ => assert!(jsonfile::Entry::parse(
                    &text,
                    "mcpServers",
                    NAME,
                    report.agent == AgentKind::ClaudeCode
                )?
                .current(&json!({"type":"stdio", "command":bin, "args":["mcp"], "env":{}}))?),
            }
        }
        let marker = UNIX_EPOCH + Duration::from_secs(951782400);
        let snapshots: Vec<_> = first
            .iter()
            .map(|report| -> io::Result<_> {
                let path = &report.config_path;
                fs::OpenOptions::new()
                    .write(true)
                    .open(path)?
                    .set_modified(marker)?;
                Ok((fs::read(path)?, fs::metadata(path)?.modified()?))
            })
            .collect::<io::Result<_>>()?;
        let second = setup(&env, &options);
        for ((r, prev), (bytes, modified)) in second.iter().zip(&first).zip(snapshots) {
            assert_eq!(r.outcome, Outcome::AlreadyCurrent);
            assert!(r.backup.is_none());
            assert_eq!(fs::read(&r.config_path)?, bytes);
            assert_eq!(fs::metadata(&r.config_path)?.modified()?, modified);
            let mut backups = Vec::new();
            for entry in fs::read_dir(directory(&r.config_path))? {
                let entry = entry?;
                if entry.file_name().to_string_lossy().contains(".bak-sco-") {
                    backups.push(entry.path());
                }
            }
            assert_eq!(backups.as_slice(), prev.backup.as_slice());
        }
        Ok(())
    }

    #[test]
    fn dry_run_and_parse_refusals_do_not_touch_configurations_or_other_agents() -> TestResult {
        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let mut options = SetupOptions {
            binary: env.home.join("sco"),
            dry_run: true,
        };
        let paths = AGENTS.map(|agent| agent.path(&env));
        put(
            &paths[0],
            b"{\"mcpServers\":{},\"mcpServers\":{},\"private\":\"secret@example.com\"}",
        )?;
        put(
            &paths[1],
            b"[mcp_servers.sco-core]\nkey = 'secret@example.com'\nkey = 3",
        )?;
        put(&paths[2], b"{}")?;
        let initial = [
            fs::read(&paths[0])?,
            fs::read(&paths[1])?,
            fs::read(&paths[2])?,
        ];
        let outcomes: Vec<_> = setup(&env, &options)
            .into_iter()
            .map(|r| r.outcome)
            .collect();
        assert_eq!(
            outcomes,
            [
                Outcome::Refused,
                Outcome::Refused,
                Outcome::WouldUpdate,
                Outcome::ConfigMissing
            ]
        );
        for (path, content) in paths.iter().zip(&initial) {
            assert_eq!(&fs::read(path)?, content);
        }
        assert_eq!(fs::read_dir(directory(&paths[2]))?.count(), 1);
        assert!(!directory(&paths[3]).exists());
        options.dry_run = false;
        let reports = setup(&env, &options);
        assert_eq!(reports[0].outcome, Outcome::Refused);
        assert_eq!(reports[1].outcome, Outcome::Refused);
        assert_eq!(reports[2].outcome, Outcome::Updated);
        assert_eq!(reports[3].outcome, Outcome::ConfigMissing);
        assert!(reports[..2]
            .iter()
            .all(|r| r.backup.is_none() && !r.detail.contains("secret@example.com")));
        for (path, content) in paths[..2].iter().zip(&initial) {
            assert_eq!(&fs::read(path)?, content);
        }
        assert_eq!(fs::read_dir(directory(&paths[1]))?.count(), 1);
        Ok(())
    }

    #[test]
    fn project_shadow_is_reported_but_only_the_root_entry_is_changed() -> TestResult {
        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let mut options = SetupOptions {
            binary: env.home.join("sco"),
            dry_run: true,
        };
        let path = AgentKind::ClaudeCode.path(&env);
        let projects = r#""projects":{"project@example.com":{"mcpServers":{"sco-core":false}}}"#;
        let before = format!("{{{projects}}}");
        put(&path, before.as_bytes())?;
        let dry = setup(&env, &options);
        assert_eq!(dry[0].outcome, Outcome::WouldUpdate);
        assert!(dry[0].detail.contains("project-level"));
        assert_eq!(fs::read_to_string(&path)?, before);
        options.dry_run = false;
        let first = setup(&env, &options);
        assert_eq!(first[0].outcome, Outcome::Updated);
        assert!(first[0].detail.contains("project-level"));
        assert!(!first[0].detail.contains("project@example.com"));
        let revised = fs::read_to_string(&path)?;
        assert!(revised.starts_with(&format!("{{{projects},\"mcpServers\":")));
        let second = setup(&env, &options);
        assert_eq!(second[0].outcome, Outcome::AlreadyCurrent);
        assert!(second[0].backup.is_none());
        assert!(second[0].detail.contains("project-level"));
        let report = doctor(&env, &options.binary, &[]);
        assert!(!report.ok && !report.lines[0].ok);
        assert!(report.lines[0].detail.contains("shadows the root"));
        assert!(!report.lines[0].detail.contains("project@example.com"));
        Ok(())
    }

    #[test]
    fn concurrent_change_is_reread_and_backup_matches_new_snapshot() -> TestResult {
        let home = tempdir()?;
        let path = home.path().join("config.json");
        let options = SetupOptions {
            binary: home.path().join("sco"),
            dry_run: false,
        };
        fs::write(&path, "{}")?;
        let concurrent = "{\n  \"account\": \"updated@example.com\"\n}";
        let mut calls = 0;
        let (outcome, backup, _) =
            setup_one(AgentKind::OpenCode, &path, &options, |p, before, after| {
                calls += 1;
                if calls == 1 {
                    fs::write(p, concurrent).map_err(|_| "fixture write failed")?;
                }
                replace_config(p, before, after)
            })?;
        assert_eq!(calls, 2);
        assert_eq!(outcome, Outcome::Updated);
        assert_eq!(
            fs::read_to_string(backup.ok_or("missing backup")?)?,
            concurrent
        );
        assert!(fs::read_to_string(&path)?.contains("updated@example.com"));
        assert_eq!(fs::read_dir(home.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn final_publish_compares_the_path_after_an_atomic_replacement() -> TestResult {
        let home = tempdir()?;
        let path = home.path().join("config.json");
        fs::write(&path, "{}")?;
        let real = fs::canonicalize(&path)?;
        let original = read_config(&path)?.ok_or("missing fixture")?;
        let stage = original.write_temp(home.path(), b"{\"staged\":true}")?;
        let other = original.write_temp(home.path(), b"{\"concurrent\":true}")?;
        other.persist(&path)?;

        assert!(matches!(
            publish_config(&path, &real, original.text.as_bytes(), stage)?,
            Publication::Changed
        ));
        assert_eq!(fs::read(&path)?, b"{\"concurrent\":true}");
        assert_eq!(fs::read_dir(home.path())?.count(), 1);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn locked_configuration_is_refused_with_its_backup_and_no_stage() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt;

        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let path = AgentKind::Omp.path(&env);
        let before = br#"{"account":"private@example.com"}"#;
        put(&path, before)?;
        // Share read and write, but not deletion: copying the original for backup
        // is allowed while renaming the stage over this open file is not.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 2)
            .open(&path)?;
        let reports = setup(
            &env,
            &SetupOptions {
                binary: installed_binary_path(&env),
                dry_run: false,
            },
        );
        let report = reports
            .iter()
            .find(|r| r.agent == AgentKind::Omp)
            .ok_or("missing report")?;
        assert_eq!(report.outcome, Outcome::Refused);
        assert!(report.detail.contains("open") && report.detail.contains("backup retained"));
        assert!(!report.detail.contains("private@example.com"));
        assert_eq!(
            fs::read(report.backup.as_ref().ok_or("missing backup")?)?,
            before
        );
        assert_eq!(fs::read(&path)?, before);
        assert_eq!(fs::read_dir(directory(&path))?.count(), 2);
        drop(held);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn temporary_config_and_backup_never_grant_a_missing_mode_bit() -> TestResult {
        let home = tempdir()?;
        let path = home.path().join("config.json");
        fs::write(&path, "{}")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o440))?;
        let original = read_config(&path)?.ok_or("missing fixture")?;
        let empty = original.create_temp(home.path())?;
        let mode = empty.as_file().metadata()?.permissions().mode() & 0o7777;
        assert_eq!(mode & !0o440, 0);
        drop(empty);
        let Saved::Written(backup) = replace_config(&path, &original, "{\"updated\":true}")? else {
            return Err("fixture changed unexpectedly".into());
        };
        assert_eq!(
            fs::metadata(backup)?.permissions().mode() & 0o7777 & !0o440,
            0
        );
        assert_eq!(fs::metadata(path)?.permissions().mode() & 0o7777, 0o440);
        Ok(())
    }

    #[test]
    fn repeated_concurrent_changes_are_not_overwritten() -> TestResult {
        let home = tempdir()?;
        let path = home.path().join("config.json");
        fs::write(&path, "{}")?;
        let options = SetupOptions {
            binary: home.path().join("sco"),
            dry_run: false,
        };
        let mut calls = 0;
        let result = setup_one(AgentKind::OpenCode, &path, &options, |p, before, after| {
            calls += 1;
            fs::write(p, format!("{{\"counter\":{calls}}}")).map_err(|_| "fixture write failed")?;
            replace_config(p, before, after)
        });
        assert!(result.is_err());
        assert_eq!(calls, 4);
        assert_eq!(fs::read_to_string(&path)?, "{\"counter\":4}");
        assert_eq!(fs::read_dir(home.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn backup_timestamp_collisions_never_clobber() -> TestResult {
        let home = tempdir()?;
        let config = home.path().join("config.json");
        fs::write(&config, b"first")?;
        let first = backup(
            &config,
            &read_config(&config)?.ok_or("missing fixture")?,
            UNIX_EPOCH,
        )?;
        fs::write(&config, b"second")?;
        let second = backup(
            &config,
            &read_config(&config)?.ok_or("missing fixture")?,
            UNIX_EPOCH,
        )?;
        assert_eq!(
            first,
            home.path().join("config.json.bak-sco-19700101T000000Z")
        );
        assert_eq!(
            second,
            home.path().join("config.json.bak-sco-19700101T000000Z.1")
        );
        assert_eq!(fs::read(first)?, b"first");
        assert_eq!(fs::read(second)?, b"second");
        Ok(())
    }

    #[test]
    fn utc_timestamps_floor_seconds_and_observe_gregorian_leap_years() {
        assert_eq!(utc_stamp(UNIX_EPOCH), "19700101T000000Z");
        assert_eq!(
            utc_stamp(UNIX_EPOCH - Duration::from_millis(500)),
            "19691231T235959Z"
        );
        assert_eq!(
            utc_stamp(UNIX_EPOCH + Duration::from_secs(951782400 + 45296)),
            "20000229T123456Z"
        );
        assert_eq!(
            utc_stamp(UNIX_EPOCH + Duration::from_secs(4107542400)),
            "21000301T000000Z"
        );
    }

    #[test]
    fn missing_installations_and_stale_entries_fail_doctor_without_launching() -> TestResult {
        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let binary = home.path().join("missing");
        let missing = doctor(&env, &binary, &[]);
        assert!(!missing.ok);
        assert_eq!(missing.lines.len(), 4);
        assert!(missing
            .lines
            .iter()
            .all(|l| l.ok && l.detail == "not installed"));
        put(
            &AgentKind::Codex.path(&env),
            b"[mcp_servers.sco-core]\ncommand='do-not-launch'\nargs=['mcp']",
        )?;
        let stale = doctor(&env, &binary, &[]);
        assert!(!stale.ok);
        assert!(!stale.lines[1].ok);
        assert!(!stale.lines[1].detail.contains("do-not-launch"));
        assert_eq!(
            setup(
                &env,
                &SetupOptions {
                    binary: binary.clone(),
                    dry_run: false
                }
            )[1]
            .outcome,
            Outcome::Updated
        );
        let no_binary = doctor(&env, &binary, &[]);
        assert!(!no_binary.ok);
        assert!(no_binary.lines[1].detail.contains("binary is missing"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn identical_nonexecutable_install_regains_the_source_mode() -> TestResult {
        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let source = home.path().join("source");
        fs::write(&source, b"same bytes")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o751))?;
        let dest = install_binary(&source, &env)?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o600))?;
        assert_eq!(install_binary(&source, &env)?, dest);
        assert_eq!(fs::metadata(&dest)?.permissions().mode() & 0o7777, 0o751);
        assert_eq!(fs::read(dest)?, b"same bytes");
        Ok(())
    }

    #[test]
    fn install_copies_replaces_and_leaves_identical_files_in_place() -> TestResult {
        let home = tempdir()?;
        let env = Env {
            home: home.path().to_owned(),
        };
        let source = home.path().join("test-source");
        fs::write(&source, b"first")?;
        let dest = install_binary(&source, &env)?;
        let expected = env
            .home
            .join(".local")
            .join("bin")
            .join(format!("sco{}", std::env::consts::EXE_SUFFIX));
        assert_eq!(
            installed_binary_path(&env).as_os_str(),
            expected.as_os_str()
        );
        assert_eq!(dest.as_os_str(), expected.as_os_str());
        assert_eq!(fs::read(&dest)?, b"first");
        assert_eq!(install_binary(&dest, &env)?, dest);
        fs::write(&source, b"other")?;
        assert_eq!(install_binary(&source, &env)?, dest);
        let witness = home.path().join("hard-link");
        fs::hard_link(&dest, &witness)?;
        assert_eq!(install_binary(&source, &env)?, dest);
        fs::write(&witness, b"shared")?;
        assert_eq!(fs::read(&dest)?, b"shared");
        Ok(())
    }
}
