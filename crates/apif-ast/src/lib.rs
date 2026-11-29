pub mod assertion_ast;
pub mod ast;
pub mod gctf_tokenizer;
pub mod text_scanner;
pub mod tokenizer;

pub use assertion_ast::{
    AssertionExpr, BinaryOp, Expr, Literal, assertion_to_string, parse_assertion,
    remove_redundant_parens,
};
pub use ast::{
    DEPRECATED_KEBAB_CASE_KEYS, DocumentChainIter, DocumentMetadata, Family, FileMeta,
    GctfAttribute, GctfDocument, InlineOptions, OrderedStringMap, Section, SectionContent,
    SectionHeader, SectionSpan, SectionType, Transport, canonical_key_spelling, is_http_method,
    line_start_byte_offsets,
};
pub use gctf_tokenizer::{
    GctfToken, GctfTokenKind, scan_miscased_section_header_name, strip_gctf_comment_lines,
    tokenize_extract_line, tokenize_gctf, tokenize_inline_options, tokenize_kv_line,
};
pub use tokenizer::{
    Span, Token, TokenKind, collect_identifiers, collect_operators, collect_plugin_calls,
    tokenize_assertion,
};

#[cfg(test)]
mod text_scanner_tests {
    use super::text_scanner::{CommentRules, TextScanner, TextState};

    #[test]
    fn scanner_classifies_strings_comments_and_depth() {
        let scanned: Vec<_> = TextScanner::new(
            r#"{"//": [1]} # note
"#,
            CommentRules {
                hash: true,
                slash_slash: true,
                block: true,
            },
        )
        .collect();

        let string_slash = scanned.iter().find(|item| item.ch == '/').unwrap();
        assert_eq!(string_slash.state, TextState::InString);
        let array_open = scanned.iter().find(|item| item.ch == '[').unwrap();
        assert_eq!(array_open.bracket_depth, 2);
        let comment_hash = scanned.iter().find(|item| item.ch == '#').unwrap();
        assert_eq!(comment_hash.state, TextState::InComment);
    }

    #[test]
    fn assertion_context_keeps_jq_alternative_operator_in_code() {
        let scanned: Vec<_> = TextScanner::new(
            ".a // .b",
            CommentRules {
                hash: true,
                slash_slash: false,
                block: false,
            },
        )
        .collect();
        let slashes: Vec<_> = scanned.iter().filter(|item| item.ch == '/').collect();
        assert_eq!(slashes.len(), 2);
        assert!(slashes.iter().all(|item| item.state == TextState::InCode));
    }

    #[test]
    fn block_comment_closes_without_hiding_following_code() {
        let scanned: Vec<_> = TextScanner::new(
            "a /* x */ b",
            CommentRules {
                block: true,
                ..CommentRules::default()
            },
        )
        .collect();

        assert_eq!(
            scanned.iter().find(|item| item.ch == 'x').unwrap().state,
            TextState::InComment
        );
        assert_eq!(
            scanned
                .iter()
                .rev()
                .find(|item| item.ch == 'b')
                .unwrap()
                .state,
            TextState::InCode
        );
        assert_eq!(scanned.len(), "a /* x */ b".chars().count());
    }

    #[test]
    fn escaped_quotes_keep_brackets_inside_the_string() {
        let scanned: Vec<_> = TextScanner::new(r#""a\"[b""#, CommentRules::default()).collect();
        let bracket = scanned.iter().find(|item| item.ch == '[').unwrap();
        assert_eq!(bracket.state, TextState::InString);
        assert_eq!(bracket.bracket_depth, 0);
    }

    #[test]
    fn scanner_can_continue_inside_an_existing_bracket() {
        let scanned: Vec<_> =
            TextScanner::with_initial_depth(")", CommentRules::default(), 1).collect();
        assert_eq!(scanned[0].bracket_depth, 0);
    }

    #[test]
    fn scanner_marks_string_terminators_and_character_positions() {
        let scanned: Vec<_> = TextScanner::new(r#""a\"b""#, CommentRules::default()).collect();
        let end = scanned.iter().find(|item| item.string_end).unwrap();
        assert_eq!(end.char_position, 5);
    }
}
