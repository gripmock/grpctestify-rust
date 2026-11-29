use anyhow::Result;
use apif_state::{TestResult, TestResults};
use serde_json::json;
use std::io::{self, Write};
use std::sync::Once;

use super::{REPORT_FORMAT, REPORT_SCHEMA_VERSION, ReportSummary, ReportTest, Reporter};

pub struct StreamingJsonReporter {
    suite_started: Once,
    test_count: usize,
    #[cfg(test)]
    captured: std::sync::Mutex<Vec<String>>,
}

impl StreamingJsonReporter {
    pub fn new(test_count: usize) -> Self {
        Self {
            suite_started: Once::new(),
            test_count,
            #[cfg(test)]
            captured: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn ensure_suite_started(&self) {
        self.suite_started.call_once(|| {
            self.emit(&json!({
                "format": REPORT_FORMAT,
                "schema_version": REPORT_SCHEMA_VERSION,
                "event": "suite_start",
                "test_count": self.test_count,
                "timestamp": apif_cfg_runtime::now_rfc3339(),
            }));
        });
    }

    fn emit(&self, event: &serde_json::Value) {
        match serde_json::to_string(event) {
            Ok(s) => self.write_line(&s),
            Err(e) => {
                tracing::warn!("Failed to serialize streaming event: {e}");
            }
        }
    }

    fn write_line(&self, s: &str) {
        #[cfg(test)]
        if let Ok(mut cap) = self.captured.lock() {
            cap.push(s.to_string());
        }
        let mut stdout = io::stdout().lock();
        if let Err(e) = writeln!(stdout, "{}", s) {
            tracing::warn!("Failed to write streaming JSON to stdout: {e}");
        }
        if let Err(e) = stdout.flush() {
            tracing::warn!("Failed to flush stdout: {e}");
        }
    }
}

impl Reporter for StreamingJsonReporter {
    fn on_test_start(&self, test_name: &str) {
        self.ensure_suite_started();

        self.emit(&json!({
            "format": REPORT_FORMAT,
            "schema_version": REPORT_SCHEMA_VERSION,
            "event": "test_start",
            "test_id": test_name,
            "timestamp": apif_cfg_runtime::now_rfc3339()
        }));
    }

    fn on_test_end(&self, test_name: &str, result: &TestResult) {
        let report_test = ReportTest::from_result(result, test_name);
        let event_type = match report_test.outcome {
            "passed" => "test_pass",
            "failed" => "test_fail",
            "skipped" => "test_skip",
            _ => unreachable!(),
        };

        self.emit(&json!({
            "format": REPORT_FORMAT,
            "schema_version": REPORT_SCHEMA_VERSION,
            "event": event_type,
            "test_id": test_name,
            "test": report_test,
            "timestamp": apif_cfg_runtime::now_rfc3339()
        }));
    }

    fn on_suite_end(&self, results: &TestResults) -> Result<()> {
        self.emit(&json!({
            "format": REPORT_FORMAT,
            "schema_version": REPORT_SCHEMA_VERSION,
            "event": "suite_end",
            "summary": ReportSummary::from_results(results),
            "timestamp": apif_cfg_runtime::now_rfc3339()
        }));

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reporter;
    use apif_state::TestResult;

    #[test]
    fn streaming_reporter_new() {
        let reporter = StreamingJsonReporter::new(5);
        assert_eq!(reporter.test_count, 5);
        assert!(!reporter.suite_started.is_completed());
    }

    #[test]
    fn streaming_reporter_lifecycle() {
        let reporter = StreamingJsonReporter::new(2);
        reporter.on_test_start("test1");
        reporter.on_test_start("test2");

        let result = TestResult::pass("test1.gctf", 100, Some(50));
        reporter.on_test_end("test1", &result);

        let result = TestResult::fail("test2.gctf", "error".to_string(), 200, Some(100));
        reporter.on_test_end("test2", &result);

        let results = TestResults::new();
        let r = reporter.on_suite_end(&results);
        r.expect("on_suite_end must succeed");
    }

    #[test]
    fn streaming_reporter_on_test_end_with_error_message() {
        let reporter = StreamingJsonReporter::new(1);
        reporter.on_test_start("test");

        let result = TestResult::fail("test.gctf", "something broke".into(), 150, None);
        reporter.on_test_end("test", &result);

        let results = TestResults::new();
        assert!(reporter.on_suite_end(&results).is_ok());
    }

    #[test]
    fn streaming_test_end_includes_assertion_outcomes() {
        use apif_state::AssertionRecord;
        let reporter = StreamingJsonReporter::new(1);
        let result = TestResult::fail("t.gctf", "1 assertion failed".into(), 5, None)
            .with_assertions(vec![AssertionRecord {
                line: 4,
                expression: ".ok == true".into(),
                passed: false,
                elapsed_ms: 1,
                message: Some("mismatch".into()),
                endpoint: None,
                expected: Some("true".into()),
                actual: Some("false".into()),
                hint: None,
            }]);
        reporter.on_test_end("t", &result);

        let cap = reporter.captured.lock().unwrap();
        let line = cap
            .iter()
            .find(|l| l.contains("test_fail"))
            .expect("test_fail event");
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        let assertions = event["test"]["assertion_diagnostics"]
            .as_array()
            .expect("assertions array");
        assert_eq!(assertions.len(), 1);
        assert_eq!(assertions[0]["line"], 4);
        assert_eq!(assertions[0]["passed"], false);
        assert_eq!(assertions[0]["expected"], "true");
        assert_eq!(assertions[0]["actual"], "false");
    }

    #[test]
    fn streaming_test_end_includes_step_verdicts_and_addresses() {
        let reporter = StreamingJsonReporter::new(1);
        let result = TestResult::pass("checkout.apif", 20, None).with_steps(vec![
            apif_state::TestStepResult {
                address: Some("https://api.example.test".into()),
                duration_ms: 20,
                passed: true,
            },
        ]);
        reporter.on_test_end("checkout", &result);

        let cap = reporter.captured.lock().unwrap();
        let line = cap.iter().find(|line| line.contains("test_pass")).unwrap();
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(event["test"]["steps"][0]["passed"], true);
        assert_eq!(
            event["test"]["steps"][0]["address"],
            "https://api.example.test"
        );
        assert_eq!(event["test"]["steps"][0]["duration_ms"], 20);
    }

    #[test]
    fn streaming_test_end_omits_assertions_when_none_recorded() {
        let reporter = StreamingJsonReporter::new(1);
        let result = TestResult::pass("t.gctf", 5, None);
        reporter.on_test_end("t", &result);

        let cap = reporter.captured.lock().unwrap();
        let line = cap
            .iter()
            .find(|l| l.contains("test_pass"))
            .expect("test_pass event");
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(event["test"].get("assertion_diagnostics").is_some());
        assert_eq!(
            event["test"]["assertion_diagnostics"],
            serde_json::json!([])
        );
    }

    #[test]
    fn streaming_events_identify_the_schema_and_share_test_semantics() {
        let reporter = StreamingJsonReporter::new(1);
        reporter.on_test_start("broken.gctf");
        let result = TestResult::fail("broken.gctf", "deadline exceeded".into(), 12, None);
        reporter.on_test_end("broken.gctf", &result);
        let mut results = TestResults::new();
        results.add(result);
        reporter.on_suite_end(&results).unwrap();

        let captured = reporter.captured.lock().unwrap();
        let events: Vec<serde_json::Value> = captured
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(events.iter().all(|event| {
            event["format"] == crate::REPORT_FORMAT
                && event["schema_version"] == crate::REPORT_SCHEMA_VERSION
        }));
        let start = events
            .iter()
            .find(|event| event["event"] == "test_start")
            .unwrap();
        let end = events
            .iter()
            .find(|event| event["event"] == "test_fail")
            .unwrap();
        assert_eq!(start["test_id"], end["test"]["id"]);
        assert_eq!(end["test"]["outcome"], "failed");
        assert_eq!(end["test"]["failure_kind"], "execution_error");
        assert_eq!(end["test"]["duration_ms"], 12);
        let suite = events
            .iter()
            .find(|event| event["event"] == "suite_end")
            .unwrap();
        assert_eq!(suite["summary"]["total"], 1);
    }

    #[test]
    fn streaming_reporter_suite_start_once() {
        let reporter = StreamingJsonReporter::new(1);
        reporter.on_test_start("t1");
        assert!(reporter.suite_started.is_completed());
        reporter.on_test_start("t2");
        let cap = reporter.captured.lock().unwrap();
        assert_eq!(
            cap.iter().filter(|l| l.contains("suite_start")).count(),
            1,
            "suite_start must be emitted exactly once: {cap:?}"
        );
    }

    #[test]
    fn streaming_suite_start_precedes_test_start_under_parallelism() {
        use std::sync::Arc;
        let reporter = Arc::new(StreamingJsonReporter::new(16));
        let mut handles = Vec::new();
        for i in 0..16 {
            let r = Arc::clone(&reporter);
            handles.push(std::thread::spawn(move || {
                r.on_test_start(&format!("test{i}"));
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let cap = reporter.captured.lock().unwrap();
        assert_eq!(
            cap.iter().filter(|l| l.contains("suite_start")).count(),
            1,
            "suite_start must be emitted exactly once: {cap:?}"
        );
        let suite_pos = cap.iter().position(|l| l.contains("suite_start")).unwrap();
        let first_test_pos = cap.iter().position(|l| l.contains("test_start")).unwrap();
        assert!(
            suite_pos < first_test_pos,
            "suite_start must precede every test_start: {cap:?}"
        );
    }
}
