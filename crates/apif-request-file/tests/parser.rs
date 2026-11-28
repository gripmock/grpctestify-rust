use apif_request_file::{BodyKind, HttpVersion, RequestKind, ScriptKind, parse};

#[test]
fn parses_ordered_http_requests_with_names_comments_headers_and_spans() {
    let source = "###\n# @name = First\n# reads a user\nGET {{host}}/users/{{id}}\nAccept: application/json\n\n\
                  ###\n# @name Second\nPOST /users\nContent-Type: application/json\n\n{\"name\":\"Ada\"}\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(parsed.requests.len(), 2);

    let first = &parsed.requests[0];
    assert_eq!(first.kind, RequestKind::Http);
    assert_eq!(first.name.as_deref(), Some("First"));
    assert_eq!(first.comments, ["reads a user"]);
    assert_eq!(first.method.as_deref(), Some("GET"));
    assert_eq!(first.target, "{{host}}/users/{{id}}");
    assert_eq!(first.headers[0].name, "Accept");
    assert_eq!(first.headers[0].value, "application/json");
    assert_eq!(
        &source[first.span.start..first.span.end],
        "###\n# @name = First\n# reads a user\nGET {{host}}/users/{{id}}\nAccept: application/json\n"
    );

    let second = &parsed.requests[1];
    assert_eq!(second.name.as_deref(), Some("Second"));
    assert_eq!(second.method.as_deref(), Some("POST"));
    assert_eq!(
        second.body.as_ref().map(|body| body.source.as_str()),
        Some("{\"name\":\"Ada\"}")
    );
}

#[test]
fn http_and_rest_fixtures_parse_to_the_same_ordered_requests() {
    let http_source = include_str!("fixtures/aliases/requests.http");
    let rest_source = include_str!("fixtures/aliases/requests.rest");
    let http = parse(http_source);
    let rest = parse(rest_source);

    assert!(http.diagnostics.is_empty(), "{:?}", http.diagnostics);
    assert!(rest.diagnostics.is_empty(), "{:?}", rest.diagnostics);
    assert_eq!(http, rest);
    assert_eq!(
        http.requests
            .iter()
            .map(|request| (
                request.name.as_deref(),
                request.method.as_deref(),
                request.target.as_str()
            ))
            .collect::<Vec<_>>(),
        [
            (
                Some("Health check"),
                Some("GET"),
                "https://example.test/health"
            ),
            (
                Some("Create item"),
                Some("POST"),
                "https://example.test/items"
            ),
        ]
    );
    assert_eq!(
        http.requests[1]
            .body
            .as_ref()
            .map(|body| body.source.as_str()),
        Some("{\"name\":\"Ada\"}")
    );
}

#[test]
fn parses_multiline_url_parts_and_keeps_the_request_source_span() {
    let source = "### Search\n# @no-redirect\nGET https://example.test/api\n  /users\n  ?active=true\n  &limit=10\nAccept: application/json\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let request = &parsed.requests[0];
    assert_eq!(request.comments, ["@no-redirect"]);
    assert_eq!(
        request.target,
        "https://example.test/api/users?active=true&limit=10"
    );
    assert_eq!(&source[request.span.start..request.span.end], source);
}

#[test]
fn parses_http_version_and_response_file_directive() {
    let source = "# @no-redirect\nGET https://example.test HTTP/2 (Prior Knowledge)\n\n>>! output/response.bin\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let request = &parsed.requests[0];
    assert_eq!(request.http_version, Some(HttpVersion::Http2PriorKnowledge));
    assert_eq!(request.target, "https://example.test");
    assert_eq!(
        request
            .response_file
            .as_ref()
            .map(|file| (file.path.as_str(), file.overwrite)),
        Some(("output/response.bin", true))
    );
    assert_eq!(request.comments, ["@no-redirect"]);
}

#[test]
fn parses_file_variables_before_requests() {
    let source =
        "@host = api.example.test\n@version = v1\nGET https://{{host}}/{{version}}/users\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(
        parsed
            .file_variables
            .iter()
            .map(|variable| (variable.name.as_str(), variable.value.as_str()))
            .collect::<Vec<_>>(),
        [("host", "api.example.test"), ("version", "v1")]
    );
    assert_eq!(parsed.requests.len(), 1);
}

#[test]
fn preserves_file_backed_body_and_opaque_scripts() {
    let source = "< {% client.global.set(\"token\", \"{{secret}}\"); %} POST /upload\n\n< ./payload.json\n\n> {% client.log(response.body); %}\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let request = &parsed.requests[0];
    assert_eq!(request.method.as_deref(), Some("POST"));
    assert_eq!(request.target, "/upload");
    assert_eq!(request.body.as_ref().unwrap().source, "< ./payload.json");
    assert_eq!(request.body.as_ref().unwrap().kind, BodyKind::File);
    assert_eq!(request.scripts.len(), 2);
    assert_eq!(
        request.scripts[0].source,
        "client.global.set(\"token\", \"{{secret}}\");"
    );
    assert_eq!(request.scripts[0].kind, ScriptKind::PreRequest);
    assert_eq!(request.scripts[1].source, "client.log(response.body);");
}

#[test]
fn parses_file_backed_pre_request_and_response_scripts() {
    let source = "< scripts/pre-request.js\nGET https://example.test\n\n> scripts/response.js\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let scripts = &parsed.requests[0].scripts;
    assert_eq!(scripts.len(), 2);
    assert_eq!(scripts[0].kind, ScriptKind::PreRequest);
    assert_eq!(scripts[0].source, "scripts/pre-request.js");
    assert_eq!(scripts[1].kind, ScriptKind::Response);
    assert_eq!(scripts[1].source, "scripts/response.js");
}

#[test]
fn parses_grpc_target_metadata_body_and_placeholders() {
    let source = "GRPC {{host}}/example.Greeter/SayHello\nAuthorization: Bearer {{token}}\n\n{\"name\":\"{{name}}\"}\n";
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let request = &parsed.requests[0];
    assert_eq!(request.kind, RequestKind::Grpc);
    assert_eq!(request.target, "{{host}}/example.Greeter/SayHello");
    assert_eq!(request.headers[0].name, "Authorization");
    assert_eq!(request.headers[0].value, "Bearer {{token}}");
    assert_eq!(
        request.body.as_ref().map(|body| body.source.as_str()),
        Some("{\"name\":\"{{name}}\"}")
    );
}

#[test]
fn parses_url_only_request_as_get() {
    let parsed = parse("https://example.test/health\n");

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(parsed.requests[0].method.as_deref(), Some("GET"));
    assert_eq!(parsed.requests[0].target, "https://example.test/health");
}

#[test]
fn parses_graphql_request_and_preserves_operation_and_variables() {
    let source = include_str!("fixtures/protocols/graphql.http");
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(parsed.requests.len(), 1);
    assert_eq!(parsed.requests[0].kind, RequestKind::Graphql);
    assert_eq!(parsed.requests[0].target, "https://example.test/graphql");
    assert_eq!(
        parsed.requests[0]
            .body
            .as_ref()
            .map(|body| body.source.as_str()),
        Some("query Greeting($name: String!) {\n  greeting(name: $name)\n}\n{\"name\":\"Ada\"}")
    );
}

#[test]
fn parses_websocket_messages_and_wait_for_server_markers() {
    let source = include_str!("fixtures/protocols/websocket.http");
    let parsed = parse(source);

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(parsed.requests.len(), 1);
    let request = &parsed.requests[0];
    assert_eq!(request.kind, RequestKind::WebSocket);
    assert_eq!(
        request
            .websocket_messages
            .iter()
            .map(|message| (message.source.as_str(), message.wait_for_server))
            .collect::<Vec<_>>(),
        [
            (r#"{"message":"first"}"#, false),
            (r#"{"message":"second"}"#, false),
            (r#"{"message":"third"}"#, true),
        ]
    );
}

#[test]
fn rejects_unknown_websocket_message_separators_at_their_source_span() {
    let source = include_str!("fixtures/protocols/invalid-websocket.http");
    let parsed = parse(source);

    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(
        parsed.diagnostics[0]
            .message
            .contains("WebSocket separator")
    );
    assert_eq!(
        &source[parsed.diagnostics[0].span.start..parsed.diagnostics[0].span.end],
        "=== wait-for-client"
    );
}

#[test]
fn preserves_an_inline_response_script_without_adding_it_to_the_target() {
    let parsed = parse("GET https://example.test/health > {% client.log(response.status); %}\n");

    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(parsed.requests[0].target, "https://example.test/health");
    assert_eq!(parsed.requests[0].scripts.len(), 1);
    assert_eq!(parsed.requests[0].scripts[0].kind, ScriptKind::Response);
    assert_eq!(
        parsed.requests[0].scripts[0].source,
        "client.log(response.status);"
    );
}

#[test]
fn reports_malformed_headers_at_their_source_span() {
    let source = "GET /users\n: value\n";
    let parsed = parse(source);

    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].message.contains("header"));
    assert_eq!(
        &source[parsed.diagnostics[0].span.start..parsed.diagnostics[0].span.end],
        ": value"
    );
}

#[test]
fn reports_header_lines_without_a_colon() {
    let source = "GET /users\nAuthorization Bearer token\n";
    let parsed = parse(source);

    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].message.contains("header"));
}

#[test]
fn reports_unsupported_request_kinds_instead_of_treating_them_as_http() {
    let source = "  WEBSOCKETS ws://localhost/events\n";
    let parsed = parse(source);

    assert!(parsed.requests.is_empty());
    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].message.contains("Unsupported"));
    assert_eq!(
        &source[parsed.diagnostics[0].span.start..parsed.diagnostics[0].span.end],
        "WEBSOCKETS"
    );
}

#[test]
fn preserves_multiline_script_text_and_reports_an_unterminated_block() {
    let source = "< {%\nclient.log(\"### is script text\");\n%}\nGET /users\n> {%\nclient.log(\"unfinished\");\n";
    let parsed = parse(source);

    assert_eq!(parsed.requests.len(), 1);
    assert_eq!(parsed.requests[0].scripts.len(), 2);
    assert_eq!(
        parsed.requests[0].scripts[0].source,
        "client.log(\"### is script text\");"
    );
    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].message.contains("Unterminated"));
}
