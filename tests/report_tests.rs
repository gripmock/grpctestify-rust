#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
// Tests for report generators - public API only

use grpctestify::report::ConsoleMode;
use grpctestify::report::{Reporter, console::ConsoleReporter, json::JsonReporter};
use grpctestify::state::{ConfigSummary, TestMeta, TestResult, TestResults, TestStatus};

#[test]
fn progress_mode_from_str_dots() {
    let mode = ConsoleMode::Dots;
    assert!(matches!(mode, ConsoleMode::Dots));
}

#[test]
fn progress_mode_debug() {
    // Arrange
    let mode = ConsoleMode::Dots;

    // Act
    let debug_str = format!("{:?}", mode);

    // Assert
    assert!(debug_str.contains("Dots"));
}

#[test]
fn progress_mode_clone() {
    let mode = ConsoleMode::Dots;
    let mode_clone = mode;
    assert!(matches!(mode_clone, ConsoleMode::Dots));
}

#[test]
fn junit_reporter_on_suite_end() {
    // Arrange
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("junit.xml");
    let reporter = grpctestify::report::junit::JunitReporter::new(path.clone());
    let results = grpctestify::state::TestResults::new();

    // Act
    let result = reporter.on_suite_end(&results);

    // Assert
    result.expect("JUnit reporter on_suite_end must succeed");
    assert!(path.exists());

    // Verify XML content
    let content = std::fs::read_to_string(&path).expect("Failed to read JUnit file");
    assert!(content.contains("<?xml version=\"1.0\""));
    assert!(content.contains("<testsuites"));
    assert!(content.contains("</testsuites>"));
}

#[test]
fn junit_reporter_xml_escaping() {
    // Arrange
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("junit.xml");
    let reporter = grpctestify::report::junit::JunitReporter::new(path.clone());

    // Create results with special characters in error message
    let mut results = grpctestify::state::TestResults::new();
    let fail_result = grpctestify::state::TestResult::fail(
        "test_special.gctf",
        "Error with <special> & \"chars\"".to_string(),
        100,
        None,
    );
    results.add(fail_result);

    // Act
    let result = reporter.on_suite_end(&results);

    // Assert
    result.expect("JUnit reporter on_suite_end must succeed");
    let content = std::fs::read_to_string(&path).expect("Failed to read JUnit file");

    // Verify XML escaping
    assert!(content.contains("&lt;"));
    assert!(content.contains("&gt;"));
    assert!(content.contains("&amp;"));
    assert!(content.contains("&quot;"));
}

#[test]
fn junit_reporter_skipped_test() {
    // Arrange
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("junit.xml");
    let reporter = grpctestify::report::junit::JunitReporter::new(path.clone());

    // Create results with skipped test
    let mut results = grpctestify::state::TestResults::new();
    let skip_result = grpctestify::state::TestResult {
        name: "test_skip.gctf".to_string(),
        family: "gctf".to_string(),
        status: grpctestify::state::TestStatus::Skip,
        duration_ms: 0,
        call_duration_ms: None,
        error_message: Some("Skipped due to condition".to_string()),
        execution_time: time::OffsetDateTime::now_utc().unix_timestamp(),
        meta: grpctestify::state::TestMeta::default(),
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    };
    results.add(skip_result);

    // Act
    let result = reporter.on_suite_end(&results);

    // Assert
    result.expect("JUnit reporter on_suite_end must succeed");
    let content = std::fs::read_to_string(&path).expect("Failed to read JUnit file");
    assert!(content.contains("<skipped"));
}

#[test]
fn json_reporter_on_suite_end() {
    // Arrange
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("results.json");
    let reporter = JsonReporter::new(path.clone());

    let mut results = TestResults::new();
    let pass_result = TestResult {
        name: "test_pass.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Pass,
        duration_ms: 50,
        call_duration_ms: Some(30),
        error_message: None,
        execution_time: time::OffsetDateTime::now_utc().unix_timestamp(),
        meta: TestMeta::default(),
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    };
    results.add(pass_result);

    // Act
    let result = reporter.on_suite_end(&results);

    // Assert
    result.expect("JSON reporter on_suite_end must succeed");
    assert!(path.exists());

    let content = std::fs::read_to_string(&path).expect("Failed to read JSON file");
    let json: serde_json::Value = serde_json::from_str(&content).expect("Invalid JSON");

    // Verify structure
    assert!(json.get("summary").is_some());
    assert!(json.get("report_context").is_some());
    /* A report names the tool someone installed, not the crate that formats
    it: `apif` is a crate in this workspace and not a thing anyone can run. */
    assert_eq!(json["report_context"]["tool"], "grpctestify");
    assert_eq!(json["summary"]["total"], 1);
    assert_eq!(json["summary"]["passed"], 1);
}

#[test]
fn json_reporter_with_failure() {
    // Arrange
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("results.json");
    let reporter = JsonReporter::new(path.clone());

    let mut results = TestResults::new();
    let fail_result = TestResult::fail(
        "test_fail.gctf",
        "Assertion mismatch".to_string(),
        100,
        Some(50),
    );
    results.add(fail_result);

    // Act
    let result = reporter.on_suite_end(&results);

    // Assert
    result.expect("JSON reporter on_suite_end must succeed");
    let content = std::fs::read_to_string(&path).expect("Failed to read JSON file");
    let json: serde_json::Value = serde_json::from_str(&content).expect("Invalid JSON");

    assert_eq!(json["summary"]["failed"], 1);
}

#[test]
fn json_reporter_round_trip() {
    // Arrange
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("roundtrip.json");
    let reporter = JsonReporter::new(path.clone());

    let mut results = TestResults::new();
    results.add(TestResult {
        name: "test_a.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Pass,
        duration_ms: 10,
        call_duration_ms: Some(5),
        error_message: None,
        execution_time: 1700000000,
        meta: TestMeta::default(),
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    });
    results.add(TestResult {
        name: "test_b.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Fail,
        duration_ms: 200,
        call_duration_ms: Some(150),
        error_message: Some("Expected 200, got 500".to_string()),
        execution_time: 1700000001,
        meta: TestMeta::default(),
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    });

    // Act
    let _ = reporter.on_suite_end(&results);

    // Assert: Read back and verify key fields
    let content = std::fs::read_to_string(&path).expect("Failed to read JSON file");
    assert!(content.contains("test_a.gctf"));
    assert!(content.contains("test_b.gctf"));
    assert!(content.contains("Expected 200, got 500"));
}

#[test]
fn console_reporter_verbose_mode() {
    // Arrange
    let env_info = grpctestify::report::console::EnvironmentInfo {
        address: "localhost:50051".to_string(),
        parallel_jobs: 1,
        sort_mode: "name".to_string(),
        dry_run: false,
        warnings: Vec::new(),
    };
    let reporter = ConsoleReporter::new(ConsoleMode::Verbose, 1, env_info);

    // Act & Assert: Should not panic
    reporter.on_test_start("test_verbose.gctf");
    let result = TestResult {
        name: "test_verbose.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Pass,
        duration_ms: 10,
        call_duration_ms: None,
        error_message: None,
        execution_time: time::OffsetDateTime::now_utc().unix_timestamp(),
        meta: TestMeta::default(),
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    };
    reporter.on_test_end("test_verbose.gctf", &result);
}

#[test]
fn console_reporter_dots_mode() {
    // Arrange
    let env_info = grpctestify::report::console::EnvironmentInfo {
        address: "localhost:50051".to_string(),
        parallel_jobs: 2,
        sort_mode: "name".to_string(),
        dry_run: false,
        warnings: Vec::new(),
    };
    let reporter = ConsoleReporter::new(ConsoleMode::Dots, 2, env_info);

    // Act: Emit dots
    let pass1 = TestResult {
        name: "test1.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Pass,
        duration_ms: 10,
        call_duration_ms: None,
        error_message: None,
        execution_time: time::OffsetDateTime::now_utc().unix_timestamp(),
        meta: TestMeta::default(),
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    };
    let fail1 = TestResult::fail("test2.gctf", "error".to_string(), 20, None);
    reporter.on_test_end("test1.gctf", &pass1);
    reporter.on_test_end("test2.gctf", &fail1);
}

#[test]
fn console_reporter_print_summary() {
    // Arrange
    let env_info = grpctestify::report::console::EnvironmentInfo {
        address: "localhost:50051".to_string(),
        parallel_jobs: 1,
        sort_mode: "name".to_string(),
        dry_run: true,
        warnings: Vec::new(),
    };
    let reporter = ConsoleReporter::new(ConsoleMode::Verbose, 3, env_info);

    let out = reporter.render_summary(
        3,
        2,
        1,
        0,
        150,
        &["test_fail.gctf (20ms)\n      Error: assertion failed".to_string()],
        &grpctestify::state::ExecutionMetrics::default(),
    );
    assert!(out.contains("FAILED"));
    assert!(out.contains("test_fail.gctf"));
}

#[test]
fn console_reporter_print_slowest_tests() {
    // Arrange
    let env_info = grpctestify::report::console::EnvironmentInfo {
        address: "localhost:50051".to_string(),
        parallel_jobs: 1,
        sort_mode: "name".to_string(),
        dry_run: false,
        warnings: Vec::new(),
    };
    let reporter = ConsoleReporter::new(ConsoleMode::Verbose, 3, env_info);

    let results = vec![
        TestResult {
            name: "fast.gctf".to_string(),
            family: "gctf".to_string(),
            status: TestStatus::Pass,
            duration_ms: 5,
            call_duration_ms: None,
            error_message: None,
            execution_time: time::OffsetDateTime::now_utc().unix_timestamp(),
            meta: TestMeta::default(),
            assertions: Vec::new(),
            exchange: None,
            retried: false,
            document_durations_ms: Vec::new(),
            steps: Vec::new(),
            row_params: Vec::new(),
            config_summary: ConfigSummary::default(),
        },
        TestResult {
            name: "slow.gctf".to_string(),
            family: "gctf".to_string(),
            status: TestStatus::Pass,
            duration_ms: 500,
            call_duration_ms: None,
            error_message: None,
            execution_time: time::OffsetDateTime::now_utc().unix_timestamp(),
            meta: TestMeta::default(),
            assertions: Vec::new(),
            exchange: None,
            retried: false,
            document_durations_ms: Vec::new(),
            steps: Vec::new(),
            row_params: Vec::new(),
            config_summary: ConfigSummary::default(),
        },
    ];

    let out = reporter.render_slowest_tests(&results, 2);
    assert!(out.contains("slow.gctf"));
}

#[test]
fn coverage_collector_new() {
    let collector = grpctestify::report::coverage::CoverageCollector::new();
    let report = collector.generate_json_report();
    assert_eq!(report.files.len(), 0);
    assert_eq!(report.messages.len(), 0);
    assert_eq!(report.summary.covered, 0);
    assert_eq!(report.summary.total, 0);
}

#[test]
fn coverage_collector_record_call() {
    let collector = grpctestify::report::coverage::CoverageCollector::new();
    collector.record_call("TestService", "TestMethod");
    collector.record_call("TestService", "TestMethod");
    collector.record_call("TestService", "OtherMethod");

    let report = collector.generate_json_report();
    assert_eq!(report.summary.covered, 0);
    assert_eq!(report.summary.total, 0);
}

#[test]
fn coverage_collector_extract_fields() {
    let collector = grpctestify::report::coverage::CoverageCollector::new();
    let json = serde_json::json!({
        "name": "test",
        "age": 30,
        "nested": {
            "key": "value"
        }
    });
    collector.record_fields_from_json("TestMessage", &json);

    let report = collector.generate_json_report();
    assert_eq!(report.messages.len(), 0);
}

#[test]
fn coverage_stats() {
    let stats = grpctestify::report::coverage::CoverageStats {
        covered: 5,
        total: 10,
    };
    assert_eq!(stats.covered, 5);
    assert_eq!(stats.total, 10);
}

#[test]
fn coverage_file() {
    let file = grpctestify::report::coverage::CoverageFile {
        uri: "grpc://test.Service".to_string(),
        statements: grpctestify::report::coverage::CoverageStats {
            covered: 2,
            total: 5,
        },
        branches: None,
        functions: Some(grpctestify::report::coverage::CoverageStats {
            covered: 2,
            total: 5,
        }),
        fields: None,
        methods: Vec::new(),
    };
    assert_eq!(file.uri, "grpc://test.Service");
    assert_eq!(file.functions.as_ref().unwrap().covered, 2);
}

#[test]
fn message_field_coverage() {
    let msg = grpctestify::report::coverage::MessageFieldCoverage {
        message_type: "User".to_string(),
        covered_fields: vec!["name".to_string(), "email".to_string()],
        total_fields: 3,
        missing_fields: vec!["age".to_string()],
    };
    assert_eq!(msg.message_type, "User");
    assert_eq!(msg.covered_fields.len(), 2);
}

#[test]
fn coverage_text_report_empty() {
    let collector = grpctestify::report::coverage::CoverageCollector::new();
    let text = collector.generate_text_report();
    assert!(text.contains("No services found"));
}

#[test]
fn junit_reporter_tags_in_properties() {
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("junit.xml");
    let reporter = grpctestify::report::junit::JunitReporter::new(path.clone());

    let mut results = grpctestify::state::TestResults::new();
    let meta = TestMeta {
        tags: vec!["smoke".to_string(), "integration".to_string()],
        ..TestMeta::default()
    };
    results.add(TestResult {
        name: "test_tagged.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Pass,
        duration_ms: 10,
        call_duration_ms: Some(5),
        error_message: None,
        execution_time: 1700000000,
        meta,
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    });

    let result = reporter.on_suite_end(&results);
    result.expect("JUnit reporter on_suite_end must succeed");

    let content = std::fs::read_to_string(&path).expect("Failed to read JUnit file");
    assert!(content.contains(r#"property name="tag" value="smoke""#));
    assert!(content.contains(r#"property name="tag" value="integration""#));
    assert!(content.contains("<properties>"));
}

#[test]
fn json_reporter_includes_meta() {
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("results.json");
    let reporter = JsonReporter::new(path.clone());

    let mut results = TestResults::new();
    let meta = TestMeta {
        name: Some("my test suite".to_string()),
        tags: vec!["smoke".to_string()],
        owner: Some("backend-qa".to_string()),
        ..TestMeta::default()
    };
    results.add(TestResult {
        name: "test.gctf".to_string(),
        family: "gctf".to_string(),
        status: TestStatus::Pass,
        duration_ms: 10,
        call_duration_ms: Some(5),
        error_message: None,
        execution_time: 1700000000,
        meta,
        assertions: Vec::new(),
        exchange: None,
        retried: false,
        document_durations_ms: Vec::new(),
        steps: Vec::new(),
        row_params: Vec::new(),
        config_summary: ConfigSummary::default(),
    });

    let result = reporter.on_suite_end(&results);
    result.expect("JSON reporter on_suite_end must succeed");

    let content = std::fs::read_to_string(&path).expect("Failed to read JSON file");
    let json: serde_json::Value = serde_json::from_str(&content).unwrap();
    let result_meta = &json["tests"][0]["metadata"];
    assert_eq!(result_meta["name"], "my test suite");
    assert_eq!(result_meta["owner"], "backend-qa");
    assert!(
        result_meta["tags"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("smoke"))
    );
}

#[test]
fn json_report_declares_its_format_and_schema_version() {
    let temp_dir = tempfile::TempDir::new().expect("Failed to create temp dir");
    let path = temp_dir.path().join("results.json");
    let reporter = JsonReporter::new(path.clone());

    reporter
        .on_suite_end(&TestResults::new())
        .expect("JSON report should be written");

    let content = std::fs::read_to_string(path).expect("Failed to read JSON file");
    let json: serde_json::Value = serde_json::from_str(&content).expect("Invalid JSON");
    assert_eq!(json["format"], "grpctestify-report");
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["summary"]["total"], 0);
    assert_eq!(json["tests"], serde_json::json!([]));
}
