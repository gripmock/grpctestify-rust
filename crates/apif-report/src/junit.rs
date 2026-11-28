use super::Reporter;
use crate::{ReportTest, ReportView};
use anyhow::{Context, Result};
use apif_state::TestResults;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

struct TestCaseBuilder {
    name: String,
    classname: String,
    duration_ms: u64,
    status: &'static str,
    error_message: Option<String>,
    failure_body: Option<String>,
    system_out: Option<String>,
    is_execution_error: bool,
    tags: Vec<String>,
    extra_properties: Vec<(String, String)>,
}

impl TestCaseBuilder {
    fn to_xml(&self) -> String {
        let escaped_name = escape_xml(&self.name);
        let escaped_classname = escape_xml(&self.classname);
        let duration = self.duration_ms as f64 / 1000.0;

        let mut xml = format!(
            "    <testcase name=\"{}\" classname=\"{}\" time=\"{:.3}\"",
            escaped_name, escaped_classname, duration
        );

        if self.tags.is_empty() && self.extra_properties.is_empty() {
            xml.push_str(">\n");
        } else {
            xml.push_str(">\n      <properties>\n");
            for tag in &self.tags {
                xml.push_str(&format!(
                    "        <property name=\"tag\" value=\"{}\"/>\n",
                    escape_xml(tag)
                ));
            }
            for (key, value) in &self.extra_properties {
                xml.push_str(&format!(
                    "        <property name=\"{}\" value=\"{}\"/>\n",
                    escape_xml(key),
                    escape_xml(value)
                ));
            }
            xml.push_str("      </properties>\n");
        }

        match self.status {
            "failed" if self.is_execution_error => {
                let msg = self.error_message.as_deref().unwrap_or("Test errored");
                xml.push_str(&format!(
                    "      <error message=\"{}\" type=\"ExecutionError\">{}</error>\n",
                    escape_xml(msg),
                    escape_xml(msg)
                ));
            }
            "failed" => {
                let msg = self.error_message.as_deref().unwrap_or("Test failed");
                let body = self.failure_body.as_deref().unwrap_or(msg);
                xml.push_str(&format!(
                    "      <failure message=\"{}\" type=\"AssertionError\">{}</failure>\n",
                    escape_xml(msg),
                    escape_xml(body)
                ));
            }
            "skipped" => {
                let msg = self.error_message.as_deref().unwrap_or("Test skipped");
                xml.push_str(&format!(
                    "      <skipped message=\"{}\" />\n",
                    escape_xml(msg)
                ));
            }
            "passed" => {}
            _ => unreachable!(),
        }

        if let Some(out) = &self.system_out {
            xml.push_str(&format!(
                "      <system-out>{}</system-out>\n",
                escape_xml(out)
            ));
        }

        xml.push_str("    </testcase>\n");
        xml
    }
}

fn build_system_out(result: &ReportTest<'_>) -> Option<String> {
    let ex = result.captured_exchange?;
    let mut out = String::from("=== Captured exchange ===");
    if !ex.headers.is_empty() {
        out.push_str("\nheaders:");
        for (k, v) in &ex.headers {
            out.push_str(&format!("\n  {k}: {v}"));
        }
    }
    if !ex.trailers.is_empty() {
        out.push_str("\ntrailers:");
        for (k, v) in &ex.trailers {
            out.push_str(&format!("\n  {k}: {v}"));
        }
    }
    if !ex.response.is_empty() {
        out.push_str("\nresponse:");
        for msg in &ex.response {
            out.push('\n');
            out.push_str(&serde_json::to_string_pretty(msg).unwrap_or_else(|_| msg.to_string()));
        }
    }
    if ex.truncated {
        out.push_str("\n(response truncated)");
    }
    Some(out)
}

fn build_failure_body(result: &ReportTest<'_>) -> Option<String> {
    let failed: Vec<_> = result
        .assertion_diagnostics
        .iter()
        .filter(|a| !a.passed)
        .collect();
    if failed.is_empty() {
        return None;
    }
    let mut body = String::new();
    if let Some(msg) = &result.error_message {
        body.push_str(msg);
        body.push('\n');
    }
    for a in failed {
        body.push_str(&format!("\n  line {}: {}", a.line, a.expression));
        match (&a.expected, &a.actual) {
            (Some(e), Some(ac)) => {
                body.push_str(&format!("\n    expected: {e}\n    actual:   {ac}"));
            }
            _ => {
                if let Some(m) = &a.message {
                    body.push_str(&format!("\n    {m}"));
                }
            }
        }
    }
    Some(body)
}

fn is_execution_error(result: &ReportTest<'_>) -> bool {
    result.failure_kind == Some("execution_error")
}

pub struct JunitReporter {
    output_path: PathBuf,
}

impl JunitReporter {
    pub fn new(output_path: PathBuf) -> Self {
        Self { output_path }
    }
}

impl Reporter for JunitReporter {
    fn on_suite_end(&self, results: &TestResults) -> Result<()> {
        let report = ReportView::from_results(results);
        let duration = report.summary.duration_ms as f64 / 1000.0;
        let total = report.summary.total;
        let skipped = report.summary.skipped;

        let (failures, errors): (usize, usize) = report
            .tests
            .iter()
            .filter(|test| test.outcome == "failed")
            .fold((0, 0), |(f, e), test| {
                if is_execution_error(test) {
                    (f, e + 1)
                } else {
                    (f + 1, e)
                }
            });

        let mut xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <testsuites name=\"grpctestify\" time=\"{:.3}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\">\n\
             <testsuite name=\"e2e\" time=\"{:.3}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\">\n",
            duration, total, failures, errors, skipped, duration, total, failures, errors, skipped
        );

        for test in &report.tests {
            let classname = std::path::Path::new(test.id)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "unknown".to_string());

            let mut extra_properties = Vec::new();
            extra_properties.push(("test_id".to_string(), test.id.to_string()));
            extra_properties.push(("family".to_string(), test.family.to_string()));
            if let Some(owner) = &test.metadata.owner {
                extra_properties.push(("owner".to_string(), owner.clone()));
            }
            if let Some(summary) = &test.metadata.summary {
                extra_properties.push(("summary".to_string(), summary.clone()));
            }
            for link in &test.metadata.links {
                extra_properties.push(("link".to_string(), link.clone()));
            }
            if let Some(failure_kind) = test.failure_kind {
                extra_properties.push(("failure_kind".to_string(), failure_kind.to_string()));
            }
            for (index, step) in test.steps.iter().enumerate() {
                let prefix = format!("step.{}", index + 1);
                extra_properties.push((format!("{prefix}.passed"), step.passed.to_string()));
                extra_properties.push((
                    format!("{prefix}.duration_ms"),
                    step.duration_ms.to_string(),
                ));
                if let Some(address) = &step.address {
                    extra_properties.push((format!("{prefix}.address"), address.clone()));
                }
            }
            for (index, assertion) in test.assertion_diagnostics.iter().enumerate() {
                let prefix = format!("assertion.{}", index + 1);
                extra_properties.push((format!("{prefix}.line"), assertion.line.to_string()));
                extra_properties
                    .push((format!("{prefix}.expression"), assertion.expression.clone()));
                extra_properties.push((format!("{prefix}.passed"), assertion.passed.to_string()));
                extra_properties.push((
                    format!("{prefix}.elapsed_ms"),
                    assertion.elapsed_ms.to_string(),
                ));
                for (field, value) in [
                    ("expected", assertion.expected.as_ref()),
                    ("actual", assertion.actual.as_ref()),
                    ("message", assertion.message.as_ref()),
                    ("endpoint", assertion.endpoint.as_ref()),
                    ("hint", assertion.hint.as_ref()),
                ] {
                    if let Some(value) = value {
                        extra_properties.push((format!("{prefix}.{field}"), value.clone()));
                    }
                }
            }
            if test.retried {
                extra_properties.push(("retried".to_string(), "true".to_string()));
            }

            let tc = TestCaseBuilder {
                name: test.name.to_string(),
                classname,
                duration_ms: test.duration_ms,
                status: test.outcome,
                error_message: test.error_message.map(str::to_string),
                failure_body: build_failure_body(test),
                system_out: build_system_out(test),
                is_execution_error: is_execution_error(test),
                tags: test.metadata.tags.clone(),
                extra_properties,
            };
            xml.push_str(&tc.to_xml());
        }

        xml.push_str("  </testsuite>\n</testsuites>\n");

        let mut file = File::create(&self.output_path).with_context(|| {
            format!(
                "Failed to create JUnit report file: {}",
                self.output_path.display()
            )
        })?;
        file.write_all(xml.as_bytes())
            .context("Failed to write JUnit XML content")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junit_reporter_new() {
        let reporter = JunitReporter::new(PathBuf::from("test.xml"));
        assert_eq!(reporter.output_path.to_str(), Some("test.xml"));
    }

    #[test]
    fn test_escape_xml() {
        assert_eq!(escape_xml("a&b"), "a&amp;b");
        assert_eq!(escape_xml("a<b"), "a&lt;b");
        assert_eq!(escape_xml("a>b"), "a&gt;b");
        assert_eq!(escape_xml("a\"b"), "a&quot;b");
        assert_eq!(escape_xml("a'b"), "a&apos;b");
        assert_eq!(escape_xml("plain"), "plain");
    }

    #[test]
    fn escape_xml_strips_invalid_control_chars() {
        let input = "a\u{0}b\u{8}c\u{b}d\u{c}e\u{1f}f";
        assert_eq!(escape_xml(input), "abcdef");
        assert_eq!(escape_xml("a\tb\nc\rd"), "a\tb\nc\rd");
    }

    #[test]
    fn junit_failure_with_control_chars_is_well_formed() {
        let tc = TestCaseBuilder {
            name: "ctrl".into(),
            classname: "suite".into(),
            duration_ms: 10,
            status: "failed",
            error_message: Some("boom\u{0}\u{1b}[31mred\u{7}".into()),
            failure_body: None,
            system_out: None,
            is_execution_error: false,
            tags: vec![],
            extra_properties: vec![],
        };
        let xml = tc.to_xml();
        assert!(
            !xml.chars()
                .any(|c| (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r'))
        );
        assert!(xml.contains("boom"));
    }

    #[test]
    fn case_builder_to_xml_pass() {
        let tc = TestCaseBuilder {
            name: "test1".into(),
            classname: "suite".into(),
            duration_ms: 100,
            status: "passed",
            error_message: None,
            failure_body: None,
            system_out: None,
            is_execution_error: false,
            tags: vec![],
            extra_properties: vec![],
        };
        let xml = tc.to_xml();
        assert!(xml.contains("testcase"), "xml: {}", xml);
        assert!(
            !xml.contains("failure"),
            "pass should not have failure: {}",
            xml
        );
        assert!(
            !xml.contains("skipped"),
            "pass should not have skipped: {}",
            xml
        );
        assert!(xml.contains("0.100"), "xml: {}", xml);
    }

    #[test]
    fn case_builder_to_xml_fail() {
        let tc = TestCaseBuilder {
            name: "test2".into(),
            classname: "suite".into(),
            duration_ms: 200,
            status: "failed",
            error_message: Some("assertion failed".into()),
            failure_body: None,
            system_out: None,
            is_execution_error: false,
            tags: vec![],
            extra_properties: vec![],
        };
        let xml = tc.to_xml();
        assert!(xml.contains("failure"));
        assert!(xml.contains("assertion failed"));
    }

    #[test]
    fn case_builder_to_xml_skip() {
        let tc = TestCaseBuilder {
            name: "test3".into(),
            classname: "suite".into(),
            duration_ms: 50,
            status: "skipped",
            error_message: Some("not ready".into()),
            failure_body: None,
            system_out: None,
            is_execution_error: false,
            tags: vec![],
            extra_properties: vec![],
        };
        let xml = tc.to_xml();
        assert!(xml.contains("skipped"));
    }

    #[test]
    fn case_builder_with_tags() {
        let tc = TestCaseBuilder {
            name: "test".into(),
            classname: "suite".into(),
            duration_ms: 100,
            status: "passed",
            error_message: None,
            failure_body: None,
            system_out: None,
            is_execution_error: false,
            tags: vec!["api".into(), "smoke".into()],
            extra_properties: vec![("env".into(), "prod".into())],
        };
        let xml = tc.to_xml();
        assert!(xml.contains("properties"));
        assert!(xml.contains("api"));
        assert!(xml.contains("env"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn junit_reporter_lifecycle() {
        use crate::Reporter;
        use apif_state::TestResult;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_junit_output.xml");
        let reporter = JunitReporter::new(path.clone());
        let mut results = TestResults::new();
        results.add(TestResult::pass("test.gctf", 100, None));
        assert!(reporter.on_suite_end(&results).is_ok());
        assert!(path.exists());
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn junit_failure_body_and_meta_properties() {
        use crate::Reporter;
        use apif_state::{AssertionRecord, TestMeta, TestResult};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_junit_detail.xml");
        let reporter = JunitReporter::new(path.clone());
        let mut results = TestResults::new();
        let mut r = TestResult::fail("t.gctf", "1 assertion failed".into(), 10, None)
            .with_assertions(vec![AssertionRecord {
                line: 7,
                expression: ".status == active".into(),
                passed: false,
                elapsed_ms: 1,
                message: Some("mismatch".into()),
                endpoint: None,
                expected: Some("active".into()),
                actual: Some("pending".into()),
                hint: None,
            }])
            .with_steps(vec![apif_state::TestStepResult {
                address: Some("127.0.0.1:4770".into()),
                duration_ms: 8,
                passed: false,
            }]);
        r.meta = TestMeta {
            owner: Some("team-a".into()),
            summary: Some("checks status".into()),
            links: vec!["http://x".into()],
            ..Default::default()
        };
        results.add(r);
        reporter.on_suite_end(&results).unwrap();

        let xml = std::fs::read_to_string(&path).unwrap();
        assert!(xml.contains("expected: active"), "failure body diff: {xml}");
        assert!(
            xml.contains("actual:   pending"),
            "failure body diff: {xml}"
        );
        assert!(xml.contains("line 7:"), "failure body line: {xml}");
        assert!(
            xml.contains("name=\"owner\" value=\"team-a\""),
            "owner prop: {xml}"
        );
        assert!(xml.contains("name=\"summary\""), "summary prop: {xml}");
        assert!(
            xml.contains("name=\"link\" value=\"http://x\""),
            "link prop: {xml}"
        );
        assert!(
            xml.contains("name=\"step.1.address\" value=\"127.0.0.1:4770\""),
            "step address: {xml}"
        );
        assert!(
            xml.contains("name=\"step.1.passed\" value=\"false\""),
            "step outcome: {xml}"
        );
        assert!(
            xml.contains("name=\"assertion.1.expected\" value=\"active\""),
            "assertion property: {xml}"
        );
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn junit_splits_errors_from_assertion_failures() {
        use crate::Reporter;
        use apif_state::{AssertionRecord, TestResult};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_junit_errors_vs_failures.xml");
        let reporter = JunitReporter::new(path.clone());
        let mut results = TestResults::new();

        results.add(TestResult::fail(
            "conn.gctf",
            "connection refused".into(),
            5,
            None,
        ));
        results.add(
            TestResult::fail("assert.gctf", "1 assertion failed".into(), 5, None).with_assertions(
                vec![AssertionRecord {
                    line: 3,
                    expression: ".ok == true".into(),
                    passed: false,
                    elapsed_ms: 1,
                    message: None,
                    endpoint: None,
                    expected: Some("true".into()),
                    actual: Some("false".into()),
                    hint: None,
                }],
            ),
        );

        reporter.on_suite_end(&results).unwrap();
        let xml = std::fs::read_to_string(&path).unwrap();

        assert!(
            xml.contains("tests=\"2\" failures=\"1\" errors=\"1\""),
            "suite header must split failures/errors: {xml}"
        );
        assert!(
            xml.contains("<error message=\"connection refused\""),
            "connection failure must be <error>: {xml}"
        );
        assert!(
            xml.contains("<failure message=\"1 assertion failed\""),
            "assertion failure must be <failure>: {xml}"
        );
        assert!(xml.contains("failure_kind\" value=\"execution_error\""));
        assert!(xml.contains("failure_kind\" value=\"assertion_failure\""));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn junit_system_out_from_exchange() {
        use crate::Reporter;
        use apif_state::{CapturedExchange, TestResult};
        use std::collections::BTreeMap;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_junit_sysout.xml");
        let reporter = JunitReporter::new(path.clone());
        let mut results = TestResults::new();
        let ex = CapturedExchange {
            headers: BTreeMap::from([("content-type".to_string(), "application/grpc".to_string())]),
            trailers: BTreeMap::new(),
            response: vec![serde_json::json!({"id": 1})],
            truncated: false,
        };
        results.add(TestResult::pass("t.gctf", 5, None).with_exchange(Some(ex)));
        reporter.on_suite_end(&results).unwrap();

        let xml = std::fs::read_to_string(&path).unwrap();
        assert!(xml.contains("<system-out>"), "system-out element: {xml}");
        assert!(xml.contains("Captured exchange"), "exchange body: {xml}");
        assert!(xml.contains("content-type"), "header in body: {xml}");
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn junit_reporter_with_failure() {
        use crate::Reporter;
        use apif_state::TestResult;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_junit_fail.xml");
        let reporter = JunitReporter::new(path.clone());
        let mut results = TestResults::new();
        results.add(TestResult::fail("test.gctf", "error msg".into(), 100, None));
        assert!(reporter.on_suite_end(&results).is_ok());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("failure"));
        assert!(content.contains("error msg"));
    }
}
