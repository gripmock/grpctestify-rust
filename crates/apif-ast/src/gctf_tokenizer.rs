use crate::tokenizer::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct GctfToken {
    pub kind: GctfTokenKind,
    pub line: usize,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GctfTokenKind {
    SectionHeader { name: String, raw_options: String },
    Comment(String),
    CommentSpan,
    Blank,
    Content(String),
    ContentSpan,
    AttributeBlock(String),
}

pub fn tokenize_gctf(source: &str) -> Vec<GctfToken> {
    tokenize_gctf_impl(source, true)
}

pub fn tokenize_gctf_without_content(source: &str) -> Vec<GctfToken> {
    tokenize_gctf_impl(source, false)
}

fn tokenize_gctf_impl(source: &str, own_content: bool) -> Vec<GctfToken> {
    let mut tokens = Vec::new();
    for (line_idx, line) in source.lines().enumerate() {
        tokens.push(classify_line(line_idx, line, own_content));
    }
    tokens
}

fn classify_line(line_idx: usize, line: &str, own_content: bool) -> GctfToken {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut pos = 0;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    if pos == len {
        return GctfToken {
            kind: GctfTokenKind::Blank,
            line: line_idx,
            span: Span { start: 0, end: len },
        };
    }

    if pos + 1 < len && bytes[pos] == b'#' && bytes[pos + 1] == b'[' {
        return scan_attribute_block(line_idx, line, bytes, len, own_content);
    }

    if bytes[pos] == b'#' {
        return GctfToken {
            kind: if own_content {
                GctfTokenKind::Comment(line.to_string())
            } else {
                GctfTokenKind::CommentSpan
            },
            line: line_idx,
            span: Span { start: 0, end: len },
        };
    }

    if pos + 1 < len && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
        return GctfToken {
            kind: if own_content {
                GctfTokenKind::Comment(line.to_string())
            } else {
                GctfTokenKind::CommentSpan
            },
            line: line_idx,
            span: Span { start: 0, end: len },
        };
    }

    if let Some(header) = scan_section_header(line_idx, line, bytes, len) {
        return header;
    }

    GctfToken {
        kind: if own_content {
            GctfTokenKind::Content(line.to_string())
        } else {
            GctfTokenKind::ContentSpan
        },
        line: line_idx,
        span: Span { start: 0, end: len },
    }
}

fn scan_attribute_block(
    line_idx: usize,
    line: &str,
    bytes: &[u8],
    len: usize,
    own_content: bool,
) -> GctfToken {
    let mut pos = 0;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    if pos + 1 >= len || bytes[pos] != b'#' || bytes[pos + 1] != b'[' {
        return GctfToken {
            kind: if own_content {
                GctfTokenKind::Content(line.to_string())
            } else {
                GctfTokenKind::ContentSpan
            },
            line: line_idx,
            span: Span { start: 0, end: len },
        };
    }

    let block_start = pos;
    pos += 2;
    let content_start = pos;
    let content_end = crate::text_scanner::TextScanner::new(
        &line[block_start..],
        crate::text_scanner::CommentRules::default(),
    )
    .find(|item| item.ch == ']' && item.state == crate::text_scanner::TextState::InCode)
    .map(|item| block_start + item.position)
    .unwrap_or(len);

    let content = if content_end > content_start {
        slice_str(line, content_start, content_end)
    } else {
        String::new()
    };

    GctfToken {
        kind: GctfTokenKind::AttributeBlock(content),
        line: line_idx,
        span: Span { start: 0, end: len },
    }
}

fn scan_section_header(line_idx: usize, line: &str, bytes: &[u8], len: usize) -> Option<GctfToken> {
    let mut pos = 0;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    if pos + 2 >= len || bytes[pos] != b'-' || bytes[pos + 1] != b'-' || bytes[pos + 2] != b'-' {
        return None;
    }
    pos += 3;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    let name_start = pos;
    while pos < len && is_section_name_char(bytes[pos]) {
        pos += 1;
    }
    if pos == name_start {
        return None;
    }
    let name = slice_str(line, name_start, pos);

    let mut trailing = len;
    while trailing > pos && is_ws(bytes[trailing - 1]) {
        trailing -= 1;
    }
    if trailing < pos + 3
        || bytes[trailing - 3] != b'-'
        || bytes[trailing - 2] != b'-'
        || bytes[trailing - 1] != b'-'
    {
        return None;
    }
    let options_end = trailing - 3;

    let mut opts_start = pos;
    while opts_start < options_end && is_ws(bytes[opts_start]) {
        opts_start += 1;
    }
    let mut opts_end = options_end;
    while opts_end > opts_start && is_ws(bytes[opts_end - 1]) {
        opts_end -= 1;
    }

    let raw_options = if opts_start < opts_end {
        slice_str(line, opts_start, opts_end)
    } else {
        String::new()
    };

    Some(GctfToken {
        kind: GctfTokenKind::SectionHeader { name, raw_options },
        line: line_idx,
        span: Span { start: 0, end: len },
    })
}

pub fn strip_gctf_comment_lines(raw: &str) -> String {
    tokenize_gctf(raw)
        .into_iter()
        .zip(raw.lines())
        .filter(|(token, _)| !matches!(token.kind, GctfTokenKind::Comment(_)))
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn scan_miscased_section_header_name(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut pos = 0;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    if pos + 2 >= len || bytes[pos] != b'-' || bytes[pos + 1] != b'-' || bytes[pos + 2] != b'-' {
        return None;
    }
    pos += 3;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    let name_start = pos;
    while pos < len && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
        pos += 1;
    }
    if pos == name_start {
        return None;
    }
    let name = slice_str(line, name_start, pos);

    let mut trailing = len;
    while trailing > pos && is_ws(bytes[trailing - 1]) {
        trailing -= 1;
    }
    if trailing < pos + 3
        || bytes[trailing - 3] != b'-'
        || bytes[trailing - 2] != b'-'
        || bytes[trailing - 1] != b'-'
    {
        return None;
    }

    Some(name)
}

pub fn tokenize_kv_line(line: &str) -> Option<(String, String)> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut pos = 0;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    if pos == len {
        return None;
    }
    if bytes[pos] == b'#' {
        return None;
    }
    if pos + 1 < len && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
        return None;
    }

    let key_start = pos;
    while pos < len && bytes[pos] != b':' {
        pos += 1;
    }
    if pos == len {
        return None;
    }

    let mut key_end = pos;
    while key_end > key_start && is_ws(bytes[key_end - 1]) {
        key_end -= 1;
    }
    pos += 1;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    let val_start = pos;
    let mut val_end = len;
    while val_end > val_start && is_ws(bytes[val_end - 1]) {
        val_end -= 1;
    }

    Some((
        slice_str(line, key_start, key_end),
        slice_str(line, val_start, val_end),
    ))
}

pub fn tokenize_extract_line(line: &str) -> Option<(String, String)> {
    let (name, _, value) = tokenize_extract_line_full(line)?;
    Some((name, value))
}

pub fn tokenize_extract_line_full(line: &str) -> Option<(String, Option<String>, String)> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut pos = 0;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    if pos == len {
        return None;
    }
    if bytes[pos] == b'#' {
        return None;
    }
    if pos + 1 < len && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
        return None;
    }

    let name_start = pos;
    while pos < len && bytes[pos] != b'=' {
        pos += 1;
    }
    if pos == len {
        return None;
    }

    let mut name_end = pos;
    while name_end > name_start && is_ws(bytes[name_end - 1]) {
        name_end -= 1;
    }
    let raw_name = slice_str(line, name_start, name_end);
    pos += 1;

    while pos < len && is_ws(bytes[pos]) {
        pos += 1;
    }

    let val_start = pos;
    let mut val_end = len;
    while val_end > val_start && is_ws(bytes[val_end - 1]) {
        val_end -= 1;
    }
    let value = slice_str(line, val_start, val_end);

    let (name, type_annotation) = if let Some(colon_pos) = raw_name.rfind(':') {
        let maybe_type = raw_name[colon_pos + 1..].trim();
        if !maybe_type.is_empty()
            && maybe_type
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            (
                raw_name[..colon_pos].trim().to_string(),
                Some(maybe_type.to_string()),
            )
        } else {
            (raw_name, None)
        }
    } else {
        (raw_name, None)
    };

    Some((name, type_annotation, value))
}

pub fn tokenize_inline_options(raw: &str) -> Vec<(String, String)> {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut pos = 0;
    let mut result = Vec::new();

    while pos < len {
        while pos < len && is_ws(bytes[pos]) {
            pos += 1;
        }
        if pos >= len {
            break;
        }

        let tok_start = pos;
        let mut escaped = false;
        let mut bracket_depth: usize = 0;

        pos = crate::text_scanner::TextScanner::new(
            &raw[pos..],
            crate::text_scanner::CommentRules::default(),
        )
        .with_single_quotes(false)
        .find(|item| {
            if item.state == crate::text_scanner::TextState::InString {
                return false;
            }
            if escaped {
                escaped = false;
                return false;
            }
            if item.ch == '\\' {
                escaped = true;
                return false;
            }
            match item.ch {
                '[' => {
                    bracket_depth += 1;
                    false
                }
                ']' => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    false
                }
                ' ' | '\t' if bracket_depth == 0 => true,
                _ => false,
            }
        })
        .map_or(len, |item| tok_start + item.position);
        let tok_end = pos;

        let token = slice_str(raw, tok_start, tok_end);

        let mut eq_pos = None;
        let tb = token.as_bytes();
        for (i, &b) in tb.iter().enumerate() {
            if b == b'=' {
                eq_pos = Some(i);
                break;
            }
        }

        if let Some(eq) = eq_pos {
            let mut key_end = eq;
            while key_end > 0 && is_ws(tb[key_end - 1]) {
                key_end -= 1;
            }
            let mut val_start = eq + 1;
            while val_start < tb.len() && is_ws(tb[val_start]) {
                val_start += 1;
            }
            let mut val_end = tb.len();
            while val_end > val_start && is_ws(tb[val_end - 1]) {
                val_end -= 1;
            }

            let mut key = slice_str(&token, 0, key_end);
            let mut value = slice_str(&token, val_start, val_end);

            strip_outer_quotes(&mut key);
            strip_outer_quotes(&mut value);

            result.push((key, value));
        } else {
            let mut key = token;
            strip_outer_quotes(&mut key);
            result.push((key, "true".to_string()));
        }
    }

    result
}

fn strip_outer_quotes(s: &mut String) {
    if s.len() >= 2 {
        let b = s.as_bytes();
        if (b[0] == b'"' && b[s.len() - 1] == b'"') || (b[0] == b'\'' && b[s.len() - 1] == b'\'') {
            *s = s[1..s.len() - 1].to_string();
        }
    }
}

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

#[inline]
fn is_section_name_char(b: u8) -> bool {
    b.is_ascii_uppercase() || b == b'_'
}

#[inline]
fn slice_str(s: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    s[start..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_empty() {
        let tokens = tokenize_gctf("");
        assert!(tokens.is_empty());
    }

    #[test]
    fn tokenize_blank_lines() {
        let tokens = tokenize_gctf("\n\n  \n");
        assert_eq!(tokens.len(), 3);
        assert!(matches!(tokens[0].kind, GctfTokenKind::Blank));
        assert!(matches!(tokens[1].kind, GctfTokenKind::Blank));
        assert!(matches!(tokens[2].kind, GctfTokenKind::Blank));
    }

    #[test]
    fn tokenize_comments() {
        let tokens = tokenize_gctf("# hello\n// world");
        assert_eq!(tokens.len(), 2);
        assert!(matches!(&tokens[0].kind, GctfTokenKind::Comment(t) if t == "# hello"));
        assert!(matches!(&tokens[1].kind, GctfTokenKind::Comment(t) if t == "// world"));
    }

    #[test]
    fn test_strip_gctf_comment_lines() {
        let raw = "# hash comment\nname: Test\n// slash comment\ntags: [a] # inline\n";
        assert_eq!(
            strip_gctf_comment_lines(raw),
            "name: Test\ntags: [a] # inline"
        );
    }

    #[test]
    fn test_scan_miscased_section_header_name() {
        assert_eq!(
            scan_miscased_section_header_name("--- endpoint ---"),
            Some("endpoint".to_string())
        );
        assert_eq!(
            scan_miscased_section_header_name("--- Endpoint ---"),
            Some("Endpoint".to_string())
        );
        assert_eq!(
            scan_miscased_section_header_name("  --- garbage ---  "),
            Some("garbage".to_string())
        );
        assert_eq!(
            scan_miscased_section_header_name("--- endpoint with_asserts=true ---"),
            Some("endpoint".to_string())
        );
    }

    #[test]
    fn scan_miscased_section_header_name_rejects_non_headers() {
        assert_eq!(scan_miscased_section_header_name("some random line"), None);
        assert_eq!(scan_miscased_section_header_name("-----"), None);
        assert_eq!(scan_miscased_section_header_name("--- endpoint"), None);
        assert_eq!(scan_miscased_section_header_name(""), None);
        assert_eq!(scan_miscased_section_header_name("{\"a\": 1}"), None);
    }

    #[test]
    fn tokenize_section_headers() {
        let tokens = tokenize_gctf("--- ENDPOINT ---\n--- RESPONSE partial=true ---");
        assert_eq!(tokens.len(), 2);

        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, raw_options } => {
                assert_eq!(name, "ENDPOINT");
                assert_eq!(raw_options, "");
            }
            _ => panic!("expected SectionHeader"),
        }

        match &tokens[1].kind {
            GctfTokenKind::SectionHeader { name, raw_options } => {
                assert_eq!(name, "RESPONSE");
                assert_eq!(raw_options, "partial=true");
            }
            _ => panic!("expected SectionHeader"),
        }
    }

    #[test]
    fn tokenize_content() {
        let tokens = tokenize_gctf("hello world\n{\"key\": \"value\"}");
        assert_eq!(tokens.len(), 2);
        assert!(matches!(&tokens[0].kind, GctfTokenKind::Content(t) if t == "hello world"));
        assert!(
            matches!(&tokens[1].kind, GctfTokenKind::Content(t) if t == "{\"key\": \"value\"}")
        );
    }

    #[test]
    fn tokenize_not_section_header() {
        let tokens = tokenize_gctf("--- not uppercase ---\n---ABC");
        assert!(matches!(tokens[0].kind, GctfTokenKind::Content(_)));
        assert!(matches!(tokens[1].kind, GctfTokenKind::Content(_)));
    }

    #[test]
    fn tokenize_full_document() {
        let input = r#"--- ENDPOINT ---
test.Service/Method

--- REQUEST ---
{}

--- ASSERTS ---
.x == 1
"#;
        let tokens = tokenize_gctf(input);
        let mut kinds: Vec<&str> = Vec::new();
        for t in &tokens {
            match &t.kind {
                GctfTokenKind::SectionHeader { .. } => kinds.push("H"),
                GctfTokenKind::Comment(_) | GctfTokenKind::CommentSpan => kinds.push("C"),
                GctfTokenKind::Blank => kinds.push("_"),
                GctfTokenKind::Content(_) | GctfTokenKind::ContentSpan => kinds.push("T"),
                GctfTokenKind::AttributeBlock(_) => kinds.push("A"),
            }
        }
        assert_eq!(kinds, vec!["H", "T", "_", "H", "T", "_", "H", "T"]);
    }

    #[test]
    fn tokenize_section_header_with_multiple_options() {
        let tokens = tokenize_gctf("--- RESPONSE partial=true tolerance=0.1 ---");
        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, raw_options } => {
                assert_eq!(name, "RESPONSE");
                assert_eq!(raw_options, "partial=true tolerance=0.1");
            }
            _ => panic!("expected SectionHeader"),
        }
    }

    #[test]
    fn kv_line_basic() {
        let (key, value) = tokenize_kv_line("Authorization: Bearer token").unwrap();
        assert_eq!(key, "Authorization");
        assert_eq!(value, "Bearer token");
    }

    #[test]
    fn kv_line_with_whitespace() {
        let (key, value) = tokenize_kv_line("  key  :  value  ").unwrap();
        assert_eq!(key, "key");
        assert_eq!(value, "value");
    }

    #[test]
    fn kv_line_comment() {
        assert_eq!(tokenize_kv_line("# comment"), None);
        assert_eq!(tokenize_kv_line("// comment"), None);
    }

    #[test]
    fn kv_line_empty() {
        assert_eq!(tokenize_kv_line(""), None);
        assert_eq!(tokenize_kv_line("   "), None);
    }

    #[test]
    fn kv_line_no_colon() {
        assert_eq!(tokenize_kv_line("no colon here"), None);
    }

    #[test]
    fn extract_line_basic() {
        let (name, value) = tokenize_extract_line("total = .response.total").unwrap();
        assert_eq!(name, "total");
        assert_eq!(value, ".response.total");
    }

    #[test]
    fn extract_line_comment() {
        assert_eq!(tokenize_extract_line("# comment"), None);
        assert_eq!(tokenize_extract_line("// comment"), None);
    }

    #[test]
    fn extract_line_empty() {
        assert_eq!(tokenize_extract_line(""), None);
    }

    #[test]
    fn tokenize_inline_options_basic() {
        let opts = tokenize_inline_options("key1=value1 key2=value2");
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0], ("key1".into(), "value1".into()));
        assert_eq!(opts[1], ("key2".into(), "value2".into()));
    }

    #[test]
    fn tokenize_inline_options_quoted() {
        let opts = tokenize_inline_options(r#"key="hello world""#);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0], ("key".into(), "hello world".into()));
    }

    #[test]
    fn tokenize_inline_options_boolean_short_form() {
        let opts = tokenize_inline_options("partial");
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0], ("partial".into(), "true".into()));
    }

    #[test]
    fn tokenize_inline_options_complex() {
        let opts = tokenize_inline_options("with_asserts=true partial=false tolerance=0.1");
        assert_eq!(opts.len(), 3);
        assert_eq!(opts[0], ("with_asserts".into(), "true".into()));
        assert_eq!(opts[1], ("partial".into(), "false".into()));
        assert_eq!(opts[2], ("tolerance".into(), "0.1".into()));
    }

    #[test]
    fn line_numbers() {
        let tokens = tokenize_gctf("line0\nline1\nline2");
        assert_eq!(tokens[0].line, 0);
        assert_eq!(tokens[1].line, 1);
        assert_eq!(tokens[2].line, 2);
    }

    #[test]
    fn section_header_meta() {
        let tokens = tokenize_gctf("--- META ---\nname: Test");
        let GctfTokenKind::SectionHeader { name, .. } = &tokens[0].kind else {
            panic!()
        };
        assert_eq!(name, "META");
    }

    #[test]
    fn section_header_no_closing_dashes() {
        let tokens = tokenize_gctf("--- ENDPOINT");
        assert!(matches!(tokens[0].kind, GctfTokenKind::Content(_)));
    }

    #[test]
    fn section_header_only_dashes() {
        let tokens = tokenize_gctf("------");
        assert!(matches!(tokens[0].kind, GctfTokenKind::Content(_)));
    }

    #[test]
    fn section_header_leading_whitespace() {
        let tokens = tokenize_gctf("  --- ENDPOINT ---");
        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, .. } => assert_eq!(name, "ENDPOINT"),
            _ => panic!("expected SectionHeader"),
        }
    }

    #[test]
    fn section_header_extra_whitespace() {
        let tokens = tokenize_gctf("---   RESPONSE   partial=true   ---");
        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, raw_options } => {
                assert_eq!(name, "RESPONSE");
                assert_eq!(raw_options, "partial=true");
            }
            _ => panic!("expected SectionHeader"),
        }
    }

    #[test]
    fn section_header_mixed_case_treated_as_partial_name() {
        let tokens = tokenize_gctf("--- Endpoint ---");
        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, .. } => assert_eq!(name, "E"),
            _ => panic!("expected SectionHeader with truncated name"),
        }
    }

    #[test]
    fn section_header_fully_lowercase_rejected() {
        let tokens = tokenize_gctf("--- endpoint ---");
        assert!(matches!(tokens[0].kind, GctfTokenKind::Content(_)));
    }

    #[test]
    fn section_header_with_underscore() {
        let tokens = tokenize_gctf("--- REQUEST_HEADERS ---");
        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, .. } => assert_eq!(name, "REQUEST_HEADERS"),
            _ => panic!("expected SectionHeader"),
        }
    }

    #[test]
    fn three_dashes_in_content() {
        let tokens = tokenize_gctf("---ABC");
        assert!(matches!(tokens[0].kind, GctfTokenKind::Content(_)));
    }

    #[test]
    fn comment_with_leading_whitespace() {
        let tokens = tokenize_gctf("  # indented comment");
        assert!(
            matches!(&tokens[0].kind, GctfTokenKind::Comment(t) if t == "  # indented comment")
        );
    }

    #[test]
    fn slash_slash_not_at_start_is_content() {
        let tokens = tokenize_gctf("foo // bar");
        assert!(matches!(&tokens[0].kind, GctfTokenKind::Content(t) if t == "foo // bar"));
    }

    #[test]
    fn tab_only_line_is_blank() {
        let tokens = tokenize_gctf("\t\t");
        assert!(matches!(tokens[0].kind, GctfTokenKind::Blank));
    }

    #[test]
    fn kv_line_empty_value() {
        let (key, value) = tokenize_kv_line("key:").unwrap();
        assert_eq!(key, "key");
        assert_eq!(value, "");
    }

    #[test]
    fn kv_line_colon_in_value() {
        let (key, value) = tokenize_kv_line("url: http://host:8080").unwrap();
        assert_eq!(key, "url");
        assert_eq!(value, "http://host:8080");
    }

    #[test]
    fn kv_line_value_with_spaces() {
        let (key, value) = tokenize_kv_line("  cert  :  /path/to/cert.pem  ").unwrap();
        assert_eq!(key, "cert");
        assert_eq!(value, "/path/to/cert.pem");
    }

    #[test]
    fn kv_line_tab_separator() {
        let (key, value) = tokenize_kv_line("key\t:\tvalue").unwrap();
        assert_eq!(key, "key");
        assert_eq!(value, "value");
    }

    #[test]
    fn kv_line_only_whitespace_key_produces_empty_key() {
        let result = tokenize_kv_line("   : value");
        assert!(result.is_some());
        let (key, value) = result.unwrap();
        assert_eq!(key, "");
        assert_eq!(value, "value");
    }

    #[test]
    fn extract_line_with_spaces() {
        let (name, value) = tokenize_extract_line("  total  =  .response.total  ").unwrap();
        assert_eq!(name, "total");
        assert_eq!(value, ".response.total");
    }

    #[test]
    fn extract_line_empty_value() {
        let (name, value) = tokenize_extract_line("name=").unwrap();
        assert_eq!(name, "name");
        assert_eq!(value, "");
    }

    #[test]
    fn extract_line_no_equals() {
        assert_eq!(tokenize_extract_line(".just.a.path"), None);
    }

    #[test]
    fn extract_line_whitespace_only() {
        assert_eq!(tokenize_extract_line("   "), None);
    }

    #[test]
    fn extract_line_only_whitespace_value() {
        let (name, value) = tokenize_extract_line("name=   ").unwrap();
        assert_eq!(name, "name");
        assert_eq!(value, "");
    }

    #[test]
    fn tokenize_options_empty() {
        let opts = tokenize_inline_options("");
        assert!(opts.is_empty());
    }

    #[test]
    fn tokenize_options_only_spaces() {
        let opts = tokenize_inline_options("   ");
        assert!(opts.is_empty());
    }

    #[test]
    fn tokenize_options_escaped_char() {
        let opts = tokenize_inline_options(r#"key=va\"lue"#);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].0, "key");
    }

    #[test]
    fn tokenize_options_single_quotes_not_special() {
        let opts = tokenize_inline_options("key='hello world'");
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0], ("key".into(), "'hello".into()));
    }

    #[test]
    fn tokenize_options_array_value() {
        let opts = tokenize_inline_options(r#"redact=["field1","field2"]"#);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].0, "redact");
        assert!(opts[0].1.contains("field1"));
    }

    #[test]
    fn tokenize_options_array_value_with_spaces() {
        let opts = tokenize_inline_options(r#"redact=["field1", "field2"]"#);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].0, "redact");
        assert!(opts[0].1.contains("field1"));
        assert!(opts[0].1.contains("field2"));
    }

    #[test]
    fn tokenize_options_multiple_spaces() {
        let opts = tokenize_inline_options("  a=1   b=2  ");
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0], ("a".into(), "1".into()));
        assert_eq!(opts[1], ("b".into(), "2".into()));
    }

    #[test]
    fn tokenize_options_tab_separated() {
        let opts = tokenize_inline_options("a=1\tb=2");
        assert_eq!(opts.len(), 2);
    }

    #[test]
    fn tokenize_options_quoted_key() {
        let opts = tokenize_inline_options(r#""key"=value"#);
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].0, "key");
    }

    #[test]
    fn tokenize_options_empty_value() {
        let opts = tokenize_inline_options("key=");
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0], ("key".into(), "".into()));
    }

    #[test]
    fn span_tracking() {
        let tokens = tokenize_gctf("# comment\n--- ENDPOINT ---\nhello");
        assert_eq!(tokens[0].span, Span { start: 0, end: 9 });
        assert_eq!(tokens[1].span, Span { start: 0, end: 16 });
        assert_eq!(tokens[2].span, Span { start: 0, end: 5 });
    }

    #[test]
    fn gctf_token_kind_equality() {
        let t1 = GctfToken {
            kind: GctfTokenKind::Blank,
            line: 0,
            span: Span { start: 0, end: 0 },
        };
        let t2 = GctfToken {
            kind: GctfTokenKind::Blank,
            line: 1,
            span: Span { start: 0, end: 0 },
        };
        assert_ne!(t1, t2);
    }

    #[test]
    fn tokenize_attribute_block() {
        let tokens = tokenize_gctf("#[timeout(30)]");
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, "timeout(30)");
            }
            _ => panic!("expected AttributeBlock"),
        }
    }

    #[test]
    fn tokenize_attribute_block_with_spaces() {
        let tokens = tokenize_gctf("#[  retry(3)  ]");
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, "  retry(3)  ");
            }
            _ => panic!("expected AttributeBlock"),
        }
    }

    #[test]
    fn tokenize_attribute_block_flag() {
        let tokens = tokenize_gctf("#[skip]");
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, "skip");
            }
            _ => panic!("expected AttributeBlock"),
        }
    }

    #[test]
    fn tokenize_attribute_block_empty() {
        let tokens = tokenize_gctf("#[]");
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, "");
            }
            _ => panic!("expected AttributeBlock"),
        }
    }

    #[test]
    fn tokenize_attribute_block_quoted_value() {
        let tokens = tokenize_gctf(r#"#[tag("smoke, slow")]"#);
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, r#"tag("smoke, slow")"#);
            }
            _ => panic!("expected AttributeBlock"),
        }
    }

    #[test]
    fn tokenize_attribute_block_bracket_inside_quotes() {
        let tokens = tokenize_gctf(r#"#[tag("a]b")]"#);
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, r#"tag("a]b")"#);
            }
            other => panic!("expected AttributeBlock, got {:?}", other),
        }
    }

    #[test]
    fn tokenize_attribute_block_escaped_quote_inside_quotes() {
        let tokens = tokenize_gctf(r#"#[tag("a\"]b")]"#);
        assert_eq!(tokens.len(), 1);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, r#"tag("a\"]b")"#);
            }
            other => panic!("expected AttributeBlock, got {:?}", other),
        }
    }

    #[test]
    fn tokenize_attribute_before_section() {
        let tokens = tokenize_gctf("#[timeout(30)]\n--- REQUEST ---");
        assert_eq!(tokens.len(), 2);
        match &tokens[0].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, "timeout(30)");
            }
            _ => panic!("expected AttributeBlock"),
        }
        match &tokens[1].kind {
            GctfTokenKind::SectionHeader { name, .. } => {
                assert_eq!(name, "REQUEST");
            }
            _ => panic!("expected SectionHeader"),
        }
    }

    #[test]
    fn tokenize_attribute_after_section() {
        let tokens = tokenize_gctf("--- REQUEST ---\n{}\n#[skip]");
        assert_eq!(tokens.len(), 3);
        match &tokens[0].kind {
            GctfTokenKind::SectionHeader { name, .. } => {
                assert_eq!(name, "REQUEST");
            }
            _ => panic!("expected SectionHeader"),
        }
        match &tokens[2].kind {
            GctfTokenKind::AttributeBlock(content) => {
                assert_eq!(content, "skip");
            }
            _ => panic!("expected AttributeBlock"),
        }
    }
}
