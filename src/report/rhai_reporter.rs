use anyhow::{Context, Result};
use apif_report::Reporter;
use apif_state::{TestResult, TestResults};
use rhai::{AST, Engine};
use std::path::Path;

pub struct RhaiReporter {
    name: String,
    engine: Engine,
    ast: AST,
    has_on_test_start: bool,
    has_on_test_end: bool,
    has_on_suite_end: bool,
    has_on_bench_chart: bool,
    path: std::path::PathBuf,
    digest: String,
    trusted: std::sync::OnceLock<bool>,
}

impl RhaiReporter {
    fn is_trusted(&self) -> bool {
        *self
            .trusted
            .get_or_init(|| apif_plugins::trust::is_trusted(&self.path, &self.digest))
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .with_context(|| format!("plugin script has no file name: {}", path.display()))?;

        let engine = apif_plugins::rhai_stdlib::build_engine();
        let (ast, digest) = apif_plugins::rhai_stdlib::compile_with_digest(&engine, path)?;

        let has_on_test_start = ast.iter_functions().any(|f| f.name == "on_test_start");
        let has_on_test_end = ast.iter_functions().any(|f| f.name == "on_test_end");
        let has_on_suite_end = ast.iter_functions().any(|f| f.name == "on_suite_end");
        let has_on_bench_chart = ast.iter_functions().any(|f| f.name == "on_bench_chart");

        if !has_on_test_start && !has_on_test_end && !has_on_suite_end && !has_on_bench_chart {
            return Ok(None);
        }

        Ok(Some(Self {
            name,
            engine,
            ast,
            has_on_test_start,
            has_on_test_end,
            has_on_suite_end,
            has_on_bench_chart,
            path: path.to_path_buf(),
            digest,
            trusted: std::sync::OnceLock::new(),
        }))
    }
}

impl RhaiReporter {
    fn call_on_test_start(&self, test_name: &str) -> Result<()> {
        if !self.has_on_test_start {
            return Ok(());
        }
        if !self.is_trusted() {
            anyhow::bail!(
                "reporter '{}': refusing to execute untrusted script {}",
                self.name,
                self.path.display()
            );
        }
        self.engine
            .call_fn::<()>(
                &mut rhai::Scope::new(),
                &self.ast,
                "on_test_start",
                (test_name.to_string(),),
            )
            .map_err(|e| anyhow::anyhow!("reporter '{}' on_test_start error: {e}", self.name))
    }

    fn call_on_test_end(&self, test_name: &str, result: &TestResult) -> Result<()> {
        if !self.has_on_test_end {
            return Ok(());
        }
        if !self.is_trusted() {
            anyhow::bail!(
                "reporter '{}': refusing to execute untrusted script {}",
                self.name,
                self.path.display()
            );
        }
        let value = serde_json::to_value(result).context("failed to serialize test result")?;
        let dynamic = rhai::serde::to_dynamic(&value).context("failed to convert test result")?;
        self.engine
            .call_fn::<()>(
                &mut rhai::Scope::new(),
                &self.ast,
                "on_test_end",
                (test_name.to_string(), dynamic),
            )
            .map_err(|e| anyhow::anyhow!("reporter '{}' on_test_end error: {e}", self.name))
    }

    fn call_on_suite_end(&self, results: &TestResults) -> Result<()> {
        if !self.has_on_suite_end {
            return Ok(());
        }
        if !self.is_trusted() {
            anyhow::bail!(
                "reporter '{}': refusing to execute untrusted script {}",
                self.name,
                self.path.display()
            );
        }
        let value = serde_json::to_value(results).context("failed to serialize suite results")?;
        let dynamic = rhai::serde::to_dynamic(&value).context("failed to convert suite results")?;
        self.engine
            .call_fn::<()>(
                &mut rhai::Scope::new(),
                &self.ast,
                "on_suite_end",
                (dynamic,),
            )
            .map_err(|e| anyhow::anyhow!("reporter '{}' on_suite_end error: {e}", self.name))
    }

    fn call_on_bench_chart(
        &self,
        report: &crate::report::bench::BenchReport,
        samples: &[crate::report::bench::BenchTimeSample],
    ) -> Result<Option<Vec<crate::report::bench::BenchCustomChartSeries>>> {
        if !self.has_on_bench_chart {
            return Ok(None);
        }
        if !self.is_trusted() {
            anyhow::bail!(
                "reporter '{}': refusing to execute untrusted script {}",
                self.name,
                self.path.display()
            );
        }
        let sample_count = samples.len();
        let report =
            serde_json::to_value(report).context("failed to serialize benchmark report")?;
        let samples =
            serde_json::to_value(samples).context("failed to serialize benchmark samples")?;
        let report =
            rhai::serde::to_dynamic(&report).context("failed to convert benchmark report")?;
        let samples =
            rhai::serde::to_dynamic(&samples).context("failed to convert benchmark samples")?;
        let output = self
            .engine
            .call_fn::<rhai::Dynamic>(
                &mut rhai::Scope::new(),
                &self.ast,
                "on_bench_chart",
                (report, samples),
            )
            .map_err(|e| anyhow::anyhow!("reporter '{}' on_bench_chart error: {e}", self.name))?;
        let output: serde_json::Value = rhai::serde::from_dynamic(&output)
            .context("on_bench_chart must return an array of chart series")?;
        let series: Vec<crate::report::bench::BenchCustomChartSeries> =
            serde_json::from_value(output)
                .context("on_bench_chart must return an array of chart series")?;
        validate_bench_chart_series(&series, sample_count)?;
        Ok(Some(series))
    }
}

fn validate_bench_chart_series(
    series: &[crate::report::bench::BenchCustomChartSeries],
    sample_count: usize,
) -> Result<()> {
    if series.len() > 32 {
        anyhow::bail!("on_bench_chart may return at most 32 series");
    }
    for item in series {
        if item.label.trim().is_empty() || item.label.chars().count() > 80 {
            anyhow::bail!("chart labels must contain 1 to 80 characters");
        }
        if item.units.trim().is_empty() || item.units.chars().count() > 32 {
            anyhow::bail!("chart units must contain 1 to 32 characters");
        }
        if item.values.len() != sample_count {
            anyhow::bail!("each chart series must return one value per sample");
        }
        if item.values.iter().any(|value| !value.is_finite()) {
            anyhow::bail!("chart values must be finite numbers");
        }
    }
    Ok(())
}

impl Reporter for RhaiReporter {
    fn on_test_start(&self, test_name: &str) {
        if let Err(e) = self.call_on_test_start(test_name) {
            tracing::error!("{e}");
        }
    }

    fn on_test_end(&self, test_name: &str, result: &TestResult) {
        if let Err(e) = self.call_on_test_end(test_name, result) {
            tracing::error!("{e}");
        }
    }

    fn on_suite_end(&self, results: &TestResults) -> Result<()> {
        self.call_on_suite_end(results)
    }
}

pub fn load_rhai_reporters(dir: &Path) -> Vec<Box<dyn Reporter>> {
    let mut reporters: Vec<Box<dyn Reporter>> = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!("failed to read plugin directory {}: {e}", dir.display());
            return reporters;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("rhai") {
            continue;
        }
        match RhaiReporter::load(&path) {
            Ok(Some(reporter)) => {
                tracing::debug!("loaded reporter from {}", path.display());
                reporters.push(Box::new(reporter));
            }
            Ok(None) => {}
            Err(e) => tracing::error!("skipping reporter script {}: {e:#}", path.display()),
        }
    }
    reporters
}

pub fn load_all_configured_reporters() -> Vec<Box<dyn Reporter>> {
    let mut reporters = Vec::new();
    let project_dir = apif_plugins::rhai_plugin::project_plugin_dir();
    if project_dir.is_dir() {
        reporters.extend(load_rhai_reporters(&project_dir));
    }
    if let Some(dir) = apif_plugins::rhai_plugin::user_plugin_dir()
        && dir.is_dir()
    {
        reporters.extend(load_rhai_reporters(&dir));
    }
    reporters
}

pub fn load_configured_bench_chart_series(
    report: &crate::report::bench::BenchReport,
    samples: &[crate::report::bench::BenchTimeSample],
) -> Vec<crate::report::bench::BenchCustomChartSeries> {
    let dirs = std::iter::once(apif_plugins::rhai_plugin::project_plugin_dir())
        .chain(apif_plugins::rhai_plugin::user_plugin_dir())
        .filter(|dir| dir.is_dir());
    let mut series = Vec::new();
    for dir in dirs {
        let mut paths: Vec<_> = match std::fs::read_dir(&dir) {
            Ok(entries) => entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("rhai"))
                .collect(),
            Err(error) => {
                eprintln!(
                    "failed to read benchmark chart scripts in {}: {error}",
                    dir.display()
                );
                continue;
            }
        };
        paths.sort();
        for path in paths {
            match RhaiReporter::load(&path) {
                Ok(Some(reporter)) if reporter.has_on_bench_chart => {
                    match reporter.call_on_bench_chart(report, samples) {
                        Ok(Some(mut charts)) => series.append(&mut charts),
                        Ok(None) => {}
                        Err(error) => eprintln!("{error:#}"),
                    }
                }
                Ok(_) => {}
                Err(error) => eprintln!(
                    "skipping benchmark chart script {}: {error:#}",
                    path.display()
                ),
            }
        }
    }
    series
}

#[cfg(all(test, not(miri)))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    fn load_trusted(path: &std::path::Path) -> super::RhaiReporter {
        let reporter = super::RhaiReporter::load(path).unwrap().unwrap();
        let _ = reporter.trusted.set(true);
        reporter
    }
    use super::*;
    use apif_state::TestMeta;

    fn write_script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn assertion_only_script_is_not_a_reporter() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(dir.path(), "assert_only.rhai", "fn check() { true }");
        assert!(RhaiReporter::load(&path).unwrap().is_none());
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn script_with_any_hook_is_detected_as_a_reporter() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "reporter.rhai",
            "fn on_suite_end(results) { () }",
        );
        assert!(RhaiReporter::load(&path).unwrap().is_some());
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn benchmark_chart_hook_receives_aggregate_report_and_bounded_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "bench_chart.rhai",
            r#"fn on_bench_chart(report, samples) {
                if report.summary.count != 100 { throw "missing report"; }
                if samples.len() != 1 || samples[0].elapsed_ms != 1000 { throw "missing samples"; }
                [#{ label: "custom", units: "requests", values: [samples[0].count] }]
            }"#,
        );
        let reporter = load_trusted(&path);
        let report = crate::report::bench::BenchReport::new(crate::report::bench::BenchRunInfo {
            started_at: 1,
            ended_at: 2,
            end_reason: "normal".into(),
            tool: "grpctestify".into(),
            tool_version: "1".into(),
        });
        let mut report = report;
        report.summary.count = 100;
        let samples = [crate::report::bench::BenchTimeSample {
            elapsed_ms: 1000,
            count: 3,
            ..Default::default()
        }];

        let output = reporter
            .call_on_bench_chart(&report, &samples)
            .unwrap()
            .unwrap();
        assert_eq!(output[0].label, "custom");
        assert_eq!(output[0].values[0], 3.0);
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn benchmark_chart_hook_rejects_misaligned_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "bad_chart.rhai",
            r#"fn on_bench_chart(report, samples) {
                [#{ label: "custom", units: "widgets", values: [] }]
            }"#,
        );
        let reporter = load_trusted(&path);
        let report = crate::report::bench::BenchReport::new(crate::report::bench::BenchRunInfo {
            started_at: 1,
            ended_at: 2,
            end_reason: "normal".into(),
            tool: "grpctestify".into(),
            tool_version: "1".into(),
        });
        let samples = [crate::report::bench::BenchTimeSample::default()];

        let error = reporter.call_on_bench_chart(&report, &samples).unwrap_err();

        assert!(error.to_string().contains("one value per sample"));
        let html = report.to_html_with_time_series(&samples);
        assert!(html.contains("Request rate"));
        assert!(html.contains("Application payload"));
        assert!(!html.contains("custom"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn benchmark_chart_hook_reuses_trust_and_error_behavior() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "untrusted_chart.rhai",
            "fn on_bench_chart(report, samples) { throw \"must not run\"; }",
        );
        let reporter = RhaiReporter::load(&path).unwrap().unwrap();
        reporter.trusted.set(false).unwrap();
        let report = crate::report::bench::BenchReport::new(crate::report::bench::BenchRunInfo {
            started_at: 1,
            ended_at: 2,
            end_reason: "normal".into(),
            tool: "grpctestify".into(),
            tool_version: "1".into(),
        });

        let error = reporter
            .call_on_bench_chart(&report, &[])
            .unwrap_err()
            .to_string();

        assert!(error.contains("refusing to execute untrusted script"));

        let path = write_script(
            dir.path(),
            "throwing_chart.rhai",
            "fn on_bench_chart(report, samples) { throw \"chart failure\"; }",
        );
        let reporter = load_trusted(&path);
        let error = reporter
            .call_on_bench_chart(&report, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("chart failure"));
    }

    #[test]
    fn benchmark_chart_hook_rejects_invalid_labels_units_and_numbers() {
        let invalid = [
            crate::report::bench::BenchCustomChartSeries {
                label: " ".into(),
                units: "widgets".into(),
                values: vec![1.0],
            },
            crate::report::bench::BenchCustomChartSeries {
                label: "custom".into(),
                units: "".into(),
                values: vec![1.0],
            },
            crate::report::bench::BenchCustomChartSeries {
                label: "custom".into(),
                units: "widgets".into(),
                values: vec![f64::NAN],
            },
        ];

        for series in invalid {
            assert!(validate_bench_chart_series(&[series], 1).is_err());
        }
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn documented_benchmark_chart_example_renders_with_built_in_charts() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "bench_chart.rhai",
            include_str!("../../examples/plugins/bench_chart_series.rhai"),
        );
        let reporter = load_trusted(&path);
        let mut report =
            crate::report::bench::BenchReport::new(crate::report::bench::BenchRunInfo {
                started_at: 1,
                ended_at: 2,
                end_reason: "normal".into(),
                tool: "grpctestify".into(),
                tool_version: "1".into(),
            });
        report.summary.count = 30;
        let samples = vec![
            crate::report::bench::BenchTimeSample {
                elapsed_ms: 1000,
                count: 10,
                target_rps: 12.0,
                latency_p25_ns: 1_000_000,
                latency_p50_ns: 2_000_000,
                latency_p95_ns: 5_000_000,
                grpc_status_counts: std::collections::BTreeMap::from([("OK".into(), 10)]),
                request_payload_bytes: 100,
                response_payload_bytes: 200,
            },
            crate::report::bench::BenchTimeSample {
                elapsed_ms: 2000,
                count: 20,
                target_rps: 24.0,
                latency_p25_ns: 2_000_000,
                latency_p50_ns: 3_000_000,
                latency_p95_ns: 6_000_000,
                grpc_status_counts: std::collections::BTreeMap::from([("OK".into(), 20)]),
                request_payload_bytes: 300,
                response_payload_bytes: 400,
            },
        ];
        let custom = reporter
            .call_on_bench_chart(&report, &samples)
            .unwrap()
            .unwrap();
        let html = report.to_html_with_chart_series(&samples, &custom);

        for chart in [
            "Request rate",
            "Latency",
            "Response statuses",
            "Application payload",
            "Response payload total",
        ] {
            assert!(html.contains(chart), "missing chart {chart}");
        }
        assert!(html.contains("bytes &#x2f; interval"));
        assert!(html.contains("<polyline"));
        assert!(!html.contains("https://"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn on_test_end_receives_the_real_name_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "check_data.rhai",
            r#"fn on_test_end(name, result) {
                if name != "svc.Thing/Do" { throw "wrong name: " + name; }
                if result.status != "Fail" { throw "wrong status: " + result.status; }
                if result.duration_ms != 42 { throw "wrong duration: " + result.duration_ms; }
            }"#,
        );
        let reporter = load_trusted(&path);
        let result = TestResult::fail("svc.Thing/Do", "boom".into(), 42, None);
        reporter.call_on_test_end("svc.Thing/Do", &result).unwrap();
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn slow_test_alert_uses_the_reported_duration_without_wall_clock_timing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "slow_test_alert.rhai",
            include_str!("../../examples/plugins/slow_test_alert.rhai"),
        );
        let mut reporter = load_trusted(&path);
        let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = std::sync::Arc::clone(&output);
        reporter.engine.on_print(move |line| {
            captured.lock().unwrap().push(line.to_string());
        });

        reporter
            .call_on_test_end("slow.gctf", &TestResult::pass("slow.gctf", 201, None))
            .unwrap();
        reporter
            .call_on_test_end("fast.gctf", &TestResult::pass("fast.gctf", 200, None))
            .unwrap();

        assert_eq!(*output.lock().unwrap(), ["SLOW (201ms > 200ms): slow.gctf"]);
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn on_test_end_actually_fails_when_data_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "always_wrong.rhai",
            r#"fn on_test_end(name, result) { throw "deliberately wrong"; }"#,
        );
        let reporter = load_trusted(&path);
        let result = TestResult::pass("a.gctf", 5, None);
        let err = reporter.call_on_test_end("a.gctf", &result).unwrap_err();
        assert!(err.to_string().contains("deliberately wrong"), "{err}");
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn on_suite_end_receives_aggregate_counts_and_full_results() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "suite.rhai",
            r#"fn on_suite_end(results) {
                if results.total != 2 { throw "wrong total: " + results.total; }
                if results.passed != 1 { throw "wrong passed: " + results.passed; }
                if results.failed != 1 { throw "wrong failed: " + results.failed; }
                if results.results.len() != 2 { throw "wrong results length"; }
            }"#,
        );
        let reporter = load_trusted(&path);

        let mut results = TestResults::new();
        results.add(TestResult::pass("a.gctf", 5, None));
        results.add(TestResult::fail("b.gctf", "boom".into(), 5, None));

        reporter.on_suite_end(&results).unwrap();
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn a_hook_that_throws_surfaces_as_an_error_from_on_suite_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "throws.rhai",
            "fn on_suite_end(r) { throw \"boom\"; }",
        );
        let reporter = load_trusted(&path);
        let err = reporter.on_suite_end(&TestResults::new()).unwrap_err();
        assert!(err.to_string().contains("boom"), "{err}");
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn meta_and_optional_fields_serialize_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_script(
            dir.path(),
            "meta.rhai",
            r#"fn on_test_end(name, result) {
                if result.meta.owner != "team-x" { throw "missing meta: " + result.meta.owner; }
            }"#,
        );
        let reporter = load_trusted(&path);
        let mut result = TestResult::pass("a.gctf", 5, None);
        result.meta = TestMeta {
            owner: Some("team-x".to_string()),
            ..Default::default()
        };
        reporter.call_on_test_end("a.gctf", &result).unwrap();
    }
}
