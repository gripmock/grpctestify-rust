use std::collections::HashMap;
use std::time::Duration;

use grpctestify::application::call::{
    CallFailure, CallFailureKind, CallInput, CallOutcome, CallProtocol, GrpcCallResult,
    HttpCallResult, execute_call, open_grpc_session,
};
use grpctestify::application::target_policy::TargetPolicy;
use serde_json::json;

#[path = "support/mod.rs"]
mod support;

#[test]
fn call_input_carries_protocol_request_headers_and_timeout() {
    let input = CallInput {
        endpoint: "/v1/users".into(),
        address: Some("127.0.0.1:8080".into()),
        protocol: CallProtocol::Http {
            method: "POST".into(),
        },
        headers: vec![("x-request-id".into(), "req-1".into())],
        body: Some(json!({"name": "Ada"})),
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: None,
        timeout: Duration::from_secs(2),
    };

    assert_eq!(
        input.protocol,
        CallProtocol::Http {
            method: "POST".into()
        }
    );
    assert_eq!(input.timeout, Duration::from_secs(2));
    assert_eq!(input.headers[0], ("x-request-id".into(), "req-1".into()));
    assert_eq!(input.body, Some(json!({"name": "Ada"})));
}

#[test]
fn http_result_retains_status_headers_and_body() {
    let result = CallOutcome::Http(HttpCallResult {
        status: 201,
        headers: HashMap::from([("content-type".into(), "application/json".into())]),
        raw_headers: vec![("content-type".into(), "application/json".into())],
        body: json!({"id": "u-1"}),
        raw_body: r#"{"id":"u-1"}"#.into(),
        raw_body_bytes: br#"{"id":"u-1"}"#.to_vec(),
        duration_ms: 3,
        stream_stop: None,
    });

    let CallOutcome::Http(result) = result else {
        panic!("expected HTTP result");
    };
    assert_eq!(result.status, 201);
    assert_eq!(result.headers["content-type"], "application/json");
    assert_eq!(result.body, json!({"id": "u-1"}));
    assert_eq!(result.raw_body, r#"{"id":"u-1"}"#);
}

#[test]
fn grpc_result_retains_messages_status_headers_and_trailers() {
    let result = CallOutcome::Grpc(GrpcCallResult {
        messages: vec![json!({"id": "u-1"})],
        message_offsets_ms: vec![3],
        status: Some(CallFailure {
            kind: CallFailureKind::Protocol,
            code: Some(5),
            message: "not found".into(),
        }),
        headers: HashMap::from([("x-request-id".into(), "req-1".into())]),
        trailers: HashMap::from([("grpc-status".into(), "5".into())]),
        shape: Some("unary".into()),
        duration_ms: 3,
    });

    let CallOutcome::Grpc(result) = result else {
        panic!("expected gRPC result");
    };
    assert_eq!(result.messages, vec![json!({"id": "u-1"})]);
    assert_eq!(
        result.status.as_ref().and_then(|status| status.code),
        Some(5)
    );
    assert_eq!(result.headers["x-request-id"], "req-1");
    assert_eq!(result.trailers["grpc-status"], "5");
}

#[test]
fn timeout_is_distinct_from_protocol_failure() {
    let result = CallOutcome::Failure(CallFailure {
        kind: CallFailureKind::Timeout,
        code: None,
        message: "deadline exceeded".into(),
    });

    let CallOutcome::Failure(failure) = result else {
        panic!("expected failure result");
    };
    assert_eq!(failure.kind, CallFailureKind::Timeout);
    assert_eq!(failure.code, None);
}

#[tokio::test]
async fn http_call_returns_status_headers_and_body() {
    use axum::{Json, Router, http::StatusCode, routing::post};

    let app = Router::new().route(
        "/users",
        post(|| async {
            (
                StatusCode::CREATED,
                [("x-request-id", "req-1")],
                Json(json!({"id": "u-1"})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let result = execute_call(CallInput {
        endpoint: "/users".into(),
        address: Some(address),
        protocol: CallProtocol::Http {
            method: "POST".into(),
        },
        headers: vec![],
        body: None,
        http_raw_body: Some(r#"{ "name": "Ada" }"#.into()),
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: None,
        timeout: Duration::from_secs(2),
    })
    .await;

    let CallOutcome::Http(result) = result else {
        panic!("expected HTTP result");
    };
    assert_eq!(result.status, 201);
    assert_eq!(result.headers["x-request-id"], "req-1");
    assert_eq!(result.body, json!({"id": "u-1"}));
    assert_eq!(result.raw_body, r#"{"id":"u-1"}"#);
}

#[tokio::test]
async fn http_call_preserves_binary_raw_body_bytes() {
    use axum::{Router, body::Bytes, routing::post};
    use std::sync::{Arc, Mutex};

    let received = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().route(
        "/binary",
        post({
            let received = received.clone();
            move |body: Bytes| {
                let received = received.clone();
                async move {
                    *received.lock().unwrap() = body.to_vec();
                    "ok"
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let body = vec![0x00, 0x80, 0xff, 0x41];

    let result = execute_call(CallInput {
        endpoint: "/binary".into(),
        address: Some(address),
        protocol: CallProtocol::Http {
            method: "POST".into(),
        },
        headers: vec![("content-type".into(), "application/octet-stream".into())],
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: Some(body.clone()),
        follow_redirects: false,
        grpc_options: None,
        network_policy: None,
        timeout: Duration::from_secs(2),
    })
    .await;

    assert!(matches!(result, CallOutcome::Http(_)));
    assert_eq!(*received.lock().unwrap(), body);
}

#[tokio::test]
async fn grpc_call_returns_messages_and_trailers() {
    let address = support::spawn_health_server().await;

    let result = execute_call(CallInput {
        endpoint: "grpc.health.v1.Health/Check".into(),
        address: Some(address),
        protocol: CallProtocol::Grpc,
        headers: vec![],
        body: Some(json!({"service": ""})),
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: None,
        timeout: Duration::from_secs(2),
    })
    .await;

    let CallOutcome::Grpc(result) = result else {
        panic!("expected gRPC result");
    };
    assert_eq!(result.messages, vec![json!({"status": "SERVING"})]);
    assert!(result.status.is_none());
    assert_eq!(result.trailers["grpc-status"], "0");
}

#[tokio::test]
async fn grpc_protocol_error_is_returned_as_status() {
    let address = support::spawn_health_server().await;

    let result = execute_call(CallInput {
        endpoint: "grpc.health.v1.Health/Check".into(),
        address: Some(address),
        protocol: CallProtocol::Grpc,
        headers: vec![],
        body: Some(json!({"service": "missing"})),
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: None,
        timeout: Duration::from_secs(2),
    })
    .await;

    let CallOutcome::Grpc(result) = result else {
        panic!("expected structured gRPC result");
    };
    assert_eq!(
        result.status.as_ref().map(|status| status.kind.clone()),
        Some(CallFailureKind::Protocol)
    );
    assert_eq!(
        result.status.as_ref().and_then(|status| status.code),
        Some(5)
    );
}

#[tokio::test]
async fn http_call_deadline_returns_timeout_failure() {
    use axum::{Router, routing::get};

    let app = Router::new().route(
        "/hang",
        get(|| async { std::future::pending::<String>().await }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let result = execute_call(CallInput {
        endpoint: "/hang".into(),
        address: Some(address),
        protocol: CallProtocol::Http {
            method: "GET".into(),
        },
        headers: vec![],
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: None,
        timeout: Duration::from_millis(30),
    })
    .await;

    let CallOutcome::Failure(failure) = result else {
        panic!("expected timeout failure");
    };
    assert_eq!(failure.kind, CallFailureKind::Timeout);
}

#[tokio::test]
async fn http_call_can_return_redirect_without_following_it() {
    use axum::{Router, response::Redirect, routing::get};

    let app = Router::new()
        .route("/redirect", get(|| async { Redirect::temporary("/final") }))
        .route("/final", get(|| async { "followed" }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let result = execute_call(CallInput {
        endpoint: "/redirect".into(),
        address: Some(address),
        protocol: CallProtocol::Http {
            method: "GET".into(),
        },
        headers: vec![],
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: true,
        grpc_options: None,
        network_policy: Some(TargetPolicy::new(Vec::<String>::new()).expect("policy")),
        timeout: Duration::from_secs(2),
    })
    .await;

    let CallOutcome::Http(result) = result else {
        panic!("expected HTTP result");
    };
    assert_eq!(result.status, 307);
}

#[tokio::test]
async fn policy_rejects_a_non_loopback_http_target_before_connecting() {
    let result = execute_call(CallInput {
        endpoint: "/".into(),
        address: Some("http://203.0.113.8:443".into()),
        protocol: CallProtocol::Http {
            method: "GET".into(),
        },
        headers: vec![],
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: Some(TargetPolicy::new(Vec::<String>::new()).expect("policy")),
        timeout: Duration::from_secs(2),
    })
    .await;

    let CallOutcome::Failure(failure) = result else {
        panic!("expected target policy rejection");
    };
    assert!(
        failure.message.contains("not allowlisted"),
        "{}",
        failure.message
    );
}

#[tokio::test]
async fn grpc_stream_session_rejects_a_policy_denied_target_before_connecting() {
    let result = open_grpc_session(CallInput {
        endpoint: "example.Service/Call".into(),
        address: Some("203.0.113.8:443".into()),
        protocol: CallProtocol::Grpc,
        headers: vec![],
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: Some(TargetPolicy::new(Vec::<String>::new()).expect("policy")),
        timeout: Duration::from_secs(2),
    })
    .await;

    let Err(failure) = result else {
        panic!("expected target policy rejection");
    };
    assert_eq!(failure.kind, CallFailureKind::Transport);
    assert!(failure.message.contains("not allowlisted"));
}

#[tokio::test]
async fn call_results_do_not_repeat_sensitive_request_header_values() {
    use axum::{Router, http::HeaderMap, routing::get};

    let app = Router::new().route(
        "/echo",
        get(|headers: HeaderMap| async move {
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let result = execute_call(CallInput {
        endpoint: "/echo".into(),
        address: Some(address),
        protocol: CallProtocol::Http {
            method: "GET".into(),
        },
        headers: vec![("authorization".into(), "Bearer private-token".into())],
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: None,
        network_policy: Some(TargetPolicy::new(Vec::<String>::new()).expect("policy")),
        timeout: Duration::from_secs(2),
    })
    .await;

    let CallOutcome::Http(result) = result else {
        panic!("expected HTTP result");
    };
    assert_eq!(result.body, json!("[REDACTED]"));
    assert_eq!(result.raw_body, "[REDACTED]");
}
