use crate::stream::{StreamFormat, StreamStop, consume_response};
use crate::stream::{parse_ndjson_chunks, parse_sse_chunks};
use std::time::Duration;

#[test]
fn sse_events_preserve_order_and_metadata_across_chunks() {
    let chunks: &[&[u8]] = &[
        b"id: 7\nevent: update\ndata: {\"n\":",
        b"1}\n\nid: 8\ndata: done\n\n",
    ];
    let events = parse_sse_chunks(chunks).expect("valid SSE");

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].id.as_deref(), Some("7"));
    assert_eq!(events[0].event.as_deref(), Some("update"));
    assert_eq!(events[0].data, "{\"n\":1}");
    assert_eq!(events[1].id.as_deref(), Some("8"));
    assert_eq!(events[1].data, "done");
}

#[test]
fn sse_accepts_cr_lf_and_crlf_line_endings_across_chunks() {
    let chunks: &[&[u8]] = &[b"data: first\r", b"\nevent: update\rdata: second\r\r"];
    let events = parse_sse_chunks(chunks).expect("valid SSE");

    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "first\nsecond");
    assert_eq!(events[0].event.as_deref(), Some("update"));
}

#[test]
fn ndjson_records_preserve_order_across_chunks() {
    let chunks: &[&[u8]] = &[b"{\"n\":", b"1}\n{\"n\":2}\n"];
    let records = parse_ndjson_chunks(chunks).expect("valid NDJSON");

    assert_eq!(
        records,
        [serde_json::json!({"n": 1}), serde_json::json!({"n": 2})]
    );
}

#[test]
fn malformed_sse_reports_a_parsing_error() {
    let error = parse_sse_chunks(&[b"data: \xff\n\n"]).expect_err("invalid UTF-8 is malformed SSE");

    assert!(error.to_string().contains("SSE"));
}

#[test]
fn malformed_ndjson_reports_the_record_position() {
    let error = parse_ndjson_chunks(&[b"{\"n\":1}\nnope\n"]).expect_err("second record is invalid");

    assert!(error.to_string().contains("record 2"), "{error}");
}

#[tokio::test]
async fn response_consumption_stops_at_its_deadline() {
    let (url, server) = serve_response(
        b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n5\r\ndata:\r\n"
            .to_vec(),
    )
    .await;
    let response = reqwest::get(url).await.expect("response headers");

    let result = consume_response(response, StreamFormat::Sse, Duration::from_millis(20), 1024)
        .await
        .expect("deadline is a reported stop reason");

    assert_eq!(result.stop, StreamStop::Deadline);
    server.await.expect("server exits after response closes");
}

#[tokio::test]
async fn response_consumption_stops_at_the_retention_limit() {
    let (url, server) = serve_response(
        b"HTTP/1.1 200 OK\r\ncontent-length: 11\r\nconnection: close\r\n\r\n{\"n\":12345}".to_vec(),
    )
    .await;
    let response = reqwest::get(url).await.expect("response headers");

    let result = consume_response(response, StreamFormat::Ndjson, Duration::from_secs(1), 5)
        .await
        .expect("retention limit is a reported stop reason");

    assert_eq!(result.stop, StreamStop::RetentionLimit);
    server.await.expect("server exits after response closes");
}

#[tokio::test]
async fn response_consumption_accepts_a_complete_body_exactly_at_the_limit() {
    let body = b"{\"n\":1}\n";
    let response_bytes = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        std::str::from_utf8(body).unwrap()
    );
    let (url, server) = serve_response(response_bytes.into_bytes()).await;
    let response = reqwest::get(url).await.expect("response headers");

    let result = consume_response(
        response,
        StreamFormat::Ndjson,
        Duration::from_secs(1),
        body.len(),
    )
    .await
    .expect("exactly-full body is complete");

    assert_eq!(result.stop, StreamStop::Complete);
    assert_eq!(result.retained_bytes, body.len());
    assert_eq!(result.items.len(), 1);
    server.await.expect("server exits after response closes");
}

#[tokio::test]
async fn cancelling_response_consumption_closes_the_body() {
    let (url, server) = serve_response(
        b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\ndata:\r\n".to_vec(),
    )
    .await;
    let response = reqwest::get(url).await.expect("response headers");
    let task = tokio::spawn(consume_response(
        response,
        StreamFormat::Sse,
        Duration::from_secs(60),
        1024,
    ));

    task.abort();

    tokio::time::timeout(Duration::from_secs(1), server)
        .await
        .expect("server observes the closed response body")
        .expect("server task exits");
}

async fn serve_response(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let address = listener.local_addr().expect("local address");
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept request");
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            if socket.read_exact(&mut byte).await.is_err() {
                return;
            }
            request.push(byte[0]);
        }
        socket.write_all(&response).await.expect("write response");
        let mut byte = [0];
        let _ = socket.read(&mut byte).await;
    });
    (format!("http://{address}"), server)
}
