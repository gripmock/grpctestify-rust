#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
#![cfg(not(miri))]

//! `parse_assertion` and `assertion_to_string` are an encode/decode pair, and
//! anything that rewrites an assertion (the optimizer's AST rules, `fmt`'s
//! canonicaliser) round-trips through them. When the pair is not faithful, the
//! rewrite silently changes what a test asserts — which is how `fmt --write`
//! came to turn `"a\\b"` into `"ab"`.
//!
//! Two properties, over every assertion in the repo's own fixtures plus the
//! shapes that broke before:
//!
//! - re-rendering is stable (`render(parse(render(parse(x)))) == render(parse(x))`)
//! - the render never invents or drops a string literal's contents

use grpctestify::parser::assertion_ast::{
    AssertionExpr, Expr, assertion_to_string, parse_assertion,
};

/// Every ASSERTS line in the fixture corpus, plus literals known to be lossy.
fn assertions() -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "gctf") {
                out.push(path);
            }
        }
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    walk(&root.join("examples"), &mut files);
    walk(&root.join("tests/gctf"), &mut files);
    files.sort();

    let mut out: Vec<String> = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut in_asserts = false;
        for line in text.lines() {
            if line.starts_with("--- ") {
                in_asserts = line.starts_with("--- ASSERTS");
                continue;
            }
            let trimmed = line.trim();
            if !in_asserts
                || trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with("//")
            {
                continue;
            }
            out.push(trimmed.to_string());
        }
    }

    out.extend(
        [
            r#"!(.p == "a\\b")"#,
            r#"!(.q == "tab\there")"#,
            r#".m == "say \"hi\"""#,
            r#".path == "C:\\tmp""#,
            r#".plain == "abc""#,
            ".a > 1 and .b < 2",
            "@len(.items) > 0",
        ]
        .map(String::from),
    );
    out
}

#[test]
fn rendering_an_assertion_is_stable() {
    let mut unstable = Vec::new();
    let mut checked = 0usize;

    for expr in assertions() {
        let ast = parse_assertion(&expr);
        if matches!(ast, AssertionExpr::Raw(_)) {
            continue;
        }
        let once = assertion_to_string(&ast);
        let reparsed = parse_assertion(&once);
        if matches!(reparsed, AssertionExpr::Raw(_)) {
            // Known asymmetry: `if..then..else..end` renders as a ternary the
            // parser does not accept back. `fmt` guards against it explicitly.
            continue;
        }
        checked += 1;
        let twice = assertion_to_string(&reparsed);
        if once != twice {
            unstable.push(format!("{expr}\n  once:  {once}\n  twice: {twice}"));
        }
    }

    assert!(checked > 0, "no assertions were checked");
    assert!(
        unstable.is_empty(),
        "{} assertions render differently on a second pass:\n{}",
        unstable.len(),
        unstable.join("\n")
    );
}

#[test]
fn rendering_never_changes_a_string_literal() {
    let mut lossy = Vec::new();

    for expr in assertions() {
        let ast = parse_assertion(&expr);
        if matches!(ast, AssertionExpr::Raw(_)) {
            continue;
        }
        let rendered = assertion_to_string(&ast);

        // Compare only the string-literal payloads: layout differences (spacing,
        // parens) are what canonicalisation is *for*.
        let original_literals = string_literals(&expr);
        let rendered_literals = string_literals(&rendered);

        if original_literals != rendered_literals {
            lossy.push(format!(
                "{expr}\n  literals before: {original_literals:?}\n  literals after:  {rendered_literals:?}"
            ));
        }
    }

    assert!(
        lossy.is_empty(),
        "{} assertions lose literal contents when re-rendered:\n{}",
        lossy.len(),
        lossy.join("\n")
    );
}

#[test]
fn nested_plugin_argument_remains_one_opaque_argument() {
    let AssertionExpr::Atom(Expr::PluginCall { name, args, .. }) =
        parse_assertion("@len(f(.x, g(.y)))")
    else {
        panic!("expected plugin call");
    };

    assert_eq!(name, "len");
    assert_eq!(args.len(), 1);
    assert_eq!(assertion_to_string(&args[0]), "f(.x, g(.y))");
}

#[test]
fn quoted_delimiters_do_not_split_plugin_arguments() {
    let AssertionExpr::Atom(Expr::PluginCall { args, .. }) = parse_assertion(r#"@len(f("x,y)"))"#)
    else {
        panic!("expected plugin call");
    };

    assert_eq!(args.len(), 1);
    assert_eq!(assertion_to_string(&args[0]), r#"f("x,y)")"#);
}

#[test]
fn array_and_object_delimiters_do_not_split_plugin_arguments() {
    let AssertionExpr::Atom(Expr::PluginCall { args, .. }) =
        parse_assertion(r#"@len([.x, {"k": "v,)" }])"#)
    else {
        panic!("expected plugin call");
    };

    assert_eq!(args.len(), 1);
    assert_eq!(assertion_to_string(&args[0]), r#"[.x, {"k": "v,)" }]"#);
}

#[test]
fn unclosed_plugin_call_is_recorded_as_unclosed() {
    let AssertionExpr::Not(inner) = parse_assertion("!@uuid(") else {
        panic!("expected negated plugin call");
    };
    let AssertionExpr::Atom(Expr::PluginCall { closed, .. }) = *inner else {
        panic!("expected plugin call");
    };

    assert!(!closed);
    assert_eq!(assertion_to_string(&parse_assertion("!@uuid(")), "!@uuid(");
}

#[test]
fn parenthesized_unsupported_expression_retains_grouping() {
    let expr = parse_assertion("(.x = 5)");

    assert_eq!(
        expr,
        AssertionExpr::Paren(Box::new(AssertionExpr::Raw(".x = 5".into())))
    );
    assert_eq!(assertion_to_string(&expr), "(.x = 5)");
}

#[test]
fn operator_byte_range_selects_alias_after_unicode() {
    let ast = parse_assertion(".é startswith \"x\"");
    let serialized = serde_json::to_value(ast).unwrap();
    let operator_range = &serialized["Binary"]["operator_byte_range"];
    let start = operator_range["start"].as_u64().unwrap() as usize;
    let end = operator_range["end"].as_u64().unwrap() as usize;

    assert_eq!(&".é startswith \"x\""[start..end], "startswith");
}

#[test]
fn legacy_ast_json_defaults_new_source_metadata() {
    let mut binary = serde_json::to_value(parse_assertion(".x == 1")).unwrap();
    binary["Binary"]
        .as_object_mut()
        .unwrap()
        .remove("operator_byte_range");
    let binary: AssertionExpr = serde_json::from_value(binary).unwrap();
    let AssertionExpr::Binary {
        operator_byte_range,
        ..
    } = binary
    else {
        panic!("expected binary expression");
    };
    assert_eq!(operator_byte_range, None);

    let mut plugin = serde_json::to_value(parse_assertion("@uuid(")).unwrap();
    plugin["Atom"]["PluginCall"]
        .as_object_mut()
        .unwrap()
        .remove("closed");
    let plugin: AssertionExpr = serde_json::from_value(plugin).unwrap();
    let AssertionExpr::Atom(Expr::PluginCall { closed, .. }) = plugin else {
        panic!("expected plugin call");
    };
    assert!(closed);
}

/// Raw string-literal payloads, in order, without interpreting escapes.
fn string_literals(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = expr.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' && c != '\'' {
            continue;
        }
        let quote = c;
        let mut buf = String::new();
        while let Some(n) = chars.next() {
            if n == '\\' {
                buf.push(n);
                if let Some(escaped) = chars.next() {
                    buf.push(escaped);
                }
                continue;
            }
            if n == quote {
                break;
            }
            buf.push(n);
        }
        out.push(buf);
    }
    out
}
