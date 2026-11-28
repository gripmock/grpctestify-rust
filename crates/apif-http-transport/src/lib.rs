use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub use reqwest::cookie::Jar as CookieJar;
pub mod stream;

#[cfg(test)]
mod stream_tests;

pub const STATUS_HEADER: &str = ":status";
pub const URL_HEADER: &str = ":url";
pub const FOLLOW_REDIRECTS_OPTION: &str = "follow_redirects";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpVersion {
    Http11,
    Http2,
    Http2PriorKnowledge,
}

#[derive(Clone, Default)]
pub struct HttpRequestOptions {
    pub connect_timeout: Option<Duration>,
    pub version: Option<HttpVersion>,
    pub cookie_jar: Option<Arc<CookieJar>>,
    pub stream: Option<stream::HttpStreamOptions>,
}

pub struct HttpCall {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub follow_redirects: bool,
    pub options: HttpRequestOptions,
}

pub struct HttpAnswer {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub raw_headers: Vec<(String, String)>,
    pub request_body_bytes: u64,
    pub body: Value,
    pub raw_body: String,
    pub raw_body_bytes: Vec<u8>,
    pub duration_ms: u64,
    pub stream_stop: Option<stream::StreamStop>,
}

static STAYING_CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())
});

static FOLLOWING_CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .build()
        .map_err(|e| e.to_string())
});

fn client_for(follow_redirects: bool) -> Result<&'static reqwest::Client, String> {
    let built = if follow_redirects {
        &*FOLLOWING_CLIENT
    } else {
        &*STAYING_CLIENT
    };
    built.as_ref().map_err(Clone::clone)
}

pub fn parse_follow_redirects(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub fn url_for(address: Option<&str>, path: &str) -> String {
    let path = path.trim();
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    let base = address.unwrap_or("").trim().trim_end_matches('/');
    if base.is_empty() {
        return path.to_string();
    }
    let base = if base.contains("://") {
        base.to_string()
    } else {
        format!("http://{base}")
    };
    if path.is_empty() {
        base
    } else if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

pub fn body_of(text: &str) -> Value {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(text.to_string()))
}

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers
        .iter()
        .any(|(k, _)| k.trim().eq_ignore_ascii_case(name))
}

fn is_form_field(segment: &str) -> bool {
    let Some((key, value)) = segment.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && !value.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '[' | ']'))
}

pub fn content_type_of(body: &str) -> &'static str {
    let trimmed = body.trim();
    if serde_json::from_str::<Value>(trimmed).is_ok() {
        return "application/json";
    }
    if trimmed.starts_with("<?xml") || trimmed.starts_with('<') {
        return "application/xml";
    }
    if !trimmed.is_empty()
        && trimmed.lines().count() == 1
        && trimmed.contains('=')
        && !trimmed.contains(' ')
        && trimmed.split('&').all(is_form_field)
    {
        return "application/x-www-form-urlencoded";
    }
    "text/plain"
}

pub async fn send(call: HttpCall) -> Result<HttpAnswer, String> {
    send_inner(call, None).await
}

pub async fn send_resolved(
    call: HttpCall,
    addresses: Vec<std::net::SocketAddr>,
) -> Result<HttpAnswer, String> {
    send_inner(call, Some(addresses)).await
}

async fn send_inner(
    call: HttpCall,
    resolved_addresses: Option<Vec<std::net::SocketAddr>>,
) -> Result<HttpAnswer, String> {
    let method = reqwest::Method::from_bytes(call.method.as_bytes())
        .map_err(|_| format!("{} is not a usable HTTP method", call.method))?;

    if !call.url.contains("://") {
        return Err(format!(
            "no address for {}: an HTTP call needs a target with a scheme — this file's ADDRESS, or the environment's written as `http://host:port`",
            call.url
        ));
    }

    if let Some(scheme) = call.url.split("://").next()
        && scheme != call.url
        && scheme != "http"
        && scheme != "https"
    {
        return Err(format!(
            "{scheme}:// is not a scheme this transport dials — an HTTP test goes over http:// or https://"
        ));
    }

    let client = if resolved_addresses.is_some()
        || call.options.connect_timeout.is_some()
        || call.options.version.is_some()
        || call.options.cookie_jar.is_some()
    {
        let mut builder = reqwest::Client::builder().redirect(if call.follow_redirects {
            reqwest::redirect::Policy::limited(10)
        } else {
            reqwest::redirect::Policy::none()
        });
        if let Some(timeout) = call.options.connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        match call.options.version {
            Some(HttpVersion::Http11) => builder = builder.http1_only(),
            Some(HttpVersion::Http2PriorKnowledge) => builder = builder.http2_prior_knowledge(),
            Some(HttpVersion::Http2) | None => {}
        }
        if let Some(cookie_jar) = &call.options.cookie_jar {
            builder = builder.cookie_provider(cookie_jar.clone());
        }
        if let Some(addresses) = resolved_addresses {
            let host = reqwest::Url::parse(&call.url)
                .map_err(|_| "invalid HTTP URL".to_string())?
                .host_str()
                .ok_or_else(|| "HTTP URL has no host".to_string())?
                .to_string();
            builder = builder
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(&host, &addresses);
        }
        builder.build().map_err(|error| error.to_string())?
    } else {
        client_for(call.follow_redirects)?.clone()
    };

    send_with_client(call, method, client).await
}

async fn send_with_client(
    call: HttpCall,
    method: reqwest::Method,
    client: reqwest::Client,
) -> Result<HttpAnswer, String> {
    let request_body_bytes = call.body.as_ref().map_or(0, |body| body.len() as u64);
    let mut request = client.request(method, &call.url).timeout(call.timeout);
    if let Some(version) = call.options.version {
        request = request.version(match version {
            HttpVersion::Http11 => reqwest::Version::HTTP_11,
            HttpVersion::Http2 | HttpVersion::Http2PriorKnowledge => reqwest::Version::HTTP_2,
        });
    }
    for (name, value) in &call.headers {
        if name.trim().eq_ignore_ascii_case("content-length") {
            continue;
        }
        let header = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("{name:?} is not a usable header name"))?;
        let header_value = reqwest::header::HeaderValue::from_str(value)
            .map_err(|_| format!("the value of {name} is not one a header can carry"))?;
        request = request.header(header, header_value);
    }
    if let Some(body) = call.body {
        if !has_header(&call.headers, "content-type") {
            let content_type = std::str::from_utf8(&body)
                .map(content_type_of)
                .unwrap_or("application/octet-stream");
            request = request.header("content-type", content_type);
        }
        request = request.body(body);
    }

    let started = std::time::Instant::now();
    let response = request.send().await.map_err(|e| describe(&call.url, e))?;
    let status = response.status().as_u16();

    let raw_headers = response
        .headers()
        .keys()
        .flat_map(|name| {
            response
                .headers()
                .get_all(name)
                .iter()
                .filter_map(move |value| {
                    value
                        .to_str()
                        .ok()
                        .map(|value| (name.to_string(), value.to_string()))
                })
        })
        .collect::<Vec<_>>();
    let mut headers: HashMap<String, String> = raw_headers.iter().cloned().collect();
    headers.insert(STATUS_HEADER.to_string(), status.to_string());
    let landed = response.url().as_str().to_string();
    if landed != call.url {
        headers.insert(URL_HEADER.to_string(), landed);
    }

    if let Some(options) = call.options.stream {
        let streamed = stream::consume_response(
            response,
            options.format,
            options.deadline,
            options.retention_limit_bytes,
        )
        .await?;
        let body = Value::Array(
            streamed
                .items
                .into_iter()
                .map(stream::StreamItem::into_value)
                .collect(),
        );
        let raw_body = body.to_string();
        return Ok(HttpAnswer {
            status,
            headers,
            raw_headers,
            request_body_bytes,
            raw_body_bytes: raw_body.as_bytes().to_vec(),
            raw_body,
            body,
            duration_ms: started.elapsed().as_millis() as u64,
            stream_stop: Some(streamed.stop),
        });
    }

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let raw_body_bytes = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
    let text = response_text(&raw_body_bytes, content_type.as_deref());
    Ok(HttpAnswer {
        status,
        headers,
        raw_headers,
        request_body_bytes,
        body: body_of(&text),
        raw_body: text,
        raw_body_bytes,
        duration_ms: started.elapsed().as_millis() as u64,
        stream_stop: None,
    })
}

fn response_text(bytes: &[u8], content_type: Option<&str>) -> String {
    if let Some((encoding, bom_length)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode(&bytes[bom_length..]).0.into_owned();
    }
    let charset = content_type.and_then(|value| {
        value.split(';').skip(1).find_map(|parameter| {
            let (name, value) = parameter.trim().split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| value.trim().trim_matches('"'))
        })
    });
    charset
        .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8)
        .decode(bytes)
        .0
        .into_owned()
}

fn describe(url: &str, error: reqwest::Error) -> String {
    let url = safe_url(url);
    if error.is_timeout() {
        return format!("{url} did not answer in time");
    }
    let cause = deepest_cause(&error);
    match (error.is_connect(), cause) {
        (true, Some(cause)) => format!("Could not reach {url}: {cause}"),
        (true, None) => format!("Could not reach {url}"),
        (false, Some(cause)) => format!("{url} did not answer: {cause}"),
        (false, None) => error.to_string(),
    }
}

fn safe_url(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return "<invalid URL>".to_string();
    };
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    parsed.to_string()
}

fn deepest_cause(error: &dyn std::error::Error) -> Option<String> {
    let mut cause = error.source()?;
    while let Some(next) = cause.source() {
        cause = next;
    }
    Some(cause.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(url: String) -> HttpCall {
        HttpCall {
            method: "GET".to_string(),
            url,
            headers: Vec::new(),
            body: None,
            timeout: std::time::Duration::from_secs(5),
            follow_redirects: false,
            options: HttpRequestOptions::default(),
        }
    }

    async fn serve_once(
        response: &'static [u8],
    ) -> (String, std::sync::Arc<tokio::sync::Mutex<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
        let recorder = seen.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = tokio::io::AsyncReadExt::read(&mut socket, &mut buf)
                .await
                .unwrap_or(0);
            *recorder.lock().await = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response).await;
        });
        (format!("http://{addr}"), seen)
    }

    #[test]
    fn an_address_keeps_the_scheme_it_names() {
        assert_eq!(url_for(Some("ftp://host"), "/a"), "ftp://host/a");
        assert_eq!(url_for(Some("host:9000"), "/a"), "http://host:9000/a");
    }

    #[tokio::test]
    async fn a_header_that_cannot_be_built_is_named() {
        let mut request = call("http://127.0.0.1:1/a".to_string());
        request.headers.push((String::new(), "x".to_string()));
        let err = send(request)
            .await
            .err()
            .expect("an empty header name is refused");
        assert!(err.contains("is not a usable header name"), "{err}");
    }

    #[tokio::test]
    async fn a_hand_written_content_length_is_not_sent() {
        let (origin, seen) = serve_once(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
        let mut request = call(format!("{origin}/x"));
        request
            .headers
            .push(("content-length".to_string(), "999".to_string()));
        request
            .headers
            .push(("x-mine".to_string(), "ok".to_string()));
        let _ = send(request).await;

        let request = seen.lock().await.clone();
        assert!(
            request.contains("x-mine: ok"),
            "the rest of the headers travel: {request}"
        );
        assert!(
            !request.to_lowercase().contains("content-length: 999"),
            "the length the file named is not sent: {request}"
        );
    }

    #[tokio::test]
    async fn a_binary_request_body_reaches_the_server_byte_for_byte() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let expected = vec![0x00, 0x80, 0xff, 0x41];
        let expected_for_server = expected.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            loop {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                headers.push(byte[0]);
                if headers.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut body = vec![0; content_length];
            socket.read_exact(&mut body).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            body
        });

        let mut request = call(format!("http://{address}/binary"));
        request.method = "POST".to_string();
        request.headers.push((
            "content-type".to_string(),
            "application/octet-stream".to_string(),
        ));
        request.body = Some(expected.clone());
        let answer = send(request).await.unwrap();

        assert_eq!(server.await.unwrap(), expected_for_server);
        assert_eq!(answer.request_body_bytes, expected.len() as u64);
        assert_eq!(answer.raw_body_bytes.len(), 0);
    }

    #[tokio::test]
    async fn headers_travel_in_the_order_the_file_wrote_them() {
        let (origin, seen) = serve_once(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
        let mut request = call(format!("{origin}/x"));
        for name in [
            "x-zulu",
            "x-alpha",
            "x-mike",
            "x-bravo",
            "x-yankee",
            "x-charlie",
        ] {
            request.headers.push((name.to_string(), "1".to_string()));
        }
        let _ = send(request).await;

        let request = seen.lock().await.clone();
        let positions: Vec<usize> = [
            "x-zulu",
            "x-alpha",
            "x-mike",
            "x-bravo",
            "x-yankee",
            "x-charlie",
        ]
        .iter()
        .map(|name| {
            request
                .find(name)
                .unwrap_or_else(|| panic!("{name}: {request}"))
        })
        .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "headers left in file order: {request}"
        );
    }

    #[tokio::test]
    async fn a_redirect_is_the_answer_unless_the_call_asks_to_follow() {
        let (origin, _) =
            serve_once(b"HTTP/1.1 302 Found\r\nlocation: /elsewhere\r\ncontent-length: 0\r\n\r\n")
                .await;
        let answer = send(call(format!("{origin}/start")))
            .await
            .expect("the 302 is an answer");
        assert_eq!(answer.status, 302);
        assert_eq!(
            answer.headers.get("location").map(String::as_str),
            Some("/elsewhere")
        );
        assert!(!answer.headers.contains_key(URL_HEADER));
    }

    #[tokio::test]
    async fn a_resolved_address_is_used_instead_of_resolving_the_hostname_again() {
        let (origin, _) = serve_once(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
        let address: std::net::SocketAddr = origin
            .strip_prefix("http://")
            .expect("test origin")
            .parse()
            .expect("socket address");
        let call = call(format!("http://pinned.invalid:{}/", address.port()));

        let answer = send_resolved(call, vec![address])
            .await
            .expect("pinned local address");

        assert_eq!(answer.status, 200);
    }

    #[test]
    fn transport_error_urls_do_not_expose_credentials_or_query_values() {
        assert_eq!(
            safe_url("https://user:secret@example.test/path?token=hidden"),
            "https://example.test/path"
        );
    }

    #[tokio::test]
    async fn following_a_redirect_lands_where_it_points() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = tokio::io::AsyncReadExt::read(&mut socket, &mut buf)
                    .await
                    .unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let response: &[u8] = if request.starts_with("GET /start") {
                    b"HTTP/1.1 302 Found\r\nlocation: /landed\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\ncontent-length: 14\r\nconnection: close\r\n\r\n{\"here\": true}"
                };
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response).await;
            }
        });

        let mut request = call(format!("http://{addr}/start"));
        request.follow_redirects = true;
        let answer = send(request).await.expect("followed");
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body, serde_json::json!({"here": true}));
        assert_eq!(
            answer.headers.get(URL_HEADER).map(String::as_str),
            Some(format!("http://{addr}/landed").as_str())
        );
    }

    #[tokio::test]
    async fn a_request_cookie_jar_keeps_response_cookies_for_later_calls() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let server_seen = seen.clone();
        let server = tokio::spawn(async move {
            for index in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).await.unwrap();
                    request.push(byte[0]);
                    if request.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                server_seen
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(request).unwrap().to_ascii_lowercase());
                let response: &[u8] = if index == 0 {
                    b"HTTP/1.1 200 OK\r\nset-cookie: session=abc; Path=/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                };
                socket.write_all(response).await.unwrap();
            }
        });

        let jar = Arc::new(CookieJar::default());
        let mut first = call(format!("http://{address}/first"));
        first.options.cookie_jar = Some(jar.clone());
        send(first).await.unwrap();
        let mut second = call(format!("http://{address}/second"));
        second.options.cookie_jar = Some(jar);
        send(second).await.unwrap();
        server.await.unwrap();

        assert!(
            seen.lock().unwrap()[1].contains("cookie: session=abc"),
            "later request should carry the stored cookie: {:?}",
            seen.lock().unwrap()[1]
        );
    }

    #[tokio::test]
    async fn http2_prior_knowledge_sends_the_protocol_preface() {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut preface = [0; 24];
            socket.read_exact(&mut preface).await.unwrap();
            preface
        });
        let mut request = call(format!("http://{address}/h2"));
        request.options.version = Some(HttpVersion::Http2PriorKnowledge);
        let _ = send(request).await;

        assert_eq!(server.await.unwrap(), *b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
    }

    #[tokio::test]
    async fn http11_requests_use_http11_on_the_wire() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            request
                .split(|byte| *byte == b'\n')
                .next()
                .map(|line| String::from_utf8_lossy(line).trim().to_string())
                .unwrap()
        });
        let mut request = call(format!("http://{address}/http11"));
        request.options.version = Some(HttpVersion::Http11);

        send(request).await.unwrap();

        assert_eq!(server.await.unwrap(), "GET /http11 HTTP/1.1");
    }

    #[tokio::test]
    async fn explicit_http2_does_not_downgrade_plain_http_to_http11() {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 64];
            let length = socket.read(&mut request).await.unwrap();
            request[..length].to_vec()
        });
        let mut request = call(format!("http://{address}/h2"));
        request.options.version = Some(HttpVersion::Http2);
        request.timeout = Duration::from_millis(100);
        let result = send(request).await;
        let request = server.await.unwrap();

        assert!(result.is_err());
        assert!(!request.starts_with(b"GET /h2 HTTP/1.1"));
    }

    #[tokio::test]
    async fn explicit_http2_uses_tls_alpn_and_returns_an_http2_response() {
        use std::sync::Arc;
        use tokio_rustls::TlsAcceptor;
        use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

        let certificate = include_bytes!("../../../tests/fixtures/grpc-authority-cert.pem");
        let private_key = include_bytes!("../../../tests/fixtures/grpc-authority-key.pem");
        let certificates = CertificateDer::pem_slice_iter(certificate)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let private_key = PrivateKeyDer::from_pem_slice(private_key).unwrap();
        let mut server_config = tokio_rustls::rustls::ServerConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certificates, private_key)
        .unwrap();
        server_config.alpn_protocols = vec![b"h2".to_vec()];

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (negotiated_tx, negotiated_rx) = tokio::sync::oneshot::channel();
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(socket).await.unwrap();
            let alpn = stream.get_ref().1.alpn_protocol().unwrap().to_vec();
            let mut connection = h2::server::handshake(stream).await.unwrap();
            let (request, mut respond) = connection.accept().await.unwrap().unwrap();
            let version = request.version();
            let response = http::Response::builder().status(200).body(()).unwrap();
            respond.send_response(response, true).unwrap();
            let _ = negotiated_tx.send((alpn, version));
            while let Some(result) = connection.accept().await {
                if result.is_err() {
                    break;
                }
            }
        });
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        let mut request = call(format!("https://{address}/h2"));
        request.options.version = Some(HttpVersion::Http2);

        let answer = send_with_client(request, reqwest::Method::GET, client)
            .await
            .unwrap();
        let (alpn, version) = negotiated_rx.await.unwrap();
        server.abort();
        let _ = server.await;

        assert_eq!(answer.status, 200);
        assert_eq!(alpn, b"h2");
        assert_eq!(version, reqwest::Version::HTTP_2);
    }

    #[tokio::test]
    async fn request_timeout_covers_the_response_wait() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let _ = accepted_tx.send(());
            let _ = release_rx.await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await;
        });
        let mut request = call(format!("http://{address}/slow"));
        request.timeout = Duration::from_millis(30);
        let sending = tokio::spawn(send(request));

        let _ = accepted_rx.await;
        let result = sending.await.unwrap();
        let _ = release_tx.send(());
        server.await.unwrap();

        let Err(error) = result else {
            panic!("request should time out before the server responds");
        };
        assert!(error.contains("did not answer in time"));
    }

    #[test]
    fn the_follow_redirects_option_reads_like_the_other_booleans() {
        assert_eq!(parse_follow_redirects("true"), Some(true));
        assert_eq!(parse_follow_redirects(" Yes "), Some(true));
        assert_eq!(parse_follow_redirects("0"), Some(false));
        assert_eq!(parse_follow_redirects("sometimes"), None);
    }

    #[tokio::test]
    async fn a_scheme_this_transport_cannot_dial_says_so() {
        let err = send(call("ftp://host/a".to_string()))
            .await
            .err()
            .expect("ftp is not dialled");
        assert!(err.contains("ftp:// is not a scheme"), "{err}");
    }

    #[test]
    fn an_absolute_url_is_used_as_written() {
        assert_eq!(
            url_for(Some("localhost:9000"), "https://api.example.com/v1/users"),
            "https://api.example.com/v1/users"
        );
    }

    #[test]
    fn a_path_is_joined_to_the_address() {
        assert_eq!(
            url_for(Some("https://api.example.com"), "/v1/users"),
            "https://api.example.com/v1/users"
        );
        assert_eq!(
            url_for(Some("https://api.example.com/"), "v1/users"),
            "https://api.example.com/v1/users"
        );
    }

    #[test]
    fn an_address_without_a_scheme_is_http() {
        assert_eq!(
            url_for(Some("localhost:8080"), "/health"),
            "http://localhost:8080/health"
        );
    }

    #[test]
    fn a_path_alone_stays_a_path() {
        assert_eq!(url_for(None, "/v1/users"), "/v1/users");
    }

    #[test]
    fn a_body_says_what_it_is_when_the_file_does_not() {
        assert_eq!(content_type_of("{\"a\": 1}"), "application/json");
        assert_eq!(content_type_of("[1, 2]"), "application/json");
        assert_eq!(
            content_type_of("name=Ada&age=36"),
            "application/x-www-form-urlencoded"
        );
        assert_eq!(
            content_type_of("<?xml version=\"1.0\"?><a/>"),
            "application/xml"
        );
        assert_eq!(content_type_of("<html></html>"), "application/xml");
        assert_eq!(content_type_of("just some words"), "text/plain");
    }

    #[test]
    fn a_bare_scalar_is_json_when_it_parses_as_one() {
        assert_eq!(content_type_of("123"), "application/json");
        assert_eq!(content_type_of("true"), "application/json");
        assert_eq!(content_type_of("null"), "application/json");
        assert_eq!(content_type_of("\"quoted\""), "application/json");
        assert_eq!(content_type_of("2024-06-15"), "text/plain");
        assert_eq!(content_type_of("hello"), "text/plain");
    }

    #[test]
    fn a_form_value_may_carry_its_own_equals_sign() {
        assert_eq!(
            content_type_of("token=aGVsbG8="),
            "application/x-www-form-urlencoded",
            "base64 padding is a form value, not prose"
        );
        assert_eq!(
            content_type_of("a=1&sig=YWJj==&b=2"),
            "application/x-www-form-urlencoded"
        );
        assert_eq!(
            content_type_of("q=rust&page[size]=10"),
            "application/x-www-form-urlencoded"
        );
    }

    #[test]
    fn a_stray_equals_sign_is_not_a_form() {
        assert_eq!(content_type_of("abc="), "text/plain");
        assert_eq!(content_type_of("=abc"), "text/plain");
        assert_eq!(content_type_of("a=b&nonsense"), "text/plain");
    }

    #[test]
    fn a_body_that_is_json_is_json_and_the_rest_is_text() {
        assert_eq!(body_of(" {\"a\": 1} "), serde_json::json!({"a": 1}));
        assert_eq!(body_of("hello"), Value::String("hello".to_string()));
        assert_eq!(body_of("   "), Value::Null);
    }
}

#[cfg(test)]
mod no_target {
    use super::*;

    #[tokio::test]
    async fn a_call_with_no_address_says_what_is_missing() {
        let error = send(HttpCall {
            method: "GET".to_string(),
            url: "/v1/users".to_string(),
            headers: Vec::new(),
            body: None,
            timeout: std::time::Duration::from_secs(1),
            follow_redirects: false,
            options: HttpRequestOptions::default(),
        })
        .await
        .err()
        .expect("refused");
        assert!(error.contains("no address for /v1/users"), "{error}");
        assert!(error.contains("ADDRESS"), "{error}");
    }
}
