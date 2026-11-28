#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
#![cfg(not(miri))]

//! The calibration target has to behave like a real gRPC server, or the floor
//! it reports is not comparable with a real run.

#[cfg(feature = "test-servers")]
#[path = "servers/servers.rs"]
mod servers;
#[path = "support/mod.rs"]
mod support;
use grpctestify::bench::calibrate::CalibrationTarget;
use support::fixture_path;

#[tokio::test]
async fn bench_calibrate_uses_the_child_target() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/proto/test.proto"),
        dir.path().join("test.proto"),
    )
    .unwrap();
    let file = dir.path().join("calibrate.gctf");
    let report = dir.path().join("report.json");
    std::fs::write(
        &file,
        "--- ADDRESS ---\n127.0.0.1:1\n\n--- ENDPOINT ---\ntest.TestService/Test\n\n--- PROTO ---\nfiles: test.proto\nimport_paths: .\n\n--- BENCH ---\nmode: fixed\nrequests: 5\nconcurrency: 1\n\n--- REQUEST ---\n{\"name\": \"x\"}\n\n--- RESPONSE partial ---\n{}\n",
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args([
            "bench",
            &file.to_string_lossy(),
            "--calibrate",
            "--log-format",
            "json",
            "--log-output",
            &report.to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let address = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("Calibrating against the out-of-process no-op target (")
                .and_then(|line| line.strip_suffix(')'))
        })
        .unwrap();
    assert!(
        tokio::net::TcpStream::connect(address).await.is_err(),
        "calibration child should stop after bench completes"
    );
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(json["summary"]["ok"], 5);
    assert_eq!(json["summary"]["errors"], 0);
}

#[tokio::test]
async fn calibration_child_stops_when_report_writing_fails() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/proto/test.proto"),
        dir.path().join("test.proto"),
    )
    .unwrap();
    let file = dir.path().join("calibrate.gctf");
    std::fs::write(
        &file,
        "--- ADDRESS ---\n127.0.0.1:1\n\n--- ENDPOINT ---\ntest.TestService/Test\n\n--- PROTO ---\nfiles: test.proto\nimport_paths: .\n\n--- BENCH ---\nmode: fixed\nrequests: 1\nconcurrency: 1\n\n--- REQUEST ---\n{\"name\": \"x\"}\n\n--- RESPONSE partial ---\n{}\n",
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args([
            "bench",
            &file.to_string_lossy(),
            "--calibrate",
            "--log-format",
            "json",
            "--log-output",
            &dir.path().join("missing/report.json").to_string_lossy(),
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let address = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("Calibrating against the out-of-process no-op target (")
                .and_then(|line| line.strip_suffix(')'))
        })
        .unwrap();
    assert!(
        tokio::net::TcpStream::connect(address).await.is_err(),
        "calibration child should stop after the benchmark fails"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_calibration_target_answers_any_unary_method() {
    let target = CalibrationTarget::spawn().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/proto/test.proto"),
        dir.path().join("test.proto"),
    )
    .unwrap();
    let file = dir.path().join("any.gctf");
    let report = dir.path().join("report.json");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{}\n\n--- ENDPOINT ---\ntest.TestService/Test\n\n--- PROTO ---\nfiles: test.proto\nimport_paths: .\n\n--- BENCH ---\nmode: fixed\nrequests: 50\nconcurrency: 4\n\n--- REQUEST ---\n{{\"name\": \"x\"}}\n\n--- RESPONSE partial ---\n{{}}\n",
            target.address()
        ),
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args([
            "bench",
            &file.to_string_lossy(),
            "--log-format",
            "json",
            "--log-output",
            &report.to_string_lossy(),
        ])
        .output()
        .expect("failed to run bench");

    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    let summary = &json["summary"];
    assert_eq!(
        summary["ok"].as_u64().unwrap(),
        50,
        "every call must return OK: stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(summary["errors"].as_u64().unwrap(), 0);
    assert!(summary["average_ns"].as_u64().unwrap() > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_reports_the_payload_path_used_by_the_runner() {
    let target = CalibrationTarget::spawn().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/proto/test.proto"),
        dir.path().join("test.proto"),
    )
    .unwrap();
    let file = dir.path().join("path.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{}\n\n--- ENDPOINT ---\ntest.TestService/Test\n\n--- PROTO ---\nfiles: test.proto\nimport_paths: .\n\n--- REQUEST ---\n{{\"name\": \"x\"}}\n\n--- RESPONSE partial ---\n{{}}\n",
            target.address()
        ),
    )
    .unwrap();

    let mut fidelity = Vec::new();
    for (force_json, expected, report_name) in [
        (
            false,
            "request-path diagnostics: dynamic=1 json=0 conversion_error=0",
            "prepared",
        ),
        (
            true,
            "request-path diagnostics: dynamic=0 json=1 conversion_error=0",
            "json",
        ),
    ] {
        let report_dir = dir.path().join(report_name);
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"));
        command.args([
            "bench",
            &file.to_string_lossy(),
            "--requests",
            "5",
            "--concurrency",
            "1",
            "--diagnose-request-path",
            "--allure-output-dir",
            report_dir.to_str().unwrap(),
        ]);
        if force_json {
            command.arg("--force-json-request-path");
        }
        let output = command.output().expect("failed to run bench");
        assert!(
            output.status.success(),
            "bench failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "missing {expected:?} in stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let timed_report_dir = dir.path().join(format!("{report_name}-timed"));
        let mut timed = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"));
        timed.args([
            "bench",
            &file.to_string_lossy(),
            "--requests",
            "5",
            "--concurrency",
            "1",
            "--allure-output-dir",
            timed_report_dir.to_str().unwrap(),
        ]);
        if force_json {
            timed.arg("--force-json-request-path");
        }
        let timed_output = timed.output().expect("failed to run timed bench");
        assert!(
            timed_output.status.success(),
            "timed bench failed:\n{}",
            String::from_utf8_lossy(&timed_output.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&timed_output.stderr).contains("request-path diagnostics:"),
            "timed bench unexpectedly enabled diagnostics"
        );
        let report: serde_json::Value = serde_json::from_slice(
            &std::fs::read(timed_report_dir.join("benchmark-report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["summary"]["count"], 5);
        assert_eq!(report["summary"]["ok"], 5);
        assert_eq!(report["summary"]["errors"], 0);
        fidelity.push((
            report["summary"]["count"].clone(),
            report["summary"]["ok"].clone(),
            report["summary"]["errors"].clone(),
            report["grpc_status_distribution"].clone(),
            report["error_distribution"].clone(),
        ));
    }
    assert_eq!(fidelity[0], fidelity[1]);
}

#[cfg(feature = "test-servers")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_request_messages_preserve_client_streaming_fidelity() {
    let address = servers::echo::spawn_echo_server_without_reflection().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/servers/proto/echo.proto"),
        dir.path().join("echo.proto"),
    )
    .unwrap();
    let file = dir.path().join("repeat.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\necho.EchoService/Repeat\n\n--- PROTO ---\nfiles: echo.proto\nimport_paths: .\n\n--- BENCH ---\nmode: fixed\nrequests: 1\nconcurrency: 1\n\n--- REQUEST ---\n{{\"message\": \"first\"}}\n\n--- REQUEST ---\n{{\"message\": \"second\"}}\n\n--- RESPONSE partial ---\n{{\"total_messages\": 2, \"concatenated\": \"first second\"}}\n"
        ),
    )
    .unwrap();

    for (force_json, expected_path, report_name) in [
        (
            false,
            "request-path diagnostics: dynamic=2 json=0 conversion_error=0",
            "prepared",
        ),
        (
            true,
            "request-path diagnostics: dynamic=0 json=2 conversion_error=0",
            "json",
        ),
    ] {
        let report_dir = dir.path().join(report_name);
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"));
        command.args([
            "bench",
            &file.to_string_lossy(),
            "--requests",
            "1",
            "--concurrency",
            "1",
            "--diagnose-request-path",
            "--allure-output-dir",
            report_dir.to_str().unwrap(),
        ]);
        if force_json {
            command.arg("--force-json-request-path");
        }
        let output = command.output().expect("failed to run bench");
        assert!(
            output.status.success(),
            "bench failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_path),
            "missing {expected_path:?} in stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(
            &std::fs::read(report_dir.join("benchmark-report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["summary"]["count"], 1);
        assert_eq!(report["summary"]["ok"], 1);
        assert_eq!(report["summary"]["errors"], 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_path_diagnostics_reject_dynamic_documents() {
    let target = CalibrationTarget::spawn().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/proto/test.proto"),
        dir.path().join("test.proto"),
    )
    .unwrap();
    let file = dir.path().join("dynamic.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{}\n\n--- ENDPOINT ---\ntest.TestService/Test\n\n--- PROTO ---\nfiles: test.proto\nimport_paths: .\n\n--- REQUEST ---\n{{\"name\": \"{{{{name}}}}\"}}\n\n--- RESPONSE partial ---\n{{}}\n",
            target.address()
        ),
    )
    .unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args([
            "bench",
            &file.to_string_lossy(),
            "--requests",
            "1",
            "--concurrency",
            "1",
            "--diagnose-request-path",
        ])
        .output()
        .expect("failed to run bench");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(
            "request-path diagnostics require placeholder-free documents without data sources"
        ),
        "unexpected stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "test-servers")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_requests_substitute_each_source_row_and_report_dynamic_path() {
    let address = servers::echo::spawn_echo_server_without_reflection().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::copy(
        fixture_path("tests/servers/proto/echo.proto"),
        dir.path().join("echo.proto"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("data/requests.csv"),
        "id,text\n1,first\n2,second\n",
    )
    .unwrap();
    let file = dir.path().join("source.gctf");
    let report_dir = dir.path().join("report");
    let document = r#"--- ADDRESS ---
{address}

--- ENDPOINT ---
echo.EchoService/Echo

--- PROTO ---
files: echo.proto
import_paths: .

--- BENCH ---
mode: fixed
requests: 2
concurrency: 1
sources:
  - name: requests
    file: data/requests.csv
    indexed_by: id

--- REQUEST ---
{"text": "{{requests.text}}", "count": 0}

--- RESPONSE partial ---
{"text": "{{requests.text}}"}
"#
    .replace("{address}", &address);
    std::fs::write(&file, document).unwrap();

    let output = support::cli_command()
        .args([
            "bench",
            &file.to_string_lossy(),
            "--requests",
            "2",
            "--concurrency",
            "1",
            "--diagnose-request-path",
            "--allure-output-dir",
            report_dir.to_str().unwrap(),
        ])
        .output()
        .expect("failed to run bench");

    assert!(
        output.status.success(),
        "bench failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("request-path diagnostics: dynamic=1 json=0 conversion_error=0"),
        "placeholder request did not use the prepared dynamic path:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(report_dir.join("benchmark-report.json")).unwrap())
            .unwrap();
    assert_eq!(report["summary"]["count"], 2);
    assert_eq!(report["summary"]["ok"], 2);
    assert_eq!(report["summary"]["errors"], 0);
}

#[cfg(feature = "test-servers")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "temporary same-build A/B measurement"]
async fn measure_placeholder_prepared_requests_against_forced_json() {
    let address = servers::echo::spawn_echo_server_without_reflection().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::copy(
        fixture_path("tests/servers/proto/echo.proto"),
        dir.path().join("echo.proto"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("data/requests.csv"),
        "id,text\n1,01234567890123456789\n2,abcdefghijklmnopqrst\n",
    )
    .unwrap();
    let file = dir.path().join("source.gctf");
    let document = r#"--- ADDRESS ---
{address}

--- ENDPOINT ---
echo.EchoService/Echo

--- PROTO ---
files: echo.proto
import_paths: .

--- BENCH ---
mode: fixed
sources:
  - name: requests
    file: data/requests.csv
    indexed_by: id

--- REQUEST ---
{"text": "{{requests.text}}", "count": 0}

--- RESPONSE partial ---
{}
"#
    .replace("{address}", &address);
    std::fs::write(&file, document).unwrap();

    let binary =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/grpctestify");
    for (force_json, label) in [(false, "prepared"), (true, "json")] {
        let diagnostic_dir = dir.path().join(format!("{label}-diagnostic"));
        let mut diagnostic = std::process::Command::new(&binary);
        diagnostic.args([
            "bench",
            &file.to_string_lossy(),
            "--requests",
            "1",
            "--concurrency",
            "1",
            "--diagnose-request-path",
            "--allure-output-dir",
            diagnostic_dir.to_str().unwrap(),
        ]);
        if force_json {
            diagnostic.arg("--force-json-request-path");
        }
        let output = diagnostic.output().expect("failed to diagnose path");
        assert!(
            output.status.success(),
            "diagnostics failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = if force_json {
            "dynamic=0 json=1 conversion_error=0"
        } else {
            "dynamic=1 json=0 conversion_error=0"
        };
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "expected path counts {expected:?}:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    for (force_json, label) in [(false, "prepared"), (true, "json")] {
        for run in 0..3 {
            let report_dir = dir.path().join(format!("{label}-{run}"));
            let mut command = std::process::Command::new(&binary);
            command.args([
                "bench",
                &file.to_string_lossy(),
                "--duration",
                "10s",
                "--concurrency",
                "200",
                "--connections",
                "8",
                "--no-assert",
                "--allure-output-dir",
                report_dir.to_str().unwrap(),
            ]);
            if force_json {
                command.arg("--force-json-request-path");
            }
            let output = command.output().expect("failed to run benchmark");
            assert!(
                output.status.success(),
                "benchmark failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let report: serde_json::Value = serde_json::from_slice(
                &std::fs::read(report_dir.join("benchmark-report.json")).unwrap(),
            )
            .unwrap();
            eprintln!(
                "placeholder A/B {label} run {run}: rps={} cpu_us_per_request={}",
                report["summary"]["rps_observed"], report["client_cost"]["cpu_us_per_request"]
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_target_frees_its_port() {
    let address = {
        let target = CalibrationTarget::spawn().await.unwrap();
        target.address().to_string()
    };
    // The listener closes when the task is aborted, which is not instantaneous
    // on a loaded runner.
    for _ in 0..40 {
        if tokio::net::TcpStream::connect(&address).await.is_err() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("{address} still accepts connections after the target was dropped");
}

// The target must serve every RPC mode, not only unary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_calibration_target_serves_streaming_methods() {
    let target = CalibrationTarget::spawn().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("tests/servers/proto/echo.proto"),
        dir.path().join("echo.proto"),
    )
    .unwrap();

    for (name, endpoint, body, expect) in [
        (
            "server_stream",
            "echo.EchoService/ServerStream",
            "{\"count\": 1}",
            "--- RESPONSE ---\n{}\n",
        ),
        (
            "client_stream",
            "echo.EchoService/Repeat",
            "{\"message\": \"a\"}\n{\"message\": \"b\"}",
            "--- RESPONSE ---\n{}\n",
        ),
        (
            "bidi",
            "echo.EchoService/BidiStream",
            "{\"message\": \"a\"}",
            "--- RESPONSE ---\n{}\n",
        ),
    ] {
        let file = dir.path().join(format!("{name}.gctf"));
        std::fs::write(
            &file,
            format!(
                "--- ADDRESS ---\n{}\n\n--- ENDPOINT ---\n{endpoint}\n\n--- PROTO ---\nfiles: echo.proto\nimport_paths: .\n\n--- REQUEST ---\n{body}\n\n{expect}",
                target.address()
            ),
        )
        .unwrap();

        let output = std::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"))
            .args(["run", &file.to_string_lossy()])
            .output()
            .expect("failed to run");
        assert!(
            output.status.success(),
            "{name} failed against the calibration target:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}
