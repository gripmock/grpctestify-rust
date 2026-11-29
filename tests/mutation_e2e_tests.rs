use axum::Json;
use axum::Router;
use axum::routing::get;
use serde_json::{Value, json};
use std::process::{Command, Output};

#[cfg(feature = "test-servers")]
#[path = "servers/servers.rs"]
mod servers;

async fn start_http_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/check",
        get(|| async { Json::<Value>(json!({"status": 200})) }),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), task)
}

fn run_mutation(source: &str, address: &str) -> (Output, String) {
    run_mutation_as("httf", source, address)
}

fn run_mutation_as(extension: &str, source: &str, address: &str) -> (Output, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("test.{extension}"));
    let source = source.replace("http://127.0.0.1:8080", address);
    std::fs::write(&path, &source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args(["run", "--mutation", "--progress", "none"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    (output, source)
}

#[tokio::test(flavor = "multi_thread")]
async fn passing_baseline_runs_and_reports_killed_and_survived_mutants() {
    let (address, server) = start_http_server().await;
    let source = include_str!("fixtures/mutation/basic.httf");

    let (killed, _) = run_mutation(source, &address);
    assert!(
        killed.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&killed.stdout),
        String::from_utf8_lossy(&killed.stderr)
    );
    assert!(
        String::from_utf8_lossy(&killed.stdout).contains("killed"),
        "{}",
        String::from_utf8_lossy(&killed.stdout)
    );

    let source = source.replace(".status == 200", ".status > 0");
    let (survived, _) = run_mutation(&source, &address);
    assert!(survived.status.success());
    assert!(
        String::from_utf8_lossy(&survived.stdout).contains("survived"),
        "{}",
        String::from_utf8_lossy(&survived.stdout)
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_baseline_stops_without_a_mutation_score() {
    let (address, server) = start_http_server().await;
    let source =
        include_str!("fixtures/mutation/basic.httf").replace(".status == 200", ".status == 201");

    let (output, _) = run_mutation(&source, &address);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        format!("{stdout}{stderr}")
            .contains("mutation baseline failed; no mutation score is available")
    );
    assert!(!stdout.contains("Mutation analysis"));

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn apif_http_assertions_are_mutated_through_the_cli_runner() {
    let (address, server) = start_http_server().await;
    let source = include_str!("fixtures/mutation/basic.apif");

    let (output, _) = run_mutation_as("apif", source, &address);
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("killed"));

    let source = source.replace(".status == 200", ".status > 0");
    let (output, _) = run_mutation_as("apif", &source, &address);
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("survived"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn no_supported_mutants_report_an_unavailable_score() {
    let (address, server) = start_http_server().await;
    let source = include_str!("fixtures/mutation/basic.httf").replace(".status == 200", ".status");

    let (output, _) = run_mutation(&source, &address);
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .contains("Score: unavailable (no killed or survived mutants)")
    );

    server.abort();
}

#[cfg(feature = "test-servers")]
#[tokio::test(flavor = "multi_thread")]
async fn gctf_assertions_are_mutated_through_the_cli_runner() {
    let address = servers::echo::spawn_echo_server_without_reflection().await;
    let proto = format!(
        "{}/tests/servers/proto/echo.proto",
        env!("CARGO_MANIFEST_DIR")
    );
    let source = include_str!("fixtures/mutation/basic_grpc.gctf")
        .replace("__ADDRESS__", &address)
        .replace("__PROTO_FILE__", &proto);
    let (output, _) = run_mutation_as("gctf", &source, &address);

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("killed"), "{stdout}");
    assert!(stdout.contains("survived"), "{stdout}");
}
