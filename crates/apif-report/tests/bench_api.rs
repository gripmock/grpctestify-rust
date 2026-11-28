use apif_report::bench::{BENCH_REPORT_SCHEMA_VERSION, BenchReport, BenchRunInfo};

#[test]
fn benchmark_report_api_is_available_from_the_report_crate() {
    let report = BenchReport::new(BenchRunInfo {
        started_at: 1,
        ended_at: 2,
        end_reason: "normal".to_string(),
        tool: "grpctestify".to_string(),
        tool_version: "1.0.0".to_string(),
    });

    assert_eq!(report.schema_version, BENCH_REPORT_SCHEMA_VERSION);
}
