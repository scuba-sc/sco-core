// SPDX-License-Identifier: GPL-3.0-only

use std::{cmp::Ordering, str::FromStr};

use semver::Version;

use crate::{PackageError, INVALID_MANIFEST};

pub fn interface_version(version: &str) -> Result<(u16, u16), PackageError> {
    exact_interface(version).ok_or_else(|| {
        PackageError::new(
            INVALID_MANIFEST,
            format!("invalid interface version {version:?}; expected major.minor"),
        )
    })
}

pub fn interface_matches(range: &str, major: u16, minor: u16) -> bool {
    major != 0
        && comparisons(range, |op, rhs| {
            exact_interface(rhs).is_some_and(|rhs| op.accepts((major, minor).cmp(&rhs)))
        })
}

pub fn package_matches(range: &str, version: &str) -> bool {
    semver_matches(range, version, false)
}

/// Matches exact SDK/runtime versions against ranges that allow `major.minor` as `.0`.
pub fn platform_matches(range: &str, version: &str) -> bool {
    semver_matches(range, version, true)
}

pub(crate) fn valid_interface_range(range: &str) -> bool {
    comparisons(range, |_, rhs| exact_interface(rhs).is_some())
}

pub(crate) fn valid_package_range(range: &str) -> bool {
    comparisons(range, |_, rhs| exact_package(rhs).is_some())
}

pub(crate) fn valid_platform_range(range: &str) -> bool {
    comparisons(range, |_, rhs| platform_bound(rhs).is_some())
}

pub(crate) fn decimal<T: FromStr>(s: &str) -> Option<T> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    s.parse().ok()
}

pub(crate) fn exact_interface(version: &str) -> Option<(u16, u16)> {
    let (major, minor) = version.split_once('.')?;
    let major = decimal(major)?;
    (major != 0).then_some((major, decimal(minor)?))
}

pub(crate) fn exact_package(version: &str) -> Option<Version> {
    if version.len() > 63 {
        return None;
    }
    let version = Version::parse(version).ok()?;
    let max = u64::from(u32::MAX);
    (version.major <= max
        && version.minor <= max
        && version.patch <= max
        && version.build.is_empty())
    .then_some(version)
}

fn platform_bound(version: &str) -> Option<Version> {
    if let Some((major, minor)) = version.split_once('.') {
        if let (Some(major), Some(minor)) = (decimal::<u32>(major), decimal::<u32>(minor)) {
            return Some(Version::new(major.into(), minor.into(), 0));
        }
    }
    exact_package(version)
}

fn semver_matches(range: &str, version: &str, abbreviated: bool) -> bool {
    let Some(version) = exact_package(version) else {
        return false;
    };
    let mut prerelease_allowed = version.pre.is_empty();
    comparisons(range, |op, rhs| {
        let rhs = if abbreviated {
            platform_bound(rhs)
        } else {
            exact_package(rhs)
        };
        let Some(rhs) = rhs else {
            return false;
        };
        prerelease_allowed |= !rhs.pre.is_empty()
            && (version.major, version.minor, version.patch) == (rhs.major, rhs.minor, rhs.patch);
        op.accepts(version.cmp(&rhs))
    }) && prerelease_allowed
}

#[derive(Clone, Copy)]
enum Operator {
    Equal,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Operator {
    fn accepts(self, ordering: Ordering) -> bool {
        match self {
            Self::Equal => ordering.is_eq(),
            Self::Greater => ordering.is_gt(),
            Self::GreaterOrEqual => ordering.is_ge(),
            Self::Less => ordering.is_lt(),
            Self::LessOrEqual => ordering.is_le(),
        }
    }
}

pub(crate) fn normalized_range(range: &str, interface: bool, platform: bool) -> Option<String> {
    let mut terms = Vec::new();
    if !comparisons(range, |op, rhs| {
        let version = if interface {
            exact_interface(rhs).map(|(major, minor)| Version::new(major.into(), minor.into(), 0))
        } else if platform {
            platform_bound(rhs)
        } else {
            exact_package(rhs)
        };
        let Some(version) = version else { return false };
        let op = match op {
            Operator::Equal => "=",
            Operator::Greater => ">",
            Operator::GreaterOrEqual => ">=",
            Operator::Less => "<",
            Operator::LessOrEqual => "<=",
        };
        terms.push((op, version));
        true
    }) {
        return None;
    }
    terms.sort_unstable();
    terms.dedup();
    Some(
        terms
            .into_iter()
            .map(|(op, v)| {
                if interface {
                    format!("{op}{}.{}", v.major, v.minor)
                } else {
                    format!("{op}{v}")
                }
            })
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn comparisons(range: &str, mut predicate: impl FnMut(Operator, &str) -> bool) -> bool {
    range.len() <= 512
        && range.split(',').enumerate().all(|(i, part)| {
            if i >= 8 {
                return false;
            }
            let part = part.trim_matches([' ', '\t']);
            let (op, rhs) = if let Some(rhs) = part.strip_prefix(">=") {
                (Operator::GreaterOrEqual, rhs)
            } else if let Some(rhs) = part.strip_prefix("<=") {
                (Operator::LessOrEqual, rhs)
            } else if let Some(rhs) = part.strip_prefix('>') {
                (Operator::Greater, rhs)
            } else if let Some(rhs) = part.strip_prefix('<') {
                (Operator::Less, rhs)
            } else {
                (Operator::Equal, part.strip_prefix('=').unwrap_or(part))
            };
            predicate(op, rhs.trim_start_matches([' ', '\t']))
        })
}
