use grpctestify::application::test_workflow::{check_content, explain_content, inspect_content};
use grpctestify::report::DiagnosticSeverity;

const TEST_FILES: [(&str, &str); 3] = [
    (
        "case.gctf",
        "--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- REQUEST ---\n{\"service\":\"\"}\n\n--- RESPONSE ---\n{\"status\":\"SERVING\"}\n",
    ),
    (
        "case.httf",
        "--- ENDPOINT ---\nGET /health\n\n--- RESPONSE ---\n{\"status\":\"ok\"}\n",
    ),
    (
        "case.apif",
        "--- ENDPOINT ---\nGET /health\n\n--- RESPONSE ---\n{\"status\":\"ok\"}\n",
    ),
];

#[test]
fn check_and_inspect_return_section_structure_for_each_file_family() {
    for (file_name, source) in TEST_FILES {
        let checked = check_content(source, file_name).expect("check test content");
        assert_eq!(checked.summary.total_files, 1, "{file_name}");
        assert!(!checked.structure[0].sections.is_empty(), "{file_name}");
        assert!(checked.summary.total_errors == 0, "{file_name}");
        let expected_suite_diagnostic = if file_name == "case.gctf" {
            "NO_ERROR_CASE_COVERAGE"
        } else {
            "NO_ASSERTS_COVERAGE"
        };
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == expected_suite_diagnostic),
            "{file_name}: {expected_suite_diagnostic}"
        );

        let inspected = inspect_content(source, file_name).expect("inspect test content");
        assert!(!inspected.ast.sections.is_empty(), "{file_name}");
        assert!(
            inspected
                .semantic_diagnostics
                .iter()
                .all(|diagnostic| { diagnostic.severity != DiagnosticSeverity::Error })
        );
    }
}

#[test]
fn explain_returns_plans_sections_and_runtime_for_each_file_family() {
    for (file_name, source) in TEST_FILES {
        let explained = explain_content(source, file_name);
        assert!(
            explained.error.is_none(),
            "{file_name}: {:?}",
            explained.error
        );
        assert_eq!(explained.documents.len(), 1, "{file_name}");
        assert_eq!(explained.runtime.len(), 1, "{file_name}");
        assert!(!explained.sections.is_empty(), "{file_name}");
    }
}

#[test]
fn malformed_content_returns_errors_instead_of_panicking() {
    let malformed = "--- UNKNOWN ---\nvalue\n";
    assert!(check_content(malformed, "bad.gctf").is_err());
    assert!(inspect_content(malformed, "bad.gctf").is_err());
    assert!(explain_content(malformed, "bad.gctf").error.is_some());
}

#[test]
fn check_reports_validation_errors_as_structured_diagnostics() {
    let report =
        check_content("--- REQUEST ---\n{}\n", "missing-endpoint.gctf").expect("parseable content");

    assert!(report.summary.total_errors > 0);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
    );
}

#[test]
fn check_and_inspect_reject_deprecated_headers_section() {
    let source = "--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- HEADERS ---\nauthorization: Bearer token\n\n--- REQUEST ---\n{}\n\n--- ASSERTS ---\n.status == \"SERVING\"\n";
    assert!(
        check_content(source, "headers.gctf")
            .unwrap_err()
            .to_string()
            .contains("Unknown section type: HEADERS")
    );
    assert!(
        inspect_content(source, "headers.gctf")
            .unwrap_err()
            .to_string()
            .contains("Unknown section type: HEADERS")
    );
}

#[test]
fn inspect_returns_the_cli_bench_option_projection() {
    let source = "--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nconcurrency: 4\n\n--- REQUEST ---\n{}\n";
    let inspected = inspect_content(source, "bench.gctf").expect("inspect bench content");

    let options = inspected.bench_resolved.expect("resolved BENCH options");
    let concurrency = options
        .iter()
        .find(|option| option.key == "concurrency")
        .expect("resolved concurrency");
    assert_eq!(concurrency.value, "4");
    assert_eq!(concurrency.source, "bench_section");
}
