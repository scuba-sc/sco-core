// SPDX-License-Identifier: GPL-3.0-only
use sco_abi::{REPORT_DEGRADED, REPORT_ERROR, REPORT_INFO, REPORT_STATUS, REPORT_WARN};
use sco_contracts::{Handle, ResultCode, OK};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Serialize, Deserialize)]
pub struct RunReport {
    pub schema: u32,
    pub profile: String,
    pub state: String,
    pub extensions: Vec<ExtensionReport>,
    pub providers: Vec<ProviderReport>,
    pub diagnostics: Vec<String>,
    pub phase_trace: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExtensionReport {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub execution_authorized: bool,
    pub owner: Option<Handle>,
    pub state: String,
    pub result: ResultCode,
    pub stage: String,
    pub initialised: bool,
    pub activated: bool,
    /// Effective degradation of selected bindings, independent of author-reported text.
    pub degraded: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub status: Option<ExtensionStatus>,
    pub loaded_path: Option<PathBuf>,
    /// SHA-256 of the verified entry file when its mapped path was established.
    #[serde(deserialize_with = "Option::deserialize")]
    pub entry_sha256: Option<String>,
    pub diagnostics: Vec<String>,
    pub observations: Vec<String>,
    pub resources_disposed: usize,
    pub remaining_entries: usize,
    pub in_flight: usize,
    pub retirement: String,
    /// This host released its native module reference or dropped the component's store.
    /// Not a census of OS-wide references or engine caches.
    pub unloaded: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionStatus {
    pub kind: StatusKind,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusKind {
    Status,
    Degraded,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProviderReport {
    pub id: String,
    pub interface: String,
    pub major: u16,
    pub minor: u16,
    pub owner: Option<Handle>,
    pub state: String,
    pub configuration: BTreeMap<String, String>,
}

impl RunReport {
    pub fn preparing(profile: &str) -> Self {
        Self {
            schema: 1,
            profile: profile.to_owned(),
            state: "preparing".into(),
            extensions: Vec::new(),
            providers: Vec::new(),
            diagnostics: Vec::new(),
            phase_trace: vec!["preparing".into()],
        }
    }

    pub fn abort(&mut self, reason: String) {
        self.diagnostics.push(reason);
        self.transition("failed");
    }

    pub(crate) fn transition(&mut self, state: &str) {
        self.state = state.to_owned();
        self.phase_trace.push(state.to_owned());
    }
}

impl ExtensionReport {
    #[cfg(any(feature = "native", test))]
    pub(crate) fn selected(id: &str, version: &str, digest: &str, authorized: bool) -> Self {
        Self {
            id: id.to_owned(),
            version: version.to_owned(),
            digest: digest.to_owned(),
            execution_authorized: authorized,
            owner: None,
            state: "selected".into(),
            result: OK,
            stage: "selection".into(),
            initialised: false,
            activated: false,
            degraded: false,
            status: None,
            loaded_path: None,
            entry_sha256: None,
            diagnostics: Vec::new(),
            observations: Vec::new(),
            resources_disposed: 0,
            remaining_entries: 0,
            in_flight: 0,
            retirement: "not-entered".into(),
            unloaded: false,
        }
    }

    pub(crate) fn fail(&mut self, state: &str, stage: &str, code: ResultCode, reason: &str) {
        // Later cleanup errors update retirement and diagnostics, never the first failure.
        if self.result == OK {
            self.result = code;
            self.state = state.to_owned();
            self.stage = stage.to_owned();
        }
        self.diagnostics
            .push(format!("{}: {stage}: {reason} (result {code})", self.id));
    }

    pub(crate) fn record(&mut self, kind: u32, text: String) {
        match kind {
            REPORT_STATUS => {
                self.status = Some(ExtensionStatus {
                    kind: StatusKind::Status,
                    text,
                })
            }
            REPORT_DEGRADED => {
                self.status = Some(ExtensionStatus {
                    kind: StatusKind::Degraded,
                    text,
                })
            }
            REPORT_INFO => self.observations.push(text),
            REPORT_WARN | REPORT_ERROR => self.diagnostics.push(text),
            _ => {}
        }
    }
}
