// SPDX-License-Identifier: GPL-3.0-only
pub(super) struct Embedded {
    pub(super) catalogue: &'static [u8],
    pub(super) workflows: &'static [u8],
    pub(super) sdk_version: &'static str,
    pub(super) source_sha: &'static str,
    pub(super) root_files: &'static [(&'static str, &'static [u8])],
}

include!(concat!(env!("OUT_DIR"), "/sco_embedded.rs"));
