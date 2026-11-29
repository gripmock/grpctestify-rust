use std::time::Duration;

use grpctestify::application::test_workflow::{
    BatchTestRunInput, BatchTestRunOptions, TestRunInput, format_test, run_test, run_tests,
    validate_test,
};
use grpctestify::execution::TestExecutionStatus;
use grpctestify::parser::ErrorSeverity;

#[path = "support/mod.rs"]
mod support;

const TEST_FILES: [(&str, &str); 3] = [
    (
        "case.gctf",
        "--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- REQUEST ---\n{\"service\":\"\"}\n\n--- RESPONSE ---\n{\"status\":\"SERVING\"}\n",
    ),
    (
        "case.httf",
        "--- ENDPOINT ---\nGET /health\n\n--- RESPONSE ---\n{\"status\":\"ok\"}\n",
    ),
    (
        "case.apif",
        "--- ENDPOINT ---\nGET /health\n\n--- RESPONSE ---\n{\"status\":\"ok\"}\n",
    ),
];

#[test]
fn validation_uses_the_file_family_and_returns_no_diagnostics_for_valid_content() {
    for (file_name, source) in TEST_FILES {
        let diagnostics = validate_test(source, file_name).expect("valid test content");
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity != ErrorSeverity::Error),
            "{file_name} diagnostics: {diagnostics:?}"
        );
    }
}

#[test]
fn formatting_is_idempotent_for_each_supported_file_family() {
    for (file_name, source) in TEST_FILES {
        let once = format_test(source, file_name).expect("format test content");
        let twice = format_test(&once, file_name).expect("format canonical content");
        assert_eq!(once, twice, "{file_name} formatting is not idempotent");
        assert!(!once.is_empty(), "{file_name} formatted to empty content");
        let diagnostics = validate_test(&once, file_name).expect("parse formatted content");
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity != ErrorSeverity::Error),
            "{file_name} formatted diagnostics: {diagnostics:?}"
        );
    }
}

#[tokio::test]
async fn run_result_preserves_step_and_assertion_details() {
    let address = support::spawn_health_server().await;
    let result = run_test(TestRunInput {
        source: TEST_FILES[0].1.into(),
        file_name: TEST_FILES[0].0.into(),
        address: Some(address),
        timeout: Duration::from_secs(2),
        target_policy: None,
    })
    .await
    .expect("run test");

    assert_eq!(result.status, TestExecutionStatus::Pass);
    assert!(!result.steps.is_empty());
    assert!(result.steps.iter().all(|step| step.passed));
    assert!(!result.assertions.is_empty());
}

#[tokio::test]
async fn http_file_families_run_through_the_shared_test_runner() {
    use axum::{Json, Router, routing::get};
    use serde_json::json;

    let app = Router::new().route("/health", get(|| async { Json(json!({"status": "ok"})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind HTTP test server");
    let address = listener.local_addr().expect("HTTP test server address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("HTTP test server");
    });

    for (file_name, source) in [&TEST_FILES[1], &TEST_FILES[2]] {
        let result = run_test(TestRunInput {
            source: (*source).into(),
            file_name: (*file_name).into(),
            address: Some(address.to_string()),
            timeout: Duration::from_secs(2),
            target_policy: None,
        })
        .await
        .expect("run HTTP test");

        assert_eq!(result.status, TestExecutionStatus::Pass, "{file_name}");
        assert!(!result.steps.is_empty(), "{file_name}");
    }
}

#[tokio::test]
async fn batch_workflow_runs_selected_dataset_paths_with_fixtures_and_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let selected = dir.path().join("selected");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&selected).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let fixture =
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n";
    std::fs::write(selected.join("_setup.gctf"), fixture).unwrap();
    std::fs::write(selected.join("_teardown.gctf"), fixture).unwrap();
    let dataset = selected.join("dataset.gctf");
    std::fs::write(
        &dataset,
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- DATASET ---\n- id: one\n- id: two\n\n--- REQUEST ---\n{\"id\":\"{{dataset.id}}\"}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();
    let unselected = other.join("unselected.gctf");
    std::fs::write(&unselected, fixture).unwrap();

    let output = run_tests(BatchTestRunInput {
        selected_paths: vec![selected],
        options: BatchTestRunOptions {
            dry_run: true,
            coverage: true,
            ..Default::default()
        },
        events: None,
    })
    .await
    .expect("run selected batch");

    assert_eq!(output.results.total(), 4);
    assert_eq!(output.results.passed(), 4);
    assert!(
        output
            .results
            .all()
            .iter()
            .all(|result| !result.name.contains(unselected.to_str().unwrap()))
    );
    let coverage = output.coverage.expect("coverage requested");
    assert!(coverage.files.is_empty());
    assert_eq!(coverage.summary.total, 0);
}

#[tokio::test]
async fn batch_workflow_applies_typed_meta_tag_filters() {
    let dir = tempfile::tempdir().unwrap();
    let selected = dir.path().join("selected.gctf");
    let skipped = dir.path().join("skipped.gctf");
    std::fs::write(
        &selected,
        "--- META ---\ntags: [selected]\n\n--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();
    std::fs::write(
        &skipped,
        "--- META ---\ntags: [other]\n\n--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();

    let output = run_tests(BatchTestRunInput {
        selected_paths: vec![dir.path().to_path_buf()],
        options: BatchTestRunOptions {
            dry_run: true,
            tags: vec!["selected".into()],
            ..Default::default()
        },
        events: None,
    })
    .await
    .expect("run selected batch");

    assert_eq!(output.results.total(), 1);
    assert_eq!(
        output.results.all()[0].name,
        selected.to_string_lossy().as_ref()
    );
}

#[tokio::test]
async fn batch_lifecycle_events_are_ordered_and_do_not_expose_dataset_values() {
    use grpctestify::application::test_workflow::{BatchTestRunEvent, TestRunEvent, TestRunStatus};
    use tokio::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let dataset = dir.path().join("dataset.gctf");
    let fixture =
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n";
    std::fs::write(dir.path().join("_setup.gctf"), fixture).unwrap();
    std::fs::write(dir.path().join("_teardown.gctf"), fixture).unwrap();
    std::fs::write(
        &dataset,
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- DATASET ---\n- id: secret-alpha\n- id: secret-beta\n\n--- REQUEST ---\n{\"id\":\"{{dataset.id}}\"}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();
    let (events, mut receiver) = mpsc::channel(8);
    let receive_events = tokio::spawn(async move {
        let mut planned = false;
        let mut received = Vec::new();
        while let Some(event) = receiver.recv().await {
            match event {
                BatchTestRunEvent::Planned { total, .. } => {
                    assert_eq!(total, 4);
                    assert!(received.is_empty(), "planned event must be first");
                    planned = true;
                }
                BatchTestRunEvent::Started {
                    lifecycle: Some(event),
                    ..
                }
                | BatchTestRunEvent::Lifecycle(event) => received.push(event),
                _ => {}
            }
        }
        (planned, received)
    });

    run_tests(BatchTestRunInput {
        selected_paths: vec![dir.path().to_path_buf()],
        options: BatchTestRunOptions {
            dry_run: true,
            parallel_jobs: Some(1),
            ..Default::default()
        },
        events: Some(events),
    })
    .await
    .expect("run batch");

    let (planned, received) = receive_events.await.expect("receive events");
    assert!(planned, "batch must announce its planned test count");
    assert!(matches!(
        received.first(),
        Some(TestRunEvent::Started { .. })
    ));
    assert_eq!(received.len(), 4);
    for (row_index, event) in received
        .iter()
        .filter(|event| matches!(event, TestRunEvent::Started { .. }))
        .enumerate()
    {
        let (started_id, started_uri, started_label, started_index, total) = match event {
            TestRunEvent::Started {
                test_id,
                source_uri,
                label,
                index: event_index,
                total,
            } => (test_id, source_uri, label, event_index, total),
            event => panic!("expected start event, got {event:?}"),
        };
        let finish_position = received
            .iter()
            .position(|event| matches!(event, TestRunEvent::Finished { test_id, .. } if test_id == started_id))
            .expect("matching finish event");
        let (finished_id, finished_uri, finished_label, status) = match &received[finish_position] {
            TestRunEvent::Finished {
                test_id,
                source_uri,
                label,
                status,
                ..
            } => (test_id, source_uri, label, status),
            event => panic!("expected finish event, got {event:?}"),
        };
        assert_eq!(started_id, finished_id);
        assert_eq!(started_uri, finished_uri);
        assert_eq!(started_label, &format!("row {}", row_index + 1));
        assert_eq!(started_label, finished_label);
        assert_eq!(*started_index, row_index + 1);
        assert_eq!(*total, 2);
        assert!(matches!(status, TestRunStatus::Passed));
    }

    let serialized = serde_json::to_string(&received).unwrap();
    assert!(!serialized.contains("secret-alpha"));
    assert!(!serialized.contains("secret-beta"));
    assert!(!serialized.contains("\"id\""));
}

#[tokio::test]
async fn batch_events_carry_cli_results_separately_from_safe_lifecycle_payloads() {
    use grpctestify::application::test_workflow::{BatchTestRunEvent, TestRunEvent};
    use tokio::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let test = dir.path().join("case.gctf");
    std::fs::write(&test, TEST_FILES[0].1).unwrap();
    let (events, mut receiver) = mpsc::channel(8);

    run_tests(BatchTestRunInput {
        selected_paths: vec![test],
        options: BatchTestRunOptions {
            dry_run: true,
            ..Default::default()
        },
        events: Some(events),
    })
    .await
    .expect("run batch");

    let mut received = Vec::new();
    while let Some(event) = receiver.recv().await {
        received.push(event);
    }
    assert!(received.iter().any(|event| matches!(
        event,
        BatchTestRunEvent::Started {
            test_name,
            lifecycle: Some(TestRunEvent::Started { .. }),
        } if test_name.ends_with("case.gctf")
    )));
    assert!(received.iter().any(|event| matches!(
        event,
        BatchTestRunEvent::Finished {
            test_name,
            result,
        } if test_name.ends_with("case.gctf") && result.name.ends_with("case.gctf")
    )));
    assert!(received.iter().any(|event| matches!(
        event,
        BatchTestRunEvent::Lifecycle(TestRunEvent::Finished { .. })
    )));
}

#[tokio::test]
async fn batch_report_events_include_setup_and_teardown_fixtures() {
    use grpctestify::application::test_workflow::BatchTestRunEvent;
    use tokio::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let fixture =
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n";
    std::fs::write(dir.path().join("_setup.gctf"), fixture).unwrap();
    std::fs::write(dir.path().join("_teardown.gctf"), fixture).unwrap();
    std::fs::write(dir.path().join("case.gctf"), fixture).unwrap();
    let (events, mut receiver) = mpsc::channel(8);

    run_tests(BatchTestRunInput {
        selected_paths: vec![dir.path().to_path_buf()],
        options: BatchTestRunOptions {
            dry_run: true,
            ..Default::default()
        },
        events: Some(events),
    })
    .await
    .expect("run batch");

    let mut finished = Vec::new();
    while let Some(event) = receiver.recv().await {
        if let BatchTestRunEvent::Finished { test_name, .. } = event {
            finished.push(test_name);
        }
    }

    for fixture in ["_setup.gctf", "_teardown.gctf"] {
        assert!(
            finished.iter().any(|name| name.ends_with(fixture)),
            "missing reporter finish event for {fixture}: {finished:?}"
        );
    }
}

#[tokio::test]
async fn batch_report_events_include_each_request_file_request() {
    use grpctestify::application::test_workflow::BatchTestRunEvent;
    use tokio::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("requests.http");
    std::fs::write(
        &file,
        "GET https://example.test/first\n###\nGET https://example.test/second\n",
    )
    .unwrap();
    let (events, mut receiver) = mpsc::channel(8);

    run_tests(BatchTestRunInput {
        selected_paths: vec![file],
        options: BatchTestRunOptions {
            dry_run: true,
            ..Default::default()
        },
        events: Some(events),
    })
    .await
    .expect("run request-file batch");

    let mut finished = Vec::new();
    while let Some(event) = receiver.recv().await {
        if let BatchTestRunEvent::Finished { test_name, .. } = event {
            finished.push(test_name);
        }
    }

    assert_eq!(
        finished.len(),
        2,
        "unexpected finished events: {finished:?}"
    );
    assert!(finished.iter().any(|name| name.contains("request=1")));
    assert!(finished.iter().any(|name| name.contains("request=2")));
}

#[tokio::test]
async fn batch_event_stream_is_drained_while_execution_is_in_progress() {
    use grpctestify::application::test_workflow::BatchTestRunEvent;
    use tokio::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let test = dir.path().join("case.gctf");
    let rows = (0..12)
        .map(|index| format!("- id: {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        &test,
        format!(
            "--- ENDPOINT ---\ntest.Service/Method\n\n--- DATASET ---\n{rows}\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE ---\n{{}}\n"
        ),
    )
    .unwrap();
    let (events, mut receiver) = mpsc::channel(1);

    let run = run_tests(BatchTestRunInput {
        selected_paths: vec![test],
        options: BatchTestRunOptions {
            dry_run: true,
            parallel_jobs: Some(1),
            ..Default::default()
        },
        events: Some(events),
    });
    let drain = async {
        let mut received = Vec::new();
        while let Some(event) = receiver.recv().await {
            received.push(event);
        }
        received
    };
    let (output, received) = tokio::join!(run, drain);

    assert_eq!(output.expect("run batch").results.total(), 12);
    assert_eq!(
        received
            .iter()
            .filter(|event| matches!(event, BatchTestRunEvent::Finished { .. }))
            .count(),
        12
    );
}

#[tokio::test]
async fn batch_run_results_are_preserved_when_lifecycle_receiver_is_closed() {
    use tokio::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let test = dir.path().join("case.gctf");
    std::fs::write(&test, TEST_FILES[0].1).unwrap();
    let (events, receiver) = mpsc::channel(1);
    drop(receiver);

    let output = run_tests(BatchTestRunInput {
        selected_paths: vec![test],
        options: BatchTestRunOptions {
            dry_run: true,
            ..Default::default()
        },
        events: Some(events),
    })
    .await
    .expect("closed event receiver must not fail the run");

    assert_eq!(output.results.total(), 1);
    assert_eq!(output.results.passed(), 1);
}

#[tokio::test]
async fn batch_setup_failure_skips_tests_in_that_directory() {
    let address = support::spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let setup = dir.path().join("_setup.gctf");
    std::fs::write(
        setup,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Unknown\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE ---\n{{}}\n"
        ),
    )
    .unwrap();
    let test = dir.path().join("case.gctf");
    std::fs::write(
        &test,
        format!(
            "--- ADDRESS ---\n{address}\n\n{}",
            TEST_FILES[0]
                .1
                .split_once("\n\n")
                .map(|(_, rest)| rest)
                .unwrap()
        ),
    )
    .unwrap();

    let output = run_tests(BatchTestRunInput {
        selected_paths: vec![dir.path().to_path_buf()],
        options: BatchTestRunOptions {
            timeout_seconds: Some(2),
            parallel_jobs: Some(1),
            ..Default::default()
        },
        events: None,
    })
    .await
    .expect("setup failure is represented in results");

    assert_eq!(output.results.total(), 2);
    assert_eq!(output.results.failed(), 1);
    assert_eq!(output.results.skipped(), 1);
    assert!(
        output
            .results
            .all()
            .iter()
            .any(|result| result.name.contains("_setup.gctf"))
    );
    assert!(output.results.all().iter().any(|result| {
        result.name.contains("case.gctf")
            && result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("Skipped"))
    }));
}
