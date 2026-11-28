use crate::{
    ast::{
        Body, BodyKind, Diagnostic, FileVariable, Header, HttpVersion, ParsedFile, Request,
        RequestKind, ResponseFile, ScriptKind, Span, WebSocketMessage,
    },
    scanner::{Line, consume_script, script_marker, script_marker_for_kind, source_lines},
};

pub fn parse(source: &str) -> ParsedFile {
    let lines = source_lines(source);
    let mut parsed = ParsedFile::default();
    let mut chunk_start = 0;
    let mut in_script = false;

    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.text.trim();
        if !in_script && trimmed.starts_with("###") {
            if chunk_start < index {
                parse_chunk(source, &lines[chunk_start..index], &mut parsed);
            }
            chunk_start = index;
        }
        update_script_state(trimmed, &mut in_script);
    }

    if chunk_start < lines.len() {
        parse_chunk(source, &lines[chunk_start..], &mut parsed);
    }

    parsed
}

fn update_script_state(line: &str, in_script: &mut bool) {
    if *in_script && line.contains("%}") {
        *in_script = false;
    } else if let Some((_, marker_start)) = script_marker(line) {
        *in_script = !line[marker_start..].contains("%}");
    }
}

fn parse_chunk(source: &str, lines: &[Line<'_>], parsed: &mut ParsedFile) {
    let mut index = 0;
    let mut name = None;
    let mut comments = Vec::new();
    let mut scripts = Vec::new();
    let mut inline_request_line = None;

    if let Some(separator) = lines.first()
        && separator.text.trim().starts_with("###")
    {
        let title = separator.text.trim().trim_start_matches('#').trim();
        if let Some(value) = title.strip_prefix("@name") {
            let value = value.trim().trim_start_matches('=').trim();
            if !value.is_empty() {
                name = Some(value.to_string());
            }
        } else if !title.is_empty() {
            name = Some(title.to_string());
        }
        index = 1;
    }

    while index < lines.len() {
        let text = lines[index].text.trim();
        if text.is_empty() {
            index += 1;
        } else if let Some(comment) = text.strip_prefix('#').or_else(|| text.strip_prefix("//")) {
            let comment = comment.trim();
            if let Some(value) = comment.strip_prefix("@name") {
                let value = value.trim().trim_start_matches('=').trim();
                if !value.is_empty() {
                    name = Some(value.to_string());
                }
            } else {
                comments.push(comment.to_string());
            }
            index += 1;
        } else if let Some(variable) = parse_file_variable(lines[index]) {
            parsed.file_variables.push(variable);
            index += 1;
        } else if script_marker_for_kind(text, ScriptKind::PreRequest).is_some() {
            let (script, next, terminated, remainder) =
                consume_script(source, lines, index, ScriptKind::PreRequest);
            if !terminated {
                parsed.diagnostics.push(Diagnostic {
                    message: "Unterminated script block".to_string(),
                    span: script.span,
                });
            }
            scripts.push(script);
            index = next;
            inline_request_line = remainder;
            if inline_request_line.is_some() {
                break;
            }
        } else if let Some((script, remainder)) =
            parse_file_script(lines[index], ScriptKind::PreRequest)
        {
            scripts.push(script);
            index += 1;
            inline_request_line = remainder;
            if inline_request_line.is_some() {
                break;
            }
        } else {
            break;
        }
    }

    if index >= lines.len() && inline_request_line.is_none() {
        return;
    }

    let request_line_was_consumed = inline_request_line.is_some();
    let request_line = inline_request_line.unwrap_or_else(|| lines[index]);
    let request_line_index = if request_line_was_consumed {
        index.saturating_sub(1)
    } else {
        index
    };
    let request_text = request_line.text.trim();
    let inline_response = script_marker_for_kind(request_text, ScriptKind::Response);
    let request_text = inline_response
        .map(|marker_start| request_text[..marker_start].trim_end())
        .unwrap_or(request_text);
    let request_start =
        request_line.start + request_line.text.len() - request_line.text.trim_start().len();
    let (verb, target) = match request_text.split_once(char::is_whitespace) {
        Some((verb, target)) => (verb, target.trim()),
        None if request_text.starts_with("http://")
            || request_text.starts_with("https://")
            || request_text.starts_with("{{") =>
        {
            ("GET", request_text)
        }
        None => {
            parsed.diagnostics.push(Diagnostic {
                message: "Malformed request line: expected a method and target".to_string(),
                span: Span {
                    start: request_line.start,
                    end: request_line.content_end,
                },
            });
            return;
        }
    };
    let (target, http_version) = match target
        .strip_suffix(" HTTP/2 (Prior Knowledge)")
        .map(|target| (target, HttpVersion::Http2PriorKnowledge))
        .or_else(|| {
            target
                .strip_suffix(" HTTP/1.1")
                .map(|target| (target, HttpVersion::Http11))
        })
        .or_else(|| {
            target
                .strip_suffix(" HTTP/2")
                .map(|target| (target, HttpVersion::Http2))
        }) {
        Some((target, version)) => (target.trim_end(), Some(version)),
        None if target.contains(" HTTP/") => {
            parsed.diagnostics.push(Diagnostic {
                message: "Unsupported HTTP version".to_string(),
                span: Span {
                    start: request_line.start,
                    end: request_line.content_end,
                },
            });
            return;
        }
        None => (target, None),
    };
    if target.is_empty() {
        parsed.diagnostics.push(Diagnostic {
            message: "Malformed request line: target is missing".to_string(),
            span: Span {
                start: request_line.start,
                end: request_line.content_end,
            },
        });
        return;
    }
    let kind = match verb.to_ascii_uppercase().as_str() {
        "GRPC" => RequestKind::Grpc,
        "GRAPHQL" => RequestKind::Graphql,
        "WEBSOCKET" => RequestKind::WebSocket,
        "WEBSOCKETS" => {
            parsed.diagnostics.push(Diagnostic {
                message: format!("Unsupported request kind: {verb}"),
                span: Span {
                    start: request_start,
                    end: request_start + verb.len(),
                },
            });
            return;
        }
        method if method.bytes().all(|byte| byte.is_ascii_alphabetic()) => RequestKind::Http,
        _ => {
            parsed.diagnostics.push(Diagnostic {
                message: format!("Unsupported request kind: {verb}"),
                span: Span {
                    start: request_start,
                    end: request_start + verb.len(),
                },
            });
            return;
        }
    };
    let mut request = Request {
        kind,
        name,
        comments,
        method: (kind == RequestKind::Http).then(|| verb.to_string()),
        target: target.to_string(),
        http_version,
        response_file: None,
        headers: Vec::new(),
        body: None,
        websocket_messages: Vec::new(),
        scripts,
        span: Span {
            start: lines[0].start,
            end: request_line.end,
        },
    };
    let mut headers_open = true;
    if inline_response.is_some() {
        let (script, _, terminated, _) =
            consume_script(source, lines, request_line_index, ScriptKind::Response);
        request.span.end = script.span.end;
        if !terminated {
            parsed.diagnostics.push(Diagnostic {
                message: "Unterminated script block".to_string(),
                span: script.span,
            });
        }
        request.scripts.push(script);
    }
    if !request_line_was_consumed {
        index += 1;
    }

    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.text.trim();
        if trimmed.starts_with("###") {
            break;
        }
        if let Some(redirection) = trimmed.strip_prefix(">>") {
            let overwrite = redirection.starts_with('!');
            let path = redirection
                .strip_prefix('!')
                .unwrap_or(redirection)
                .trim()
                .trim_matches('"');
            if path.is_empty() {
                parsed.diagnostics.push(Diagnostic {
                    message: "Response redirection requires a file path".to_string(),
                    span: Span {
                        start: line.start,
                        end: line.content_end,
                    },
                });
            } else if request.response_file.is_some() {
                parsed.diagnostics.push(Diagnostic {
                    message: "A request can redirect its response to only one file".to_string(),
                    span: Span {
                        start: line.start,
                        end: line.content_end,
                    },
                });
            } else {
                request.response_file = Some(ResponseFile {
                    path: path.to_string(),
                    overwrite,
                    span: Span {
                        start: line.start,
                        end: line.content_end,
                    },
                });
            }
            index += 1;
            continue;
        }
        if !trimmed.is_empty() {
            request.span.end = line.end;
        }
        if script_marker_for_kind(trimmed, ScriptKind::Response).is_some() {
            headers_open = false;
            let (script, next, terminated, _) =
                consume_script(source, lines, index, ScriptKind::Response);
            request.span.end = script.span.end;
            if !terminated {
                parsed.diagnostics.push(Diagnostic {
                    message: "Unterminated script block".to_string(),
                    span: script.span,
                });
            }
            request.scripts.push(script);
            index = next;
            continue;
        }
        if let Some((script, _)) = parse_file_script(line, ScriptKind::Response) {
            headers_open = false;
            request.span.end = script.span.end;
            request.scripts.push(script);
            index += 1;
            continue;
        }
        if trimmed.is_empty() {
            if headers_open {
                headers_open = false;
            }
            index += 1;
            continue;
        }

        if headers_open
            && request.headers.is_empty()
            && (line.text.starts_with(' ') || line.text.starts_with('\t'))
            && (trimmed.starts_with('/') || trimmed.starts_with('?') || trimmed.starts_with('&'))
        {
            request.target.push_str(trimmed);
            index += 1;
            continue;
        }

        if headers_open {
            if let Some((header_name, value)) = line.text.split_once(':') {
                if header_name.trim().is_empty() {
                    parsed.diagnostics.push(Diagnostic {
                        message: "Malformed header: name is missing".to_string(),
                        span: Span {
                            start: line.start,
                            end: line.content_end,
                        },
                    });
                } else {
                    request.headers.push(Header {
                        name: header_name.trim().to_string(),
                        value: value.trim().to_string(),
                        span: Span {
                            start: line.start,
                            end: line.content_end,
                        },
                    });
                }
                index += 1;
                continue;
            }
            if !trimmed.starts_with('<') {
                parsed.diagnostics.push(Diagnostic {
                    message: "Malformed header: expected a colon between name and value"
                        .to_string(),
                    span: Span {
                        start: line.start,
                        end: line.content_end,
                    },
                });
            }
            headers_open = false;
        }

        if request.body.is_none() {
            request.body = Some(Body {
                source: String::new(),
                kind: if trimmed.starts_with('<') {
                    BodyKind::File
                } else {
                    BodyKind::Raw
                },
                span: Span {
                    start: line.start,
                    end: line.content_end,
                },
            });
        }
        if let Some(body) = &mut request.body {
            body.source = source[body.span.start..line.content_end].to_string();
            body.span.end = line.content_end;
        }
        index += 1;
    }

    if kind == RequestKind::WebSocket
        && let Some(body) = &request.body
    {
        let (messages, diagnostics) = parse_websocket_messages(&body.source, body.span.start);
        request.websocket_messages = messages;
        parsed.diagnostics.extend(diagnostics);
    }

    parsed.requests.push(request);
}

fn parse_file_script(
    line: Line<'_>,
    kind: ScriptKind,
) -> Option<(crate::ast::Script, Option<Line<'_>>)> {
    let leading = line.text.len() - line.text.trim_start().len();
    let text = &line.text[leading..];
    let marker = match kind {
        ScriptKind::PreRequest => '<',
        ScriptKind::Response => '>',
    };
    let after_marker = text.strip_prefix(marker)?;
    if after_marker.starts_with('{') || after_marker.trim().is_empty() {
        return None;
    }
    let after_marker = after_marker.trim_start();
    let (path, remainder) = if let Some(quoted) = after_marker.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], quoted[end + 1..].trim_start())
    } else {
        match after_marker.split_once(char::is_whitespace) {
            Some((path, remainder)) => (path, remainder.trim_start()),
            None => (after_marker, ""),
        }
    };
    if path.is_empty() {
        return None;
    }
    let remainder_offset = if remainder.is_empty() {
        line.content_end
    } else {
        line.content_end - remainder.len()
    };
    let remainder = (!remainder.is_empty()).then_some(Line {
        text: remainder,
        start: remainder_offset,
        end: line.end,
        content_end: line.content_end,
    });

    Some((
        crate::ast::Script {
            kind,
            source: path.to_string(),
            source_is_file: true,
            span: Span {
                start: line.start + leading,
                end: line.content_end,
            },
        },
        remainder,
    ))
}

fn parse_file_variable(line: Line<'_>) -> Option<FileVariable> {
    let declaration = line.text.trim().strip_prefix('@')?;
    let (name, value) = declaration.split_once('=')?;
    let name = name.trim();
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return None;
    }
    Some(FileVariable {
        name: name.to_string(),
        value: value.trim().to_string(),
        span: Span {
            start: line.start,
            end: line.content_end,
        },
    })
}

fn parse_websocket_messages(
    source: &str,
    source_offset: usize,
) -> (Vec<WebSocketMessage>, Vec<Diagnostic>) {
    let mut messages = Vec::new();
    let mut diagnostics = Vec::new();
    let mut message_start = None;
    let mut message_end = None;
    let mut wait_for_server = false;

    for line in source_lines(source) {
        let separator = line.text.trim();
        if separator == "===" || separator == "=== wait-for-server" {
            push_websocket_message(
                source,
                source_offset,
                &mut messages,
                message_start,
                message_end,
                wait_for_server,
            );
            message_start = None;
            message_end = None;
            wait_for_server = separator == "=== wait-for-server";
            continue;
        }
        if separator.starts_with("===") {
            diagnostics.push(Diagnostic {
                message: "Unsupported WebSocket separator".to_string(),
                span: Span {
                    start: source_offset + line.start,
                    end: source_offset + line.content_end,
                },
            });
            push_websocket_message(
                source,
                source_offset,
                &mut messages,
                message_start,
                message_end,
                wait_for_server,
            );
            message_start = None;
            message_end = None;
            wait_for_server = false;
            continue;
        }
        if !separator.is_empty() {
            message_start
                .get_or_insert_with(|| line.start + line.text.len() - line.text.trim_start().len());
            message_end = Some(line.content_end);
        }
    }

    push_websocket_message(
        source,
        source_offset,
        &mut messages,
        message_start,
        message_end,
        wait_for_server,
    );
    (messages, diagnostics)
}

fn push_websocket_message(
    source: &str,
    source_offset: usize,
    messages: &mut Vec<WebSocketMessage>,
    start: Option<usize>,
    end: Option<usize>,
    wait_for_server: bool,
) {
    if let (Some(start), Some(end)) = (start, end) {
        messages.push(WebSocketMessage {
            source: source[start..end].to_string(),
            wait_for_server,
            span: Span {
                start: source_offset + start,
                end: source_offset + end,
            },
        });
    }
}
