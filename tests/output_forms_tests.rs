#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(not(miri))]

#[path = "support/mod.rs"]
mod support;

use std::path::Path;
use support::spawn_health_server;

fn write_pair(dir: &Path, address: &str) {
    std::fs::write(
        dir.join("a_pass.gctf"),
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- REQUEST ---\n{{}}\n\n--- ASSERTS ---\n.status == \"SERVING\"\n"
        ),
    )
    .expect("write a_pass.gctf");
    std::fs::write(
        dir.join("b_fail.gctf"),
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- REQUEST ---\n{{}}\n\n--- ASSERTS ---\n.status == \"NOT_SERVING\"\n"
        ),
    )
    .expect("write b_fail.gctf");
}

fn write_report_fixture(dir: &Path, address: &str) {
    write_pair(dir, address);
    std::fs::write(
        dir.join("d_execution_error.gctf"),
        "--- ADDRESS ---\n127.0.0.1:1\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
    )
    .expect("write d_execution_error.gctf");
}

fn write_pass_only(dir: &Path, address: &str) {
    std::fs::write(
        dir.join("a_pass.gctf"),
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- REQUEST ---\n{{}}\n\n--- ASSERTS ---\n.status == \"SERVING\"\n"
        ),
    )
    .expect("write a_pass.gctf");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_suites_exit_nonzero_for_every_output_form() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    write_report_fixture(dir.path(), &address);

    for progress in ["dots", "verbose", "none"] {
        let output = support::cli_command()
            .env("NO_COLOR", "1")
            .args([
                "run",
                "--parallel",
                "1",
                "--progress",
                progress,
                dir.path().to_str().unwrap(),
            ])
            .output()
            .expect("run console report");
        assert_eq!(output.status.code(), Some(1), "progress={progress}");
    }

    let stream = support::cli_command()
        .env("NO_COLOR", "1")
        .args([
            "run",
            "--parallel",
            "1",
            "--progress",
            "none",
            "--stream",
            "--capture-exchange",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .expect("run NDJSON report");
    assert_eq!(stream.status.code(), Some(1));
    let stream = String::from_utf8_lossy(&stream.stdout);
    assert!(stream.contains(r#""event":"test_fail""#));
    assert!(stream.contains(r#""captured_exchange":{"headers":"#));

    for format in ["json", "yaml", "junit", "html", "allure"] {
        let out_path = dir.path().join(format!("report.{format}"));
        let output = support::cli_command()
            .env("NO_COLOR", "1")
            .env_remove("GITHUB_ACTIONS")
            .env_remove("CI")
            .args([
                "run",
                "--parallel",
                "1",
                "--progress",
                "none",
                "--log-format",
                format,
                "--log-output",
                out_path.to_str().unwrap(),
                dir.path().to_str().unwrap(),
            ])
            .output()
            .expect("run file report");
        assert_eq!(output.status.code(), Some(1), "format={format}");
        assert!(out_path.exists(), "format={format} output should exist");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passing_suites_exit_zero_for_every_output_form() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    write_pass_only(dir.path(), &address);

    for progress in ["dots", "verbose", "none"] {
        let output = support::cli_command()
            .env("NO_COLOR", "1")
            .args([
                "run",
                "--parallel",
                "1",
                "--progress",
                progress,
                dir.path().to_str().unwrap(),
            ])
            .output()
            .expect("run console report");
        assert_eq!(output.status.code(), Some(0), "progress={progress}");
    }

    let stream = support::cli_command()
        .env("NO_COLOR", "1")
        .args([
            "run",
            "--parallel",
            "1",
            "--progress",
            "none",
            "--stream",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .expect("run NDJSON report");
    assert_eq!(stream.status.code(), Some(0));

    for format in ["json", "yaml", "junit", "html", "allure"] {
        let out_path = dir.path().join(format!("report-pass.{format}"));
        let output = support::cli_command()
            .env("NO_COLOR", "1")
            .args([
                "run",
                "--parallel",
                "1",
                "--progress",
                "none",
                "--log-format",
                format,
                "--log-output",
                out_path.to_str().unwrap(),
                dir.path().to_str().unwrap(),
            ])
            .output()
            .expect("run file report");
        assert_eq!(output.status.code(), Some(0), "format={format}");
        assert!(out_path.exists(), "format={format} output should exist");
    }
}
