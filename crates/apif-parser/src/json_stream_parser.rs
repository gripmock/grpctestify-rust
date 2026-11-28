use crate::json_mod;

pub fn parse_response_json_values(content: &str) -> Option<Vec<serde_json::Value>> {
    let mut values = Vec::new();
    let mut current_lines = Vec::new();
    let mut current_line = String::new();
    let mut depth = 0usize;
    let mut started = false;
    let rules = apif_ast::text_scanner::CommentRules {
        hash: true,
        slash_slash: true,
        block: true,
    };

    for item in apif_ast::text_scanner::TextScanner::new(content, rules) {
        depth = item.bracket_depth;
        match item.state {
            apif_ast::text_scanner::TextState::InComment => {}
            apif_ast::text_scanner::TextState::InString => started = true,
            apif_ast::text_scanner::TextState::InCode => {
                if !item.ch.is_whitespace() {
                    started = true;
                }
            }
        }

        if item.ch == '\n' {
            if !current_line.trim().is_empty() || !current_lines.is_empty() {
                current_lines.push(std::mem::take(&mut current_line));
            }
            if started && depth == 0 {
                let chunk = current_lines.join("\n");
                let chunk = chunk.trim();
                if chunk.is_empty() {
                    current_lines.clear();
                    started = false;
                    continue;
                }
                let value = json_mod::from_str(chunk).ok()?;
                values.push(value);
                current_lines.clear();
                started = false;
            }
            continue;
        }
        current_line.push(item.ch);
    }

    if !current_line.is_empty() || !current_lines.is_empty() {
        if !current_line.is_empty() {
            current_lines.push(current_line);
        }
        if started && depth == 0 {
            let chunk = current_lines.join("\n");
            let chunk = chunk.trim();
            if chunk.is_empty() {
                return (values.len() >= 2).then_some(values);
            }
            let value = json_mod::from_str(chunk).ok()?;
            values.push(value);
        }
    }

    if !current_lines.is_empty() && (depth != 0 || !started) {
        return None;
    }

    if values.len() >= 2 {
        Some(values)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trailing_comma_inside_a_streamed_value() {
        let content = "{\"a\": 1,}\n{\"b\": 2,}";
        let values = parse_response_json_values(content).expect("2 values");
        assert_eq!(values, vec![json!({"a": 1}), json!({"b": 2})]);
    }

    #[test]
    fn line_comment_inside_a_streamed_value() {
        let content = "{\n  \"a\": 1 // trailing comment\n}\n{\"b\": 2}";
        let values = parse_response_json_values(content).expect("2 values");
        assert_eq!(values, vec![json!({"a": 1}), json!({"b": 2})]);
    }

    #[test]
    fn block_comment_with_unbalanced_brace_inside_a_streamed_value() {
        let content = "{\n  \"a\": 1 /* note: } stray brace */\n}\n{\"b\": 2}";
        let values = parse_response_json_values(content).expect("2 values");
        assert_eq!(values, vec![json!({"a": 1}), json!({"b": 2})]);
    }
}
