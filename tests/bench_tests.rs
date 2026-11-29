#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
#![cfg(not(miri))]

//! `bench` correctness: exit code must actually reflect whether the run
//! measured anything real, not just whether the process itself completed.

#[path = "support/mod.rs"]
mod support;
use support::cli_command;
use support::spawn_health_server;

/// Regression: a bench run where every single request fails (broken/
/// unreachable target) used to exit 0 whenever no `BENCH.thresholds` were
/// configured — `thresholds_passed()` is vacuously true on an empty
/// threshold list. Zero successes out of N requests must fail regardless.
#[test]
fn bench_fails_when_every_request_errors_even_without_thresholds() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("all-fail.gctf");
    // Port 1 is a reserved/unassignable port — every connection attempt
    // fails immediately, giving a deterministic 100% error rate.
    std::fs::write(
        &file,
        "--- ADDRESS ---\nlocalhost:1\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();

    let output = cli_command()
        .args(["bench", &file.to_string_lossy()])
        .output()
        .expect("failed to run bench");
    assert!(
        !output.status.success(),
        "bench must fail when it measured nothing: stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("measured nothing"),
        "expected the all-failed explanation in stderr: {stderr}"
    );
}

/// A normal, all-successful bench run (no thresholds configured) must still
/// exit 0 — the new all-errors gate must not fire on a healthy run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_succeeds_when_requests_pass_and_no_thresholds_configured() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("all-pass.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let output = cli_command()
        .args(["bench", &file.to_string_lossy()])
        .output()
        .expect("failed to run bench");
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The threshold-gating logic (`report.thresholds_passed()` → `bail!`) had
/// unit-test coverage for parsing and for the passing case, but nothing
/// ever exercised a real violation end-to-end through the CLI's actual exit
/// code — an impossible latency threshold (`p50 < 0`) is always violated on
/// a real run, regardless of how fast it actually is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_fails_when_a_threshold_is_violated() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("threshold-violation.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\nthresholds.latency_ms.p(50): <0\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let output = cli_command()
        .args(["bench", &file.to_string_lossy()])
        .output()
        .expect("failed to run bench");
    assert!(
        !output.status.success(),
        "bench must fail when a configured threshold is violated: stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("threshold"),
        "expected a threshold-failure explanation in stderr: {stderr}"
    );
}

/// `bench-ergonomics` promised throughput gating, but the threshold evaluator
/// only ever saw the counters — never the run's wall time — so `thresholds.rps`
/// resolved to "unknown metric". These two runs differ only in the direction of
/// an unreachable throughput bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_gates_on_throughput() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();

    let run = |name: &str, threshold: &str| {
        let file = dir.path().join(name);
        std::fs::write(
            &file,
            format!(
                "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 5\nconcurrency: 1\nthresholds.rps: {threshold}\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
            ),
        )
        .unwrap();
        cli_command()
            .args(["bench", &file.to_string_lossy()])
            .output()
            .expect("failed to run bench")
    };

    let unreachable = run("rps-too-high.gctf", "> 100000000");
    assert!(
        !unreachable.status.success(),
        "an unreachable rps floor must fail the run: stderr:\n{}",
        String::from_utf8_lossy(&unreachable.stderr)
    );

    let trivial = run("rps-trivial.gctf", "> 0");
    assert!(
        trivial.status.success(),
        "a trivially satisfied rps floor must pass: stderr:\n{}",
        String::from_utf8_lossy(&trivial.stderr)
    );
}

/// §5.1 report-format coverage. Golden *files* are a poor fit for `bench`
/// (latencies/rps/histogram are non-deterministic — a golden would be almost
/// entirely scrubbed and brittle), so each `--log-format` is verified by its
/// deterministic output *shape* against a real spawned server instead. Runs
/// all formats through one server to keep it cheap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_emits_each_report_format_in_the_expected_shape() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("formats.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let run = |format: &str| {
        let out = cli_command()
            .args(["bench", &file.to_string_lossy(), "--log-format", format])
            .output()
            .expect("failed to run bench");
        assert!(
            out.status.success(),
            "bench --log-format {format} failed: stderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // console: the ghz-style summary heading.
    assert!(run("console").contains("Benchmark Summary"));

    // json: parses, and reports the 3 requested successful calls.
    let json: serde_json::Value =
        serde_json::from_str(run("json").trim()).expect("json format must emit valid JSON");
    assert_eq!(json["summary"]["count"], 3);
    assert_eq!(json["summary"]["ok"], 3);

    // csv: the stable header row.
    assert!(run("csv").contains("count,ok,errors,total_ns,average_ns,fastest_ns,slowest_ns,rps"));

    // prometheus: exposition-format metric lines.
    let prom = run("prometheus");
    assert!(prom.contains("grpctestify_bench_count 3"));
    assert!(prom.contains("# TYPE grpctestify_bench_count gauge"));

    // ndjson: one JSON object per response (3 requests → 3 lines).
    let ndjson = run("ndjson");
    let lines: Vec<&str> = ndjson.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 3, "ndjson must emit one line per response");
    for line in lines {
        serde_json::from_str::<serde_json::Value>(line)
            .expect("each ndjson line must be valid JSON");
    }
}

/// The detail-collection flag is opt-in: a JSON report carries details only when asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collect_details_flag_fills_json_report_details() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("collect-details.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let without = cli_command()
        .args(["bench", &file.to_string_lossy(), "--log-format", "json"])
        .output()
        .expect("failed to run bench");
    assert!(without.status.success());
    let report: serde_json::Value = serde_json::from_slice(&without.stdout).expect("json report");
    assert_eq!(report["details"].as_array().map(Vec::len), Some(0));

    let with = cli_command()
        .args([
            "bench",
            &file.to_string_lossy(),
            "--log-format",
            "json",
            "--collect-details",
        ])
        .output()
        .expect("failed to run bench");
    assert!(
        with.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&with.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&with.stdout).expect("json report");
    let details = report["details"].as_array().expect("details array");
    assert_eq!(details.len(), 3, "one detail per request");
    assert_eq!(details[0]["endpoint"], "grpc.health.v1.Health/Check");

    let without_report: serde_json::Value =
        serde_json::from_slice(&without.stdout).expect("json report");
    assert_eq!(
        report["summary"]["count"],
        without_report["summary"]["count"]
    );
    assert_eq!(report["summary"]["ok"], without_report["summary"]["ok"]);
    assert_eq!(
        report["summary"]["passed"],
        without_report["summary"]["passed"]
    );
}

/// The report states whether latency statistics exclude failed requests, so a
/// mostly-failing level cannot be read as a healthy percentile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_states_that_latency_excludes_errors_by_default() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("latency-excludes.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let default_run = cli_command()
        .args(["bench", &file.to_string_lossy(), "--log-format", "json"])
        .output()
        .expect("failed to run bench");
    assert!(default_run.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&default_run.stdout).expect("json report");
    assert_eq!(report["latency_excludes_errors"], true);

    let counted_run = cli_command()
        .args([
            "bench",
            &file.to_string_lossy(),
            "--log-format",
            "json",
            "--count-errors-in-latency",
            "true",
        ])
        .output()
        .expect("failed to run bench");
    assert!(counted_run.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&counted_run.stdout).expect("json report");
    assert_eq!(report["latency_excludes_errors"], false);
}

/// Detail collection is measurement-neutral: the same run with and without the flag reports the same counts per
/// endpoint and the same threshold verdicts. Latency values are not compared; they vary run to run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collect_details_does_not_change_counts_or_verdicts() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("neutral.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 5\nconcurrency: 2\nthresholds.latency_ms.p(50): <100000\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let file_str = file.to_string_lossy().into_owned();
    let run = |extra: &[&str]| {
        let mut args = vec!["bench", file_str.as_str(), "--log-format", "json"];
        args.extend_from_slice(extra);
        let out = cli_command()
            .args(&args)
            .output()
            .expect("failed to run bench");
        assert!(
            out.status.success(),
            "stderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("json report")
    };
    let without = run(&[]);
    let with = run(&["--collect-details"]);

    for field in ["count", "ok", "errors", "passed", "failed"] {
        assert_eq!(
            with["summary"][field], without["summary"][field],
            "summary.{field}"
        );
    }
    let per_endpoint = |report: &serde_json::Value| -> Vec<(String, u64, u64)> {
        report["per_endpoint"]
            .as_array()
            .expect("per_endpoint array")
            .iter()
            .map(|e| {
                (
                    e["endpoint"].as_str().unwrap().to_string(),
                    e["count"].as_u64().unwrap(),
                    e["errors"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(per_endpoint(&with), per_endpoint(&without));
    assert_eq!(
        with["threshold_evaluation"][0]["metric"],
        without["threshold_evaluation"][0]["metric"]
    );
    assert_eq!(
        with["threshold_evaluation"][0]["passed"],
        without["threshold_evaluation"][0]["passed"]
    );
}

/// Each detail row records the concurrency level that produced it, so a sweep row can be placed on its level.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detail_rows_record_their_concurrency_level() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("detail-concurrency.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 4\nconcurrency: 2\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let output = cli_command()
        .args([
            "bench",
            &file.to_string_lossy(),
            "--log-format",
            "json",
            "--collect-details",
        ])
        .output()
        .expect("failed to run bench");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json report");
    let details = report["details"].as_array().expect("details array");
    assert_eq!(details.len(), 4);
    for detail in details {
        assert_eq!(detail["concurrency"], 2, "{detail}");
    }
}

/// Each detail row names the RPC that produced it, so a failing row in a mixed
/// directory can be attributed without a second run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detail_rows_name_their_endpoint() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("detail-endpoint.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();

    let output = cli_command()
        .args(["bench", &file.to_string_lossy(), "--log-format", "ndjson"])
        .output()
        .expect("failed to run bench");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let rows: Vec<serde_json::Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("each detail line is JSON"))
        .collect();
    assert_eq!(rows.len(), 3, "one detail row per request: {stdout}");
    for row in &rows {
        assert_eq!(row["endpoint"], "grpc.health.v1.Health/Check", "{row}");
    }
}

/// §2.3: `bench --allure-output-dir` must emit the shared allure-results
/// contract (per-endpoint `*-result.json` + suite sidecars), not just the raw
/// `benchmark-report.json` — so a benchmark shows up in the same Allure
/// dashboard as `run`'s tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_allure_output_dir_emits_the_results_contract() {
    let address = spawn_health_server().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("allure.gctf");
    std::fs::write(
        &file,
        format!(
            "--- ADDRESS ---\n{address}\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 3\nconcurrency: 1\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
        ),
    )
    .unwrap();
    let allure_dir = dir.path().join("allure-results");

    let output = cli_command()
        .args([
            "bench",
            &file.to_string_lossy(),
            "--allure-output-dir",
            &allure_dir.to_string_lossy(),
        ])
        .output()
        .expect("failed to run bench");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Raw report still written alongside the contract.
    assert!(allure_dir.join("benchmark-report.json").is_file());

    // At least one allure `*-result.json`, and it must be a valid, passing
    // result for the benchmarked endpoint.
    let result_files: Vec<_> = std::fs::read_dir(&allure_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("-result.json"))
        })
        .collect();
    assert!(
        !result_files.is_empty(),
        "expected at least one allure -result.json in {}",
        allure_dir.display()
    );
    let body = std::fs::read_to_string(&result_files[0]).unwrap();
    let json: serde_json::Value = serde_json::from_str(&body).expect("valid allure result JSON");
    assert_eq!(json["status"], "passed");
    // The Allure reporter renders the method name off the endpoint.
    assert!(
        json["name"].as_str().unwrap_or("").contains("Check"),
        "result name should reflect the benchmarked endpoint: {}",
        json["name"]
    );
}

/// Regression: `call --bench -e ...` (direct-call bench mode, no `.gctf`
/// file needed) built its synthetic file with a literal
/// `--- ADDRESS ---\n<env:GRPCTESTIFY_ADDRESS>` — a string nothing actually
/// resolves (`<env:GRPCTESTIFY_ADDRESS>` is a *display-only* label used
/// elsewhere for `inspect`/`explain` output, not a real placeholder syntax)
/// — so every direct-call bench failed immediately with an invalid-URI
/// error, 100% of the time, regardless of whether `$GRPCTESTIFY_ADDRESS`
/// was actually set correctly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_bench_direct_mode_reaches_the_real_env_address() {
    let address = spawn_health_server().await;

    let output = cli_command()
        .env("GRPCTESTIFY_ADDRESS", &address)
        .args([
            "call",
            "-e",
            "grpc.health.v1.Health/Check",
            "-d",
            "{}",
            "--bench",
            "--requests",
            "2",
            "--concurrency",
            "1",
        ])
        .output()
        .expect("failed to run call --bench");
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
