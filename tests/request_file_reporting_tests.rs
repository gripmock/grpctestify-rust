use std::{
    io::{Read, Write},
    net::TcpListener,
    process::Command,
    thread,
};

#[test]
fn request_file_failures_keep_request_identity_in_reports_and_exit_nonzero() {
    let directory = tempfile::tempdir().unwrap();
    let parse_error = directory.path().join("parse-error.http");
    let transport_error = directory.path().join("transport-error.http");
    let script_error = directory.path().join("script-error.http");
    let named_test_error = directory.path().join("named-test-error.http");
    let report_dir = directory.path().join("reports");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let unavailable_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let unavailable_address = unavailable_listener.local_addr().unwrap();
    drop(unavailable_listener);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        let _ = stream.read(&mut request).unwrap();
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
            )
            .unwrap();
    });

    std::fs::write(
        &parse_error,
        "### invalid separator\nWEBSOCKET ws://example.test/events\n\n\
         {\"message\":\"first\"}\n=== wait-for-client\n",
    )
    .unwrap();
    std::fs::write(
        &transport_error,
        format!("### unreachable service\nGET http://{unavailable_address}/health\n"),
    )
    .unwrap();
    std::fs::write(
        &script_error,
        format!(
            "### pre-request failure\n< {{% throw new Error('hook failed'); %}}\n\
             GET http://{unavailable_address}/unused\n"
        ),
    )
    .unwrap();
    std::fs::write(
        &named_test_error,
        format!(
            "### named response test\nGET http://{address}/health\n\
             > {{% client.test('body is rejected', () => client.assert(response.body.ok === false)); %}}\n"
        ),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args([
            "run",
            "--parallel",
            "1",
            "--progress",
            "none",
            "--log-format",
            "json,junit",
            "--log-output",
        ])
        .arg(&report_dir)
        .arg(&parse_error)
        .arg(&transport_error)
        .arg(&script_error)
        .arg(&named_test_error)
        .output()
        .expect("run CLI");

    server.join().unwrap();
    assert!(
        !output.status.success(),
        "a failed request must fail the CLI run"
    );

    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(report_dir.join("json.json")).unwrap()).unwrap();
    let tests = json["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 4);
    let parser_test = tests
        .iter()
        .find(|test| {
            test["error_message"]
                .as_str()
                .is_some_and(|message| message.contains("Request-file parse error"))
        })
        .unwrap();
    assert!(
        parser_test["id"]
            .as_str()
            .unwrap()
            .contains("#[request=1 name=invalid separator line=1]"),
        "parser failure should retain its request identity: {}",
        parser_test["id"]
    );
    let named_test = |name: &str| {
        tests
            .iter()
            .find(|test| {
                test["name"]
                    .as_str()
                    .is_some_and(|value| value.contains(name))
            })
            .unwrap()
    };
    assert_eq!(named_test("unreachable service")["outcome"], "failed");
    assert_eq!(named_test("pre-request failure")["outcome"], "failed");
    assert_eq!(
        named_test("named response test")["assertion_diagnostics"][0]["expression"],
        "body is rejected"
    );
    assert_eq!(named_test("named response test")["outcome"], "failed");

    let junit = std::fs::read_to_string(report_dir.join("junit.xml")).unwrap();
    assert!(junit.contains("invalid separator"));
    assert!(junit.contains("unreachable service"));
    assert!(junit.contains("pre-request failure"));
    assert!(junit.contains("body is rejected"));
}
