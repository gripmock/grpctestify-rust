#![allow(clippy::unwrap_used, clippy::expect_used)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as FmtWrite;

pub const BENCH_REPORT_SCHEMA_VERSION: &str = "bench_report_schema_v4";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchRunInfo {
    pub started_at: i64,
    pub ended_at: i64,
    pub end_reason: String,
    pub tool: String,
    pub tool_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BenchOptionValue {
    pub value: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BenchSummary {
    pub count: u64,
    pub ok: u64,
    pub errors: u64,
    pub passed: u64,
    pub failed: u64,
    pub total_ns: u64,
    pub average_ns: u64,
    pub fastest_ns: u64,
    pub slowest_ns: u64,
    pub rps_observed: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchStats {
    pub count: u64,
    pub rps_observed: f64,
    pub lag_average_ns: u64,
    pub lag_p50_ns: u64,
    pub lag_p95_ns: u64,
    pub lag_max_ns: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchPercentile {
    pub percentile: f64,
    pub latency_ns: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchHistogramBucket {
    pub lower_ns: u64,
    pub upper_ns: u64,
    pub count: u64,
    pub frequency: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchThresholdResult {
    pub metric: String,
    pub expr: String,
    pub passed: bool,
    pub actual: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchDetail {
    pub timestamp: i64,
    pub latency_ns: u64,
    pub status: String,
    pub error: Option<String>,
    #[serde(default = "unknown_endpoint")]
    pub endpoint: String,
    #[serde(default)]
    pub concurrency: u32,
}

fn unknown_endpoint() -> String {
    "unknown".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRuntimeStats {
    pub dimension_lookups: u64,
    pub dimension_hits: u64,
    pub dimension_misses: u64,
    pub in_memory_lookups: u64,
    pub indexed_lookups: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourcesRuntime {
    pub source_stats: BTreeMap<String, SourceRuntimeStats>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientCost {
    pub cpu_seconds: f64,
    pub cpu_us_per_request: f64,
    pub rps_per_core: f64,
    pub cores_used: f64,
    pub host_cores: usize,
    pub generator_limited: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema_version: String,
    pub run: BenchRunInfo,
    pub options_resolved: BTreeMap<String, BenchOptionValue>,
    pub summary: BenchSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<DispatchStats>,
    pub latency_distribution: Vec<BenchPercentile>,
    pub histogram: Vec<BenchHistogramBucket>,
    pub grpc_status_distribution: BTreeMap<String, u64>,
    pub error_distribution: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub error_examples: BTreeMap<String, String>,
    pub threshold_evaluation: Vec<BenchThresholdResult>,
    pub details: Vec<BenchDetail>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub details_truncated: bool,
    #[serde(default)]
    pub latency_excludes_errors: bool,
    pub tags: BTreeMap<String, String>,
    pub sources_runtime: Option<SourcesRuntime>,
    pub per_endpoint: Vec<PerEndpointSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cost: Option<ClientCost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<BenchLevelSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_series: Vec<BenchTimeSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BenchTimeSample {
    pub elapsed_ms: u64,
    pub count: u64,
    pub target_rps: f64,
    pub latency_p25_ns: u64,
    pub latency_p50_ns: u64,
    pub latency_p95_ns: u64,
    pub grpc_status_counts: BTreeMap<String, u64>,
    pub request_payload_bytes: u64,
    pub response_payload_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchCustomChartSeries {
    pub label: String,
    pub units: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchLevelSummary {
    pub concurrency: u32,
    pub summary: BenchSummary,
    pub latency_distribution: Vec<BenchPercentile>,
    pub grpc_status_distribution: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerEndpointSummary {
    pub endpoint: String,
    pub count: u64,
    pub errors: u64,
    pub latency_p50: u64,
    pub latency_p90: u64,
    pub latency_p95: u64,
    pub latency_p99: u64,
}

impl BenchReport {
    pub fn new(run: BenchRunInfo) -> Self {
        Self {
            schema_version: BENCH_REPORT_SCHEMA_VERSION.to_string(),
            run,
            options_resolved: BTreeMap::new(),
            summary: BenchSummary::default(),
            dispatch: None,
            latency_distribution: Vec::new(),
            histogram: Vec::new(),
            grpc_status_distribution: BTreeMap::new(),
            error_distribution: BTreeMap::new(),
            error_examples: BTreeMap::new(),
            threshold_evaluation: Vec::new(),
            details: Vec::new(),
            details_truncated: false,
            latency_excludes_errors: false,
            tags: BTreeMap::new(),
            sources_runtime: None,
            per_endpoint: Vec::new(),
            client_cost: None,
            levels: Vec::new(),
            time_series: Vec::new(),
        }
    }

    pub fn thresholds_passed(&self) -> bool {
        self.threshold_evaluation.iter().all(|t| t.passed)
    }

    pub fn failure_reason(&self) -> Option<String> {
        if self.summary.count > 0 && self.summary.passed == 0 {
            return Some(format!(
                "Benchmark measured nothing — all {} request(s) failed (target likely misconfigured or unreachable)",
                self.summary.count
            ));
        }
        if !self.thresholds_passed() {
            return Some("Benchmark thresholds failed".to_string());
        }
        None
    }
}

impl BenchReport {
    pub fn to_prometheus_summary(&self) -> String {
        let mut lines = Vec::new();
        lines.push("# TYPE grpctestify_bench_count gauge".to_string());
        lines.push(format!("grpctestify_bench_count {}", self.summary.count));
        lines.push("# TYPE grpctestify_bench_total_ns gauge".to_string());
        lines.push(format!(
            "grpctestify_bench_total_ns {}",
            self.summary.total_ns
        ));
        lines.push("# TYPE grpctestify_bench_average_ns gauge".to_string());
        lines.push(format!(
            "grpctestify_bench_average_ns {}",
            self.summary.average_ns
        ));
        lines.push("# TYPE grpctestify_bench_fastest_ns gauge".to_string());
        lines.push(format!(
            "grpctestify_bench_fastest_ns {}",
            self.summary.fastest_ns
        ));
        lines.push("# TYPE grpctestify_bench_slowest_ns gauge".to_string());
        lines.push(format!(
            "grpctestify_bench_slowest_ns {}",
            self.summary.slowest_ns
        ));
        lines.push("# TYPE grpctestify_bench_rps_observed gauge".to_string());
        lines.push(format!(
            "grpctestify_bench_rps_observed {}",
            self.summary.rps_observed
        ));
        if let Some(dispatch) = &self.dispatch {
            lines.push("# TYPE grpctestify_bench_dispatch_count gauge".to_string());
            lines.push(format!(
                "grpctestify_bench_dispatch_count {}",
                dispatch.count
            ));
            lines.push("# TYPE grpctestify_bench_dispatch_rps gauge".to_string());
            lines.push(format!(
                "grpctestify_bench_dispatch_rps {}",
                dispatch.rps_observed
            ));
            lines.push("# TYPE grpctestify_bench_dispatch_lag_average_ns gauge".to_string());
            lines.push(format!(
                "grpctestify_bench_dispatch_lag_average_ns {}",
                dispatch.lag_average_ns
            ));
            lines.push("# TYPE grpctestify_bench_dispatch_lag_p50_ns gauge".to_string());
            lines.push(format!(
                "grpctestify_bench_dispatch_lag_p50_ns {}",
                dispatch.lag_p50_ns
            ));
            lines.push("# TYPE grpctestify_bench_dispatch_lag_p95_ns gauge".to_string());
            lines.push(format!(
                "grpctestify_bench_dispatch_lag_p95_ns {}",
                dispatch.lag_p95_ns
            ));
            lines.push("# TYPE grpctestify_bench_dispatch_lag_max_ns gauge".to_string());
            lines.push(format!(
                "grpctestify_bench_dispatch_lag_max_ns {}",
                dispatch.lag_max_ns
            ));
        }

        lines.push("# TYPE grpctestify_bench_threshold_passed gauge".to_string());
        for t in &self.threshold_evaluation {
            let passed = if t.passed { 1 } else { 0 };
            lines.push(format!(
                "grpctestify_bench_threshold_passed{{metric=\"{}\",expr=\"{}\"}} {}",
                escape_prometheus_label(&t.metric),
                escape_prometheus_label(&t.expr),
                passed
            ));
        }

        lines.join("\n")
    }

    pub fn to_summary_text(&self, compact: bool) -> String {
        use crate::style::{fail_style, pass_style, rule};
        let mut out = String::new();
        let heavy = rule('═', 80);
        let light = rule('─', 80);

        let _ = writeln!(out, "{heavy}");
        let _ = writeln!(out, "📊 Benchmark Summary");
        let _ = writeln!(out, "{light}");
        let _ = writeln!(out, "   • Count:        {}", self.summary.count);
        let _ = writeln!(
            out,
            "   • Total:        {}",
            format_ns(self.summary.total_ns)
        );
        let _ = writeln!(
            out,
            "   • Slowest:      {}",
            format_ns(self.summary.slowest_ns)
        );
        let _ = writeln!(
            out,
            "   • Fastest:      {}",
            format_ns(self.summary.fastest_ns)
        );
        let _ = writeln!(
            out,
            "   • Average:      {}",
            format_ns(self.summary.average_ns)
        );
        let _ = writeln!(out, "   • Requests/sec: {:.2}", self.summary.rps_observed);
        if let Some(dispatch) = &self.dispatch {
            let _ = writeln!(
                out,
                "   • Dispatch:      {} at {:.2} rps; lag avg/p50/p95/max {}/{}/{}/{}",
                dispatch.count,
                dispatch.rps_observed,
                format_ns(dispatch.lag_average_ns),
                format_ns(dispatch.lag_p50_ns),
                format_ns(dispatch.lag_p95_ns),
                format_ns(dispatch.lag_max_ns),
            );
        }

        if let Some(cost) = &self.client_cost {
            let _ = writeln!(
                out,
                "   • Client cost:  {:.1} µs CPU/request, {:.2}/{} cores, {:.0} rps/core",
                cost.cpu_us_per_request, cost.cores_used, cost.host_cores, cost.rps_per_core
            );
            for limit in &cost.limits {
                let _ = writeln!(out, "     {}", fail_style().apply_to(format!("⚠ {limit}")));
            }
        }

        if !self.threshold_evaluation.is_empty() {
            let passed = self
                .threshold_evaluation
                .iter()
                .filter(|t| t.passed)
                .count();
            let total = self.threshold_evaluation.len();
            let text = format!("{passed}/{total} passed");
            let styled = if passed == total {
                pass_style().apply_to(text).to_string()
            } else {
                fail_style().apply_to(text).to_string()
            };
            let _ = writeln!(out, "   • Thresholds:   {styled}");
        }

        if compact {
            let _ = writeln!(out, "{light}");
            out.push_str("📈 Latency distribution:\n");
            for p in &self.latency_distribution {
                out.push_str(&format!(
                    "   {:>5.2}% in {}\n",
                    p.percentile,
                    format_ns(p.latency_ns)
                ));
            }
            append_status_and_errors(&mut out, self);
            let _ = writeln!(out, "{heavy}");
            return out;
        }

        let _ = writeln!(out, "{light}");
        out.push_str("📊 Response time histogram:\n");
        for bucket in &self.histogram {
            let mark = if bucket.upper_ns > 0 {
                format_histogram_mark_ms(bucket.upper_ns)
            } else {
                format_histogram_mark_ms(bucket.lower_ns)
            };
            let bars = histogram_bars(bucket.frequency);
            let count_str = format!("[{}]", bucket.count);
            let _ = writeln!(out, "   {:>9} {:<7} |{}", mark, count_str, bars);
        }

        let _ = writeln!(out, "{light}");
        out.push_str("📈 Latency distribution:\n");
        for p in &self.latency_distribution {
            out.push_str(&format!(
                "   {} in {}\n",
                format_percentile(p.percentile),
                format_ns(p.latency_ns)
            ));
        }

        append_status_and_errors(&mut out, self);
        let _ = writeln!(out, "{heavy}");
        out
    }
}

const BENCH_HTML_TEMPLATE: &str = include_str!("../templates/bench.html");

fn pct_of(value: u64, max: u64) -> u32 {
    if max == 0 {
        0
    } else {
        ((value as f64 / max as f64) * 100.0).round() as u32
    }
}

#[derive(serde::Serialize)]
struct BenchLatRow {
    percentile_label: String,
    latency_ms: String,
    pct_of_max: u32,
}

#[derive(serde::Serialize)]
struct BenchEndpointRow<'a> {
    endpoint: &'a str,
    count: u64,
    errors: u64,
    p50: String,
    p90: String,
    p95: String,
    p99: String,
}

#[derive(serde::Serialize)]
struct BenchHtmlContext<'a> {
    count: u64,
    ok: u64,
    errors: u64,
    total: String,
    avg: String,
    fastest: String,
    slowest: String,
    rps: String,
    latency_distribution: Vec<BenchLatRow>,
    per_endpoint: Vec<BenchEndpointRow<'a>>,
    charts: Vec<BenchSvgChart>,
}

#[derive(serde::Serialize)]
struct BenchSvgChart {
    title: String,
    units: String,
    series: Vec<BenchSvgSeries>,
    insufficient: bool,
}

#[derive(serde::Serialize)]
struct BenchSvgSeries {
    name: String,
    points: String,
    color: &'static str,
}

impl BenchReport {
    pub fn to_html(&self) -> String {
        self.to_html_with_chart_series(&[], &[])
    }

    pub fn to_html_with_time_series(&self, samples: &[BenchTimeSample]) -> String {
        self.to_html_with_chart_series(samples, &[])
    }

    pub fn to_html_with_chart_series(
        &self,
        samples: &[BenchTimeSample],
        custom_series: &[BenchCustomChartSeries],
    ) -> String {
        let max_latency_ns = self
            .latency_distribution
            .iter()
            .map(|p| p.latency_ns)
            .max()
            .unwrap_or(0);
        let latency_distribution: Vec<BenchLatRow> = self
            .latency_distribution
            .iter()
            .map(|p| BenchLatRow {
                percentile_label: format!("p{:.0}", p.percentile),
                latency_ms: format!("{:.3}", p.latency_ns as f64 / 1_000_000.0),
                pct_of_max: pct_of(p.latency_ns, max_latency_ns),
            })
            .collect();
        let per_endpoint: Vec<BenchEndpointRow> = self
            .per_endpoint
            .iter()
            .map(|ep| BenchEndpointRow {
                endpoint: &ep.endpoint,
                count: ep.count,
                errors: ep.errors,
                p50: format!("{:.3}", ep.latency_p50 as f64 / 1_000_000.0),
                p90: format!("{:.3}", ep.latency_p90 as f64 / 1_000_000.0),
                p95: format!("{:.3}", ep.latency_p95 as f64 / 1_000_000.0),
                p99: format!("{:.3}", ep.latency_p99 as f64 / 1_000_000.0),
            })
            .collect();
        let mut charts = bench_svg_charts(samples);
        charts.extend(custom_series.iter().map(|series| {
            svg_chart(
                &series.label,
                &series.units,
                &samples
                    .iter()
                    .map(|sample| sample.elapsed_ms)
                    .collect::<Vec<_>>(),
                vec![(series.label.clone(), series.values.clone())],
            )
        }));

        let ctx = BenchHtmlContext {
            count: self.summary.count,
            ok: self.summary.ok,
            errors: self.summary.errors,
            total: format_ns(self.summary.total_ns),
            avg: format!("{:.3}", self.summary.average_ns as f64 / 1_000_000.0),
            fastest: format!("{:.3}", self.summary.fastest_ns as f64 / 1_000_000.0),
            slowest: format!("{:.3}", self.summary.slowest_ns as f64 / 1_000_000.0),
            rps: format!("{:.2}", self.summary.rps_observed),
            latency_distribution,
            per_endpoint,
            charts,
        };

        let mut env = minijinja::Environment::new();
        env.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
        env.add_template("bench.html", BENCH_HTML_TEMPLATE)
            .expect("invalid built-in bench HTML template");
        env.get_template("bench.html")
            .unwrap()
            .render(minijinja::value::Serde(&ctx))
            .expect("failed to render bench HTML report")
    }
}

fn bench_svg_charts(samples: &[BenchTimeSample]) -> Vec<BenchSvgChart> {
    let elapsed: Vec<u64> = samples.iter().map(|sample| sample.elapsed_ms).collect();
    let observed_rps: Vec<f64> = samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let start = index
                .checked_sub(1)
                .map_or(0, |previous| samples[previous].elapsed_ms);
            let span_ms = sample.elapsed_ms.saturating_sub(start).max(1);
            sample.count as f64 * 1000.0 / span_ms as f64
        })
        .collect();
    let statuses: BTreeMap<String, Vec<f64>> = samples
        .iter()
        .flat_map(|sample| sample.grpc_status_counts.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|status| {
            let values = samples
                .iter()
                .map(|sample| {
                    sample
                        .grpc_status_counts
                        .get(&status)
                        .copied()
                        .unwrap_or_default() as f64
                })
                .collect();
            (status, values)
        })
        .collect();

    vec![
        svg_chart(
            "Request rate",
            "requests / second",
            &elapsed,
            vec![
                ("Observed RPS".to_string(), observed_rps),
                (
                    "Target RPS".to_string(),
                    samples.iter().map(|sample| sample.target_rps).collect(),
                ),
            ],
        ),
        svg_chart(
            "Latency",
            "milliseconds",
            &elapsed,
            vec![
                (
                    "p25".to_string(),
                    samples
                        .iter()
                        .map(|sample| sample.latency_p25_ns as f64 / 1_000_000.0)
                        .collect(),
                ),
                (
                    "p50".to_string(),
                    samples
                        .iter()
                        .map(|sample| sample.latency_p50_ns as f64 / 1_000_000.0)
                        .collect(),
                ),
                (
                    "p95".to_string(),
                    samples
                        .iter()
                        .map(|sample| sample.latency_p95_ns as f64 / 1_000_000.0)
                        .collect(),
                ),
            ],
        ),
        svg_chart(
            "Response statuses",
            "responses / interval",
            &elapsed,
            statuses.into_iter().collect(),
        ),
        svg_chart(
            "Application payload",
            "bytes / interval",
            &elapsed,
            vec![
                (
                    "Request bytes".to_string(),
                    samples
                        .iter()
                        .map(|sample| sample.request_payload_bytes as f64)
                        .collect(),
                ),
                (
                    "Response bytes".to_string(),
                    samples
                        .iter()
                        .map(|sample| sample.response_payload_bytes as f64)
                        .collect(),
                ),
            ],
        ),
    ]
}

fn svg_chart(
    title: &str,
    units: &str,
    elapsed_ms: &[u64],
    values: Vec<(String, Vec<f64>)>,
) -> BenchSvgChart {
    const COLORS: [&str; 6] = [
        "#2563eb", "#dc2626", "#059669", "#d97706", "#7c3aed", "#0891b2",
    ];
    let insufficient = elapsed_ms.len() < 2;
    let min_value = values
        .iter()
        .flat_map(|(_, values)| values)
        .copied()
        .fold(0.0_f64, f64::min);
    let max_value = values
        .iter()
        .flat_map(|(_, values)| values)
        .copied()
        .fold(0.0_f64, f64::max);
    let magnitude = max_value.abs().max(min_value.abs());
    let normalized_min = if magnitude == 0.0 {
        0.0
    } else {
        min_value / magnitude
    };
    let normalized_span = if magnitude == 0.0 {
        0.0
    } else {
        max_value / magnitude - normalized_min
    };
    let first_elapsed = elapsed_ms.first().copied().unwrap_or_default();
    let last_elapsed = elapsed_ms.last().copied().unwrap_or_default();
    let elapsed_span = last_elapsed.saturating_sub(first_elapsed);
    let series = values
        .into_iter()
        .enumerate()
        .map(|(index, (name, values))| {
            let points = elapsed_ms
                .iter()
                .zip(values)
                .enumerate()
                .map(|(point_index, (elapsed, value))| {
                    let x = if elapsed_span == 0 {
                        40.0 + 680.0 * point_index as f64 / (elapsed_ms.len() - 1).max(1) as f64
                    } else {
                        40.0 + elapsed.saturating_sub(first_elapsed) as f64 / elapsed_span as f64
                            * 680.0
                    };
                    let y = if normalized_span == 0.0 {
                        75.0
                    } else {
                        130.0 - (value / magnitude - normalized_min) / normalized_span * 110.0
                    };
                    format!("{x:.1},{y:.1}")
                })
                .collect::<Vec<_>>()
                .join(" ");
            BenchSvgSeries {
                name,
                points,
                color: COLORS[index % COLORS.len()],
            }
        })
        .collect();
    BenchSvgChart {
        title: title.to_string(),
        units: units.to_string(),
        series,
        insufficient,
    }
}

fn append_status_and_errors(out: &mut String, report: &BenchReport) {
    let light = crate::style::rule('─', 80);
    let _ = writeln!(out, "{light}");
    out.push_str("🚦 Status code distribution:\n");
    if report.grpc_status_distribution.is_empty() {
        out.push_str("   (none)\n");
    } else {
        for (status, count) in &report.grpc_status_distribution {
            let _ = writeln!(out, "   • {}: {} responses", status, count);
        }
    }

    out.push_str("⚠️  Error distribution:\n");
    if report.error_distribution.is_empty() {
        out.push_str("   (none)\n");
    } else {
        for (err, count) in &report.error_distribution {
            let _ = writeln!(out, "   • {}× {}", count, err);
        }
    }

    if !report.per_endpoint.is_empty() {
        let _ = writeln!(out, "{light}");
        out.push_str("🎯 Per-endpoint breakdown:\n");
        for ep in &report.per_endpoint {
            out.push_str(&format!(
                "   {}: {} req, {} err, p50={} p90={} p95={} p99={}\n",
                ep.endpoint,
                ep.count,
                ep.errors,
                format_ns(ep.latency_p50),
                format_ns(ep.latency_p90),
                format_ns(ep.latency_p95),
                format_ns(ep.latency_p99),
            ));
        }
    }
}

fn format_ns(ns: u64) -> String {
    if ns >= 1_000_000_000 {
        format!("{:.2} s", ns as f64 / 1_000_000_000.0)
    } else if ns >= 1_000_000 {
        format!("{:.2} ms", ns as f64 / 1_000_000.0)
    } else if ns >= 1_000 {
        format!("{:.2} us", ns as f64 / 1_000.0)
    } else {
        format!("{} ns", ns)
    }
}

fn histogram_bars(frequency: f64) -> String {
    let n = (frequency * 40.0).round() as usize;
    "∎".repeat(n)
}

fn format_histogram_mark_ms(ns: u64) -> String {
    format!("{:.3}", ns as f64 / 1_000_000.0)
}

fn format_percentile(p: f64) -> String {
    if (p - p.round()).abs() < f64::EPSILON {
        format!("{:>3.0}%", p)
    } else {
        format!("{:>5.2}%", p)
    }
}

fn escape_prometheus_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report() -> BenchReport {
        let mut report = BenchReport::new(BenchRunInfo {
            started_at: 1,
            ended_at: 2,
            end_reason: "normal".to_string(),
            tool: "grpctestify".to_string(),
            tool_version: "1.0.0".to_string(),
        });
        report.summary = BenchSummary {
            count: 100,
            ok: 99,
            errors: 1,
            passed: 99,
            failed: 1,
            total_ns: 1_000_000,
            average_ns: 10_000,
            fastest_ns: 1_000,
            slowest_ns: 100_000,
            rps_observed: 500.0,
        };
        report.threshold_evaluation.push(BenchThresholdResult {
            metric: "latency_ms.p(95)".to_string(),
            expr: "<120".to_string(),
            passed: true,
            actual: "115".to_string(),
            reason: None,
        });
        report
    }

    #[test]
    fn a_fully_failed_run_is_a_failure() {
        let mut report = sample_report();
        report.summary.count = 100;
        report.summary.passed = 0;
        report.threshold_evaluation.clear();
        assert!(
            report
                .failure_reason()
                .is_some_and(|why| why.contains("measured nothing")),
            "a run where nothing passed is not a measurement"
        );
    }

    #[test]
    fn a_run_that_expects_an_error_measured_something() {
        let mut report = sample_report();
        report.summary.count = 100;
        report.summary.passed = 100;
        report.threshold_evaluation.clear();
        assert!(report.failure_reason().is_none());
    }

    #[test]
    fn a_failed_threshold_is_a_failure() {
        let mut report = sample_report();
        report.threshold_evaluation.clear();
        report.threshold_evaluation.push(BenchThresholdResult {
            metric: "error_rate_pct".to_string(),
            expr: "<1.0".to_string(),
            passed: false,
            actual: "100.0".to_string(),
            reason: None,
        });
        assert_eq!(
            report.failure_reason().as_deref(),
            Some("Benchmark thresholds failed")
        );
    }

    #[test]
    fn an_empty_run_is_not_a_failure() {
        let mut report = sample_report();
        report.summary.count = 0;
        report.summary.passed = 0;
        report.threshold_evaluation.clear();
        assert!(report.failure_reason().is_none());
    }

    #[test]
    fn thresholds_passed_true() {
        let report = sample_report();
        assert!(report.thresholds_passed());
    }

    #[test]
    fn a_v2_detail_record_reads_with_unknown_endpoint() {
        let detail: BenchDetail =
            serde_json::from_str(r#"{"timestamp":1,"latency_ns":5,"status":"OK","error":null}"#)
                .expect("v2 detail parses");
        assert_eq!(detail.endpoint, "unknown");
    }

    #[test]
    fn a_new_report_declares_schema_v4() {
        let report = sample_report();
        assert_eq!(report.schema_version, "bench_report_schema_v4");
    }

    #[test]
    fn dispatch_metrics_are_rendered_and_old_reports_default_them() {
        let mut report = sample_report();
        report.dispatch = Some(DispatchStats {
            count: 12,
            rps_observed: 6.0,
            lag_average_ns: 2_000_000,
            lag_p50_ns: 1_000_000,
            lag_p95_ns: 5_000_000,
            lag_max_ns: 8_000_000,
        });
        let serialized = serde_json::to_value(&report).expect("serialize report");
        assert_eq!(serialized["dispatch"]["count"], 12);
        assert!(report.to_summary_text(true).contains("Dispatch:"));
        assert!(
            report
                .to_prometheus_summary()
                .contains("grpctestify_bench_dispatch_rps 6")
        );

        let mut old_report = serialized;
        old_report
            .as_object_mut()
            .expect("report object")
            .remove("dispatch");
        let decoded: BenchReport =
            serde_json::from_value(old_report).expect("older report without dispatch metrics");
        assert!(decoded.dispatch.is_none());
    }

    #[test]
    fn to_html_renders_bars_and_escapes_endpoint() {
        let mut report = sample_report();
        report.latency_distribution.push(BenchPercentile {
            percentile: 95.0,
            latency_ns: 12_000_000,
        });
        report.per_endpoint.push(PerEndpointSummary {
            endpoint: "<script>evil</script>".to_string(),
            count: 10,
            errors: 0,
            latency_p50: 1_000_000,
            latency_p90: 2_000_000,
            latency_p95: 3_000_000,
            latency_p99: 4_000_000,
        });

        let html = report.to_html();
        assert!(!html.contains("<script"), "no script tag: {html}");
        assert!(!html.contains("cdn.jsdelivr.net"));
        assert!(html.contains("bar-fill"), "CSS bar chart present");
        assert!(html.contains("p95"));
        assert!(html.contains("12.000"));
        assert!(!html.contains("<script>evil</script>"));
        assert!(html.contains("&lt;script&gt;evil&lt;&#x2f;script&gt;"));
    }

    #[test]
    fn to_html_renders_inline_time_series_charts() {
        let report = sample_report();
        let samples = vec![
            BenchTimeSample {
                elapsed_ms: 1000,
                count: 10,
                target_rps: 12.0,
                latency_p25_ns: 1_000_000,
                latency_p50_ns: 2_000_000,
                latency_p95_ns: 5_000_000,
                grpc_status_counts: BTreeMap::from([
                    ("OK".to_string(), 9),
                    ("Unavailable".to_string(), 1),
                ]),
                request_payload_bytes: 100,
                response_payload_bytes: 200,
            },
            BenchTimeSample {
                elapsed_ms: 2000,
                count: 20,
                target_rps: 24.0,
                latency_p25_ns: 2_000_000,
                latency_p50_ns: 3_000_000,
                latency_p95_ns: 6_000_000,
                grpc_status_counts: BTreeMap::from([("OK".to_string(), 20)]),
                request_payload_bytes: 300,
                response_payload_bytes: 400,
            },
        ];

        let html = report.to_html_with_time_series(&samples);

        for title in [
            "Request rate",
            "Latency",
            "Response statuses",
            "Application payload",
            "Observed RPS",
            "Target RPS",
            "p25",
            "p50",
            "p95",
            "Unavailable",
            "Request bytes",
            "Response bytes",
        ] {
            assert!(html.contains(title), "missing {title}: {html}");
        }
        assert!(html.contains("<svg"));
        assert!(html.contains("<polyline"));
        assert!(!html.contains("https://"));
    }

    #[test]
    fn to_html_marks_empty_and_single_sample_charts_insufficient() {
        let report = sample_report();
        let single_sample = [BenchTimeSample {
            elapsed_ms: 1000,
            count: 4,
            target_rps: 10.0,
            latency_p25_ns: 1,
            latency_p50_ns: 2,
            latency_p95_ns: 3,
            grpc_status_counts: BTreeMap::new(),
            request_payload_bytes: 4,
            response_payload_bytes: 8,
        }];

        for html in [
            report.to_html_with_time_series(&[]),
            report.to_html_with_time_series(&single_sample),
        ] {
            assert!(html.contains("Count</div><div class=\"stat-value\">100"));
            assert_eq!(html.matches("Insufficient time-series samples").count(), 4);
            assert!(!html.contains("<polyline"));
        }
    }

    #[test]
    fn to_html_renders_custom_series_as_an_escaped_inline_chart() {
        let samples = vec![
            BenchTimeSample {
                elapsed_ms: 1000,
                ..Default::default()
            },
            BenchTimeSample {
                elapsed_ms: 2000,
                ..Default::default()
            },
        ];
        let custom = [BenchCustomChartSeries {
            label: "<custom>".into(),
            units: "widgets".into(),
            values: vec![-f64::MAX, f64::MAX],
        }];

        let html = sample_report().to_html_with_chart_series(&samples, &custom);

        assert!(html.contains("&lt;custom&gt;"));
        assert!(html.contains("widgets"));
        assert!(html.contains("<polyline"));
        assert!(!html.contains("NaN"));
        assert!(!html.contains("inf"));
    }

    #[test]
    fn prometheus_summary_contains_core_metrics() {
        let report = sample_report();
        let text = report.to_prometheus_summary();
        assert!(text.contains("grpctestify_bench_count 100"));
        assert!(text.contains("grpctestify_bench_rps_observed 500"));
        assert!(text.contains("grpctestify_bench_threshold_passed"));
    }

    #[test]
    fn summary_text_contains_ghz_like_sections() {
        let mut report = sample_report();
        report.latency_distribution = vec![
            BenchPercentile {
                percentile: 50.0,
                latency_ns: 10_000_000,
            },
            BenchPercentile {
                percentile: 95.0,
                latency_ns: 20_000_000,
            },
        ];
        report.histogram = vec![BenchHistogramBucket {
            lower_ns: 0,
            upper_ns: 10_000_000,
            count: 80,
            frequency: 0.8,
        }];
        report.grpc_status_distribution.insert("OK".to_string(), 99);
        report
            .error_distribution
            .insert("rpc error: code = Internal".to_string(), 1);

        let text = report.to_summary_text(false);
        assert!(text.contains("Benchmark Summary"));
        assert!(text.contains("Response time histogram:"));
        assert!(text.contains("Latency distribution:"));
        assert!(text.contains("Status code distribution:"));
        assert!(text.contains("Error distribution:"));
    }

    #[test]
    fn summary_text_compact_omits_histogram() {
        let report = sample_report();
        let text = report.to_summary_text(true);
        assert!(text.contains("Benchmark Summary"));
        assert!(!text.contains("Response time histogram:"));
    }
}
