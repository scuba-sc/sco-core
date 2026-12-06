// SPDX-License-Identifier: GPL-3.0-only
//! An unexecuted branch is not evidence. Declare the branches before setup, and promote each
//! to PASS only after comparing an observation and checking its supporting evidence.
use crate::support::{Explain, Failure, Result};
use sco_contracts::ResultCode;
use sco_runtime::ExtensionReport;
use serde::Serialize;

pub(crate) type Expectations = &'static [(&'static str, &'static str)];

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum Verdict {
    Pass,
    Fail,
}

#[derive(Serialize)]
struct Subcase {
    id: &'static str,
    expected: &'static str,
    observed: String,
    result: Verdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    extension: Option<serde_json::Value>,
    #[serde(skip)]
    recorded: bool,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    id: &'static str,
    result: Verdict,
    error_code: Option<ResultCode>,
    pub(crate) detail: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    subcases: Vec<Subcase>,
}

#[derive(Serialize)]
pub(crate) struct PublicReceipt<'a> {
    id: &'static str,
    result: Verdict,
    error_code: Option<ResultCode>,
    subcases: Vec<PublicSubcase<'a>>,
}

#[derive(Serialize)]
struct PublicSubcase<'a> {
    id: &'static str,
    expected: &'static str,
    observed: Option<&'a str>,
    observation_recorded: bool,
    result: Verdict,
}

fn public_observation(row: &Subcase) -> Option<&str> {
    let observed = row.observed.as_str();
    // Preserve reviewed fixture values and structured mismatches, not arbitrary host
    // diagnostics, path text, extension reports, or an unobserved branch's placeholder.
    (row.recorded
        && (observed == row.expected
            || observed.parse::<i64>().is_ok()
            || matches!(observed, "true" | "false")
            || observed
                .strip_prefix("PKG-")
                .is_some_and(|id| id.len() == 3 && id.bytes().all(|b| b.is_ascii_digit()))))
    .then_some(observed)
}

impl Receipt {
    pub(crate) fn passed(&self) -> bool {
        self.result == Verdict::Pass
    }

    pub(crate) fn public(&self) -> PublicReceipt<'_> {
        PublicReceipt {
            id: self.id,
            result: self.result,
            error_code: self.error_code,
            subcases: self
                .subcases
                .iter()
                .map(|row| PublicSubcase {
                    id: row.id,
                    expected: row.expected,
                    observed: public_observation(row),
                    observation_recorded: row.recorded,
                    result: row.result,
                })
                .collect(),
        }
    }
}

pub(crate) struct Subcases {
    rows: Vec<Subcase>,
    first_error: Option<Failure>,
}

impl Subcases {
    pub(crate) fn new(plan: Expectations) -> Self {
        Self {
            rows: plan
                .iter()
                .map(|&(id, expected)| Subcase {
                    id,
                    expected,
                    observed: String::new(),
                    result: Verdict::Fail,
                    extension: None,
                    recorded: false,
                })
                .collect(),
            first_error: None,
        }
    }

    pub(crate) fn observe(&mut self, id: &str, observed: impl ToString) -> Result<()> {
        self.verify(id, observed, || Ok(()))
    }

    pub(crate) fn verify(
        &mut self,
        id: &str,
        observed: impl ToString,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.verify_record(id, observed, None, validate)
    }

    pub(crate) fn verify_extension(
        &mut self,
        id: &str,
        observed: impl ToString,
        extension: &ExtensionReport,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.verify_record(id, observed, Some(extension), validate)
    }

    fn verify_record(
        &mut self,
        id: &str,
        observed: impl ToString,
        extension: Option<&ExtensionReport>,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let result = (|| {
            let row = self
                .rows
                .iter_mut()
                .find(|row| row.id == id)
                .ok_or_else(|| Failure::new(format_args!("undeclared subcase {id}")))?;
            if row.recorded {
                row.result = Verdict::Fail;
                return Err(Failure::new(format_args!(
                    "subcase {id} was recorded twice"
                )));
            }
            row.recorded = true;
            row.observed = observed.to_string();
            if let Some(extension) = extension {
                row.extension = Some(
                    serde_json::to_value(extension).explain("encoding extension observation")?,
                );
            }
            validate()?;
            if row.expected != row.observed {
                return Err(Failure::new(format_args!(
                    "{id}: expected {:?}, observed {:?}",
                    row.expected, row.observed
                )));
            }
            row.result = Verdict::Pass;
            Ok(())
        })();
        if let Err(error) = &result {
            self.first_error.get_or_insert_with(|| error.clone());
        }
        result
    }

    pub(crate) fn finish(mut self, id: &'static str, outcome: Result<String>) -> Receipt {
        for row in &mut self.rows {
            if !row.recorded {
                row.observed.push_str("not observed");
                self.first_error.get_or_insert_with(|| {
                    Failure::new(format_args!("subcase {} was not observed", row.id))
                });
            }
        }
        let outcome = outcome.and_then(|detail| match self.first_error {
            Some(error) => Err(error),
            None if detail.trim().is_empty() => Err(Failure::new("scenario returned no detail")),
            None => Ok(detail),
        });
        let (result, error_code, detail) = match outcome {
            Ok(detail) => (Verdict::Pass, None, detail),
            Err(error) => {
                let mut detail = format!("Scenario {id} failed: {}", error.detail.trim_end());
                if !detail.ends_with(['.', '!', '?']) {
                    detail.push('.');
                }
                (Verdict::Fail, error.code, detail)
            }
        };
        Receipt {
            id,
            result,
            error_code,
            detail,
            subcases: self.rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_expected_refusal_is_a_passing_observation_not_a_scenario_error() {
        let mut cases = Subcases::new(&[("bootstrap", "2"), ("cleanup", "retired")]);
        cases.observe("bootstrap", 2).unwrap();
        cases.observe("cleanup", "retired").unwrap();
        let row = serde_json::to_value(cases.finish(
            "negotiation",
            Ok("The base host refused the optional tail.".into()),
        ))
        .unwrap();
        assert_eq!(row["result"], "PASS");
        assert!(row["error_code"].is_null());
        assert_eq!(
            row["subcases"][0],
            json!({"id":"bootstrap", "expected":"2", "observed":"2", "result":"PASS"})
        );
    }

    #[test]
    fn a_wrong_observation_or_missing_evidence_cannot_be_hidden_by_overall_success() {
        let mut cases = Subcases::new(&[("first", "0"), ("wrong-code", "2"), ("not-reached", "0")]);
        cases.observe("first", 0).unwrap();
        assert!(cases.observe("wrong-code", 7).is_err());
        let row =
            serde_json::to_value(cases.finish("fixture", Ok("Unconditional success.".into())))
                .unwrap();
        assert_eq!(row["result"], "FAIL");
        assert_eq!(row["subcases"][0]["result"], "PASS");
        assert_eq!(
            row["subcases"][1],
            json!({"id":"wrong-code", "expected":"2", "observed":"7", "result":"FAIL"})
        );
        assert_eq!(
            row["subcases"][2],
            json!({"id":"not-reached", "expected":"0", "observed":"not observed", "result":"FAIL"})
        );
        let missing = Subcases::new(&[("only", "0")]).finish("missing", Ok("Nothing ran.".into()));
        assert!(!missing.passed());
    }

    #[test]
    fn a_matching_number_with_the_wrong_effect_is_still_a_failed_subcase() {
        let mut cases = Subcases::new(&[("refusal", "2")]);
        let error = cases
            .verify("refusal", 2, || {
                Err(Failure {
                    code: Some(4),
                    detail: "A lifecycle callback nevertheless ran.".into(),
                })
            })
            .unwrap_err();
        let row = serde_json::to_value(cases.finish("negotiation", Err(error))).unwrap();
        assert_eq!(row["result"], "FAIL");
        assert_eq!(row["error_code"], 4);
        assert_eq!(row["subcases"][0]["observed"], "2");
        assert_eq!(row["subcases"][0]["result"], "FAIL");
    }

    #[test]
    fn public_failure_keeps_observed_codes_but_not_diagnostic_text() {
        let mut cases = Subcases::new(&[
            ("resolver-refusal", "PKG-009"),
            ("live-refusal", "2"),
            ("load", "retired"),
            ("not-reached", "0"),
        ]);
        cases.observe("resolver-refusal", "PKG-009").unwrap();
        cases.observe("live-refusal", 7).unwrap_err();
        const DIAGNOSTIC: &str = "could not open ../unpublished/fixture.dll";
        cases.observe("load", DIAGNOSTIC).unwrap_err();
        let receipt = cases.finish("fixture", Err(Failure::new(DIAGNOSTIC)));
        let public = serde_json::to_value(receipt.public()).unwrap();
        assert_eq!(public["result"], "FAIL");
        assert_eq!(public["subcases"][0]["observed"], "PKG-009");
        assert_eq!(public["subcases"][1]["observed"], "7");
        assert_eq!(public["subcases"][2]["observation_recorded"], true);
        assert_eq!(public["subcases"][3]["observation_recorded"], false);
        assert!(public.get("detail").is_none());
        assert!(public["subcases"][2]["observed"].is_null());
        assert!(public["subcases"][3]["observed"].is_null());
    }
}
