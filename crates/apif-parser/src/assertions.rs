pub fn strip_assertion_comments(line: &str) -> Option<String> {
    let mut out = String::with_capacity(line.len());
    let mut saw_non_whitespace = false;

    for item in apif_ast::text_scanner::TextScanner::new(
        line,
        apif_ast::text_scanner::CommentRules {
            hash: true,
            ..apif_ast::text_scanner::CommentRules::default()
        },
    ) {
        if item.state == apif_ast::text_scanner::TextState::InComment {
            break;
        }

        if item.state == apif_ast::text_scanner::TextState::InCode
            && item.ch == '/'
            && line[item.position..].starts_with("//")
        {
            if !saw_non_whitespace {
                break;
            }
            let prev_is_whitespace = out.chars().last().is_none_or(char::is_whitespace);
            if prev_is_whitespace {
                let next = line[item.position + 2..]
                    .chars()
                    .find(|c| !c.is_whitespace());
                let looks_like_jq_operand = next.is_some_and(|c| {
                    c.is_ascii_digit()
                        || matches!(c, '.' | '$' | '"' | '\'' | '(' | '[' | '{' | '@')
                });
                if !looks_like_jq_operand {
                    break;
                }
            }
            out.push('/');
            continue;
        }

        if item.state == apif_ast::text_scanner::TextState::InString {
            if item.ch == '"' || item.ch == '\'' {
                saw_non_whitespace = true;
            }
            out.push(item.ch);
            continue;
        }

        if !item.ch.is_whitespace() {
            saw_non_whitespace = true;
        }
        out.push(item.ch);
    }

    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::strip_assertion_comments;

    #[test]
    fn strips_full_line_double_slash_comments() {
        assert_eq!(strip_assertion_comments("// comment"), None);
        assert_eq!(strip_assertion_comments("   // comment"), None);
    }

    #[test]
    fn strips_inline_comments() {
        assert_eq!(
            strip_assertion_comments("@elapsed_ms() >= 10 // startup delay"),
            Some("@elapsed_ms() >= 10".to_string())
        );
        assert_eq!(
            strip_assertion_comments("@scope.message_count() == 2 # two messages"),
            Some("@scope.message_count() == 2".to_string())
        );
    }

    #[test]
    fn preserves_jq_alternative_operator() {
        assert_eq!(
            strip_assertion_comments(".value // \"default\" == \"x\""),
            Some(".value // \"default\" == \"x\"".to_string())
        );
        assert_eq!(
            strip_assertion_comments(".a // .b == 1"),
            Some(".a // .b == 1".to_string())
        );
    }

    #[test]
    fn preserves_double_slash_between_operands() {
        assert_eq!(
            strip_assertion_comments(".a == 1//2"),
            Some(".a == 1//2".to_string())
        );
    }

    #[test]
    fn keeps_double_slash_inside_string() {
        assert_eq!(
            strip_assertion_comments("@regex(.url, \"^https://example.com\")"),
            Some("@regex(.url, \"^https://example.com\")".to_string())
        );
    }
}
