#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
use criterion::{Criterion, criterion_group, criterion_main};
use std::hint::black_box;

fn bench_assertion(c: &mut Criterion) {
    let simple = ".id == 42 and .active == true";
    let complex = "if @len(.items) > 0 then (@regex(.name, /foo.*/i) and .meta.version >= 2) else (.status == \"empty\" or {{ feature_flag }} == true) end";

    c.bench_function("assertion/tokenize_simple", |b| {
        b.iter(|| {
            let tokens = grpctestify::parser::tokenize_assertion(black_box(simple));
            black_box(tokens.len());
        });
    });

    c.bench_function("assertion/tokenize_complex", |b| {
        b.iter(|| {
            let tokens = grpctestify::parser::tokenize_assertion(black_box(complex));
            black_box(tokens.len());
        });
    });

    c.bench_function("assertion/parse_simple", |b| {
        b.iter(|| {
            let expr = grpctestify::parser::parse_assertion(black_box(simple));
            black_box(expr);
        });
    });

    c.bench_function("assertion/parse_complex_serialize", |b| {
        b.iter(|| {
            let expr = grpctestify::parser::parse_assertion(black_box(complex));
            let s = grpctestify::parser::assertion_to_string(&expr);
            black_box(s.len());
        });
    });

    let registry = std::sync::Arc::new(grpctestify::plugins::PluginManager::new());
    let engine = grpctestify::assert::AssertionEngine::with_registry(registry);
    let response = serde_json::json!({"items": [1, 2, 3]});
    c.bench_function("assertion/evaluate_builtin_plugin", |b| {
        b.iter(|| {
            black_box(
                engine
                    .evaluate(black_box("@len(.items) == 3"), &response, None, None)
                    .unwrap(),
            );
        });
    });
    let type_method = r#"@url.host("https://example.com/path") == "example.com""#;
    c.bench_function("assertion/evaluate_type_method", |b| {
        b.iter(|| {
            black_box(
                engine
                    .evaluate(black_box(type_method), &response, None, None)
                    .unwrap(),
            );
        });
    });
}

criterion_group!(assertion_benches, bench_assertion);
criterion_main!(assertion_benches);
