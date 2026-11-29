use apif_state::{
    AssertionRecord, CapturedExchange, ConfigSummary, TestMeta, TestResult, TestResults,
    TestStatus, TestStepResult,
};
use serde::Serialize;

pub const REPORT_FORMAT: &str = "grpctestify-report";
pub const REPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
pub struct ReportView<'a> {
    pub format: &'static str,
    pub schema_version: u32,
    pub summary: ReportSummary,
    pub tests: Vec<ReportTest<'a>>,
}

#[derive(Serialize)]
pub struct ReportSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub duration_ms: u64,
}

#[derive(Serialize)]
pub struct ReportTest<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub family: &'a str,
    pub outcome: &'static str,
    pub failure_kind: Option<&'static str>,
    pub duration_ms: u64,
    pub call_duration_ms: Option<u64>,
    pub error_message: Option<&'a str>,
    pub metadata: &'a TestMeta,
    pub steps: &'a [TestStepResult],
    pub assertion_diagnostics: &'a [AssertionRecord],
    pub captured_exchange: Option<&'a CapturedExchange>,
    pub retried: bool,
    pub document_durations_ms: &'a [u64],
    pub row_params: &'a [(String, String)],
    pub config_summary: &'a ConfigSummary,
}

impl<'a> ReportView<'a> {
    pub fn from_results(results: &'a TestResults) -> Self {
        Self {
            format: REPORT_FORMAT,
            schema_version: REPORT_SCHEMA_VERSION,
            summary: ReportSummary::from_results(results),
            tests: results
                .all()
                .iter()
                .map(|result| ReportTest::from_result(result, &result.name))
                .collect(),
        }
    }
}

impl ReportSummary {
    pub fn from_results(results: &TestResults) -> Self {
        Self {
            total: results.total(),
            passed: results.passed(),
            failed: results.failed(),
            skipped: results.skipped(),
            duration_ms: results.metrics().total_duration_ms,
        }
    }
}

impl<'a> ReportTest<'a> {
    pub fn from_result(result: &'a TestResult, id: &'a str) -> Self {
        let outcome = match result.status {
            TestStatus::Pass => "passed",
            TestStatus::Fail => "failed",
            TestStatus::Skip => "skipped",
        };
        let assertion_failed = result.assertions.iter().any(|assertion| !assertion.passed);

        Self {
            id,
            name: result.meta.name.as_deref().unwrap_or(&result.name),
            family: &result.family,
            outcome,
            failure_kind: match (result.status, assertion_failed) {
                (TestStatus::Fail, true) => Some("assertion_failure"),
                (TestStatus::Fail, false) => Some("execution_error"),
                _ => None,
            },
            duration_ms: result.duration_ms,
            call_duration_ms: result.call_duration_ms,
            error_message: result.error_message.as_deref(),
            metadata: &result.meta,
            steps: &result.steps,
            assertion_diagnostics: &result.assertions,
            captured_exchange: result.exchange.as_ref(),
            retried: result.retried,
            document_durations_ms: &result.document_durations_ms,
            row_params: &result.row_params,
            config_summary: &result.config_summary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apif_state::{AssertionRecord, CapturedExchange, TestMeta, TestStepResult};
    use std::collections::BTreeMap;

    #[test]
    fn report_view_preserves_test_order_and_failure_categories() {
        let mut results = TestResults::new();
        results.add(
            TestResult::fail("assertion.gctf", "assertion failed".into(), 9, None).with_assertions(
                vec![AssertionRecord {
                    line: 4,
                    expression: ".ok == true".into(),
                    passed: false,
                    elapsed_ms: 2,
                    message: Some("mismatch".into()),
                    endpoint: None,
                    expected: Some("true".into()),
                    actual: Some("false".into()),
                    hint: None,
                }],
            ),
        );
        results.add(TestResult::fail(
            "timeout.gctf",
            "deadline exceeded".into(),
            12,
            None,
        ));
        results.add(TestResult::pass_with_meta(
            "passing.gctf",
            4,
            Some(1),
            TestMeta {
                name: Some("display name".into()),
                ..Default::default()
            },
        ));

        let view = ReportView::from_results(&results);

        assert_eq!(view.summary.total, 3);
        assert_eq!(
            view.tests.iter().map(|test| test.id).collect::<Vec<_>>(),
            ["assertion.gctf", "timeout.gctf", "passing.gctf"]
        );
        assert_eq!(view.tests[0].failure_kind, Some("assertion_failure"));
        assert_eq!(view.tests[1].failure_kind, Some("execution_error"));
        assert_eq!(view.tests[2].name, "display name");
        assert_eq!(view.tests[2].failure_kind, None);
        assert_eq!(
            serde_json::to_vec(&view).unwrap(),
            serde_json::to_vec(&ReportView::from_results(&results)).unwrap()
        );
    }

    #[test]
    fn report_view_maps_optional_details_without_fabricating_values() {
        let mut results = TestResults::new();
        results.add(
            TestResult::pass_with_meta(
                "rich.gctf",
                14,
                Some(8),
                TestMeta {
                    name: Some("rich test".into()),
                    tags: vec!["smoke".into()],
                    ..Default::default()
                },
            )
            .with_steps(vec![TestStepResult {
                address: Some("127.0.0.1:4770".into()),
                duration_ms: 8,
                passed: true,
            }])
            .with_assertions(vec![AssertionRecord {
                line: 6,
                expression: ".ok == true".into(),
                passed: true,
                elapsed_ms: 1,
                message: None,
                endpoint: None,
                expected: Some("true".into()),
                actual: Some("true".into()),
                hint: None,
            }])
            .with_exchange(Some(CapturedExchange {
                headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
                trailers: BTreeMap::new(),
                response: vec![serde_json::json!({"ok": true})],
                truncated: false,
            })),
        );

        let view = ReportView::from_results(&results);
        let test = serde_json::to_value(&view.tests[0]).unwrap();

        assert_eq!(test["id"], "rich.gctf");
        assert_eq!(test["name"], "rich test");
        assert_eq!(test["metadata"]["tags"], serde_json::json!(["smoke"]));
        assert_eq!(test["steps"][0]["passed"], true);
        assert_eq!(test["assertion_diagnostics"][0]["line"], 6);
        assert_eq!(test["captured_exchange"]["response"][0]["ok"], true);
        assert_eq!(test["failure_kind"], serde_json::Value::Null);
    }
}
