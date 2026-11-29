use std::{process::Command, time::Duration};

use futures::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

async fn read_http_request(stream: &mut TcpStream) -> (String, String, Vec<u8>) {
    let mut bytes = Vec::new();
    let (header_end, content_length) = loop {
        let mut chunk = [0; 4096];
        let size = stream.read(&mut chunk).await.unwrap();
        assert_ne!(size, 0, "HTTP client closed before sending a request");
        bytes.extend_from_slice(&chunk[..size]);

        if let Some(header_end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if bytes.len() >= header_end + 4 + content_length {
                break (header_end, content_length);
            }
        }
    };

    let headers = String::from_utf8_lossy(&bytes[..header_end]).to_string();
    let request_line = headers.lines().next().unwrap().to_string();
    let body_start = header_end + 4;
    (
        request_line,
        headers,
        bytes[body_start..body_start + content_length].to_vec(),
    )
}

async fn serve_http(listener: TcpListener, events: mpsc::UnboundedSender<String>) {
    for expected in ["/first", "/graphql"] {
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let (request_line, headers, body) = read_http_request(&mut stream).await;

        if expected == "/first" {
            assert!(request_line.starts_with("GET /first "));
            let marker = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("x-environment")
                        .then(|| value.trim())
                })
                .unwrap();
            assert_eq!(marker, "selected");
            events.send(format!("http:{expected}:{marker}")).unwrap();
            let body = b"{\"name\":\"Ada\"}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        } else {
            assert!(request_line.starts_with("POST /graphql "));
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["variables"]["name"], "Ada");
            events.send("graphql:Ada".to_string()).unwrap();
            let body = b"{\"data\":{\"greeting\":\"Ada\"}}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        }
    }
}

#[tokio::test]
async fn cli_runs_environment_script_and_mixed_protocol_requests_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_address = http_listener.local_addr().unwrap();
    let websocket_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let websocket_address = websocket_listener.local_addr().unwrap();
    let (events_tx, mut events_rx) = mpsc::unbounded_channel();

    let http_events = events_tx.clone();
    let http_server = tokio::spawn(serve_http(http_listener, http_events));
    let websocket_events = events_tx.clone();
    let websocket_server = tokio::spawn(async move {
        let (stream, _) = tokio::time::timeout(Duration::from_secs(5), websocket_listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert_eq!(first, r#"{"message":"first"}"#);
        socket
            .send(Message::Text(r#"{"token":"ws-ready"}"#.into()))
            .await
            .unwrap();
        let second = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert_eq!(second, r#"{"message":"ws-ready"}"#);
        websocket_events
            .send("websocket:first:ws-ready".to_string())
            .unwrap();
    });
    drop(events_tx);

    let environment_file = directory.path().join("environments.json");
    std::fs::write(
        &environment_file,
        serde_json::json!({
            "stage": {
                "httpBase": format!("http://{http_address}"),
                "wsUrl": format!("ws://{websocket_address}"),
                "marker": "selected"
            }
        })
        .to_string(),
    )
    .unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/request-files/mixed-protocols.http");
    let report_path = directory.path().join("report.json");
    let cli_report_path = report_path.clone();
    let cli = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_grpctestify"))
            .args([
                "run",
                "--parallel",
                "1",
                "--progress",
                "none",
                "--env",
                "stage",
                "--env-file",
            ])
            .arg(environment_file)
            .args(["--log-format", "json", "--log-output"])
            .arg(cli_report_path)
            .arg(fixture)
            .output()
            .expect("run CLI")
    })
    .await
    .unwrap();

    assert!(
        cli.status.success(),
        "CLI failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&cli.stdout),
        String::from_utf8_lossy(&cli.stderr)
    );

    let observed = tokio::time::timeout(Duration::from_secs(5), async {
        let mut observed = Vec::new();
        for _ in 0..3 {
            observed.push(events_rx.recv().await.unwrap());
        }
        observed
    })
    .await
    .unwrap();
    assert_eq!(
        observed,
        [
            "http:/first:selected",
            "graphql:Ada",
            "websocket:first:ws-ready"
        ]
    );
    http_server.await.unwrap();
    websocket_server.await.unwrap();

    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(report_path).unwrap()).unwrap();
    let tests = report["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 3);
    for (test, expected_name) in tests.iter().zip([
        "selected environment HTTP",
        "GraphQL uses the HTTP response global",
        "WebSocket receives before sending its second message",
    ]) {
        assert!(
            test["name"].as_str().unwrap().contains(expected_name),
            "unexpected request report: {test}"
        );
        assert_eq!(test["outcome"], "passed", "request failed: {test}");
    }
}
