use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationStopMode {
    Close,
    Wait,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchOptionSource {
    Cli,
    BenchSection,
    Default,
}

impl BenchOptionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::BenchSection => "bench_section",
            Self::Default => "default",
        }
    }
}

impl DurationStopMode {
    fn parse(raw: &str) -> Result<Self> {
        match raw.trim_ascii().to_ascii_lowercase().as_str() {
            "close" => Ok(Self::Close),
            "wait" => Ok(Self::Wait),
            "ignore" => Ok(Self::Ignore),
            other => anyhow::bail!(
                "invalid duration-stop mode '{}', expected close|wait|ignore",
                other
            ),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BenchProgress {
    pub elapsed_s: f64,
    pub requests: u64,
    pub errors: u64,
    pub rps: f64,
    pub target_rps: f64,
    pub error_pct: f64,
}

pub type ProgressSink = std::sync::Arc<dyn Fn(BenchProgress) + Send + Sync>;

#[derive(Clone)]
pub struct BenchConfigResolved {
    pub profile: String,
    pub mode: String,
    pub protocol: crate::grpc::WireProtocol,
    pub concurrency: u32,
    pub requests: Option<u64>,
    pub duration: Option<Duration>,
    pub ramp_up: Option<Duration>,
    pub warmup: Option<Duration>,
    pub warmup_mode: String,
    pub max_duration: Option<Duration>,
    pub cool_down: Option<Duration>,
    pub max_rps: Option<f64>,
    pub load_schedule: String,
    pub load_start: Option<f64>,
    pub load_step: Option<f64>,
    pub load_end: Option<f64>,
    pub load_step_duration: Option<Duration>,
    pub load_max_duration: Option<Duration>,
    pub concurrency_schedule: String,
    pub concurrency_start: Option<u32>,
    pub concurrency_end: Option<u32>,
    pub concurrency_step: Option<u32>,
    pub concurrency_step_duration: Option<Duration>,
    pub load_midpoint: Option<f64>,
    pub load_amplitude: Option<f64>,
    pub load_frequency: Option<f64>,
    pub load_spike_target: Option<f64>,
    pub load_spike_after: Option<f64>,
    pub load_spike_duration: Option<f64>,
    pub load_profile: Option<Vec<(f64, f64)>>,
    pub connections: u32,
    pub connect_timeout: Duration,
    pub request_timeout: Option<Duration>,
    pub collect_details: bool,
    pub detail_budget: usize,
    pub keepalive: Option<Duration>,
    pub cpus: Option<usize>,
    pub name: Option<String>,
    pub assert_mode: String,
    pub no_assert: bool,
    pub sample_rate: f64,
    pub cache: bool,
    pub cache_ttl: Option<Duration>,
    pub skip_first: u32,
    pub count_errors_in_latency: bool,
    pub duration_stop: DurationStopMode,
    pub latency_percentiles: Vec<String>,
    pub progress_interval: Duration,
    pub thresholds: HashMap<String, String>,
    pub option_sources: HashMap<String, BenchOptionSource>,
    pub progress_sink: Option<ProgressSink>,
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub calibration_address: Option<String>,
    pub address_override: Option<String>,
    pub diagnose_request_path: bool,
    pub force_json_request_path: bool,
    pub capture_descriptor_sets: bool,
    pub sources: Vec<crate::bench::sources::SourceDefinition>,
}

pub(crate) fn resolved_options(
    doc: &GctfDocument,
) -> Option<Vec<crate::report::BenchResolvedOption>> {
    let bench_section = doc.bench_key_values()?;
    let config = BenchConfigResolved::from_bench_section(Some(bench_section)).ok()?;
    Some(
        [
            ("concurrency", config.concurrency.to_string()),
            ("load_schedule", config.load_schedule.clone()),
            (
                "load_start",
                config
                    .load_start
                    .map_or_else(|| "<none>".to_string(), |v| v.to_string()),
            ),
            (
                "load_step",
                config
                    .load_step
                    .map_or_else(|| "<none>".to_string(), |v| v.to_string()),
            ),
            (
                "load_end",
                config
                    .load_end
                    .map_or_else(|| "<none>".to_string(), |v| v.to_string()),
            ),
            (
                "load_step_duration",
                config
                    .load_step_duration
                    .map_or_else(|| "<none>".to_string(), |v| format!("{}ms", v.as_millis())),
            ),
            (
                "load_max_duration",
                config
                    .load_max_duration
                    .map_or_else(|| "<none>".to_string(), |v| format!("{}ms", v.as_millis())),
            ),
            (
                "progress_interval",
                format!("{}ms", config.progress_interval.as_millis()),
            ),
        ]
        .into_iter()
        .map(|(key, value)| crate::report::BenchResolvedOption {
            key: key.to_string(),
            value,
            source: config
                .option_sources
                .get(key)
                .copied()
                .unwrap_or(BenchOptionSource::Default)
                .as_str()
                .to_string(),
        })
        .collect(),
    )
}

impl Default for BenchConfigResolved {
    fn default() -> Self {
        Self {
            profile: "functional".to_string(),
            mode: "fixed".to_string(),
            protocol: crate::grpc::WireProtocol::Grpc,
            concurrency: 1,
            requests: Some(100),
            duration: None,
            ramp_up: None,
            warmup: None,
            warmup_mode: "warmup".to_string(),
            cool_down: None,
            max_duration: None,
            max_rps: None,
            load_schedule: "const".to_string(),
            load_start: None,
            load_step: None,
            load_end: None,
            load_step_duration: None,
            load_max_duration: None,
            concurrency_schedule: "const".to_string(),
            concurrency_start: None,
            concurrency_end: None,
            concurrency_step: None,
            concurrency_step_duration: None,
            load_midpoint: None,
            load_amplitude: None,
            load_frequency: None,
            load_spike_target: None,
            load_spike_after: None,
            load_spike_duration: None,
            load_profile: None,
            connections: 1,
            connect_timeout: Duration::from_secs(10),
            request_timeout: None,
            collect_details: false,
            detail_budget: MAX_LATENCY_SAMPLES,
            keepalive: None,
            cpus: None,
            name: None,
            assert_mode: "collect_all".to_string(),
            no_assert: false,
            sample_rate: 1.0,
            cache: true,
            cache_ttl: None,
            skip_first: 0,
            count_errors_in_latency: false,
            duration_stop: DurationStopMode::Wait,
            latency_percentiles: vec![
                "p50".to_string(),
                "p90".to_string(),
                "p95".to_string(),
                "p99".to_string(),
            ],
            progress_interval: Duration::from_secs(5),
            thresholds: HashMap::new(),
            progress_sink: None,
            cancel: None,
            calibration_address: None,
            address_override: None,
            diagnose_request_path: false,
            force_json_request_path: false,
            capture_descriptor_sets: false,
            option_sources: {
                let mut s = HashMap::new();
                for key in [
                    "concurrency",
                    "connections",
                    "load_schedule",
                    "load_start",
                    "load_step",
                    "load_end",
                    "load_step_duration",
                    "load_max_duration",
                    "progress_interval",
                ] {
                    s.insert(key.to_string(), BenchOptionSource::Default);
                }
                s
            },
            sources: Vec::new(),
        }
    }
}

macro_rules! cli_config_field {
    (string_clone, $config:expr, $cli:expr, $field:ident, $key:literal) => {
        if let Some(v) = &$cli.$field {
            $config.$field = v.clone();
        }
    };
    (direct, $config:expr, $cli:expr, $field:ident, $key:literal) => {
        if let Some(v) = $cli.$field {
            $config.$field = v;
            $config
                .option_sources
                .insert($key.to_string(), BenchOptionSource::Cli);
        }
    };
    (option_direct, $config:expr, $cli:expr, $field:ident, $key:literal) => {
        if let Some(v) = $cli.$field {
            $config.$field = Some(v);
            $config
                .option_sources
                .insert($key.to_string(), BenchOptionSource::Cli);
        }
    };
    (duration, $config:expr, $cli:expr, $field:ident) => {
        if let Some(v) = &$cli.$field {
            $config.$field = Some(parse_duration(v)?);
        }
    };
    (bool_flag, $config:expr, $cli:expr, $field:ident) => {
        if $cli.$field {
            $config.$field = true;
        }
    };
    (string_source, $config:expr, $cli:expr, $field:ident, $key:literal) => {
        if let Some(v) = &$cli.$field {
            $config.$field = v.clone();
            $config
                .option_sources
                .insert($key.to_string(), BenchOptionSource::Cli);
        }
    };
    (f64_source, $config:expr, $cli:expr, $field:ident, $key:literal) => {
        if let Some(v) = $cli.$field {
            $config.$field = Some(v);
            $config
                .option_sources
                .insert($key.to_string(), BenchOptionSource::Cli);
        }
    };
    (duration_source, $config:expr, $cli:expr, $field:ident, $key:literal) => {
        if let Some(v) = &$cli.$field {
            $config.$field = Some(parse_duration(v)?);
            $config
                .option_sources
                .insert($key.to_string(), BenchOptionSource::Cli);
        }
    };
}

impl BenchConfigResolved {
    fn apply_bench_section(&mut self, bench: &crate::parser::OrderedStringMap) -> Result<()> {
        for key in bench.keys() {
            self.option_sources
                .insert(key.clone(), BenchOptionSource::BenchSection);
        }

        if let Some(mode) = bench.get("mode") {
            self.mode = mode.clone();
        }
        if let Some(p) = bench.get("profile") {
            self.profile = p.clone();
        }
        if let Some(c) = bench.get("concurrency") {
            self.concurrency = parse_bench_num(c, 1);
            self.option_sources
                .insert("concurrency".to_string(), BenchOptionSource::BenchSection);
        }
        if let Some(n) = bench.get("requests") {
            self.requests = Some(parse_bench_num(n, 100));
        }
        if let Some(d) = bench.get("duration") {
            self.duration = Some(parse_duration(d)?);
        }
        if let Some(d) = bench_value(bench, "ramp_up") {
            self.ramp_up = Some(parse_duration(d)?);
        }
        if let Some(d) = bench.get("warmup") {
            self.warmup = Some(parse_duration(d)?);
        }
        if let Some(v) = bench.get("warmup_mode") {
            self.warmup_mode = v.clone();
        }
        if let Some(d) = bench.get("cool_down") {
            self.cool_down = Some(parse_duration(d)?);
        }
        if let Some(d) = bench_value(bench, "max_duration") {
            self.max_duration = Some(parse_duration(d)?);
        }
        if let Some(rps) = bench_value(bench, "max_rps") {
            self.max_rps = Some(parse_bench_num(rps, 0.0));
        }
        if let Some(v) = bench_value(bench, "load_schedule") {
            self.load_schedule = v.clone();
            self.option_sources
                .insert("load_schedule".to_string(), BenchOptionSource::BenchSection);
        }
        if let Some(v) = bench.get("load_profile") {
            self.load_profile = parse_custom_profile(v);
        }
        if let Some(v) = bench.get("load_midpoint") {
            self.load_midpoint = v.replace('_', "").parse::<f64>().ok();
        }
        if let Some(v) = bench.get("load_amplitude") {
            self.load_amplitude = v.replace('_', "").parse::<f64>().ok();
        }
        if let Some(v) = bench.get("load_frequency") {
            self.load_frequency = v.replace('_', "").parse::<f64>().ok();
        }
        if let Some(v) = bench.get("load_spike_target") {
            self.load_spike_target = v.replace('_', "").parse::<f64>().ok();
        }
        if let Some(v) = bench.get("load_spike_after") {
            self.load_spike_after = v.replace('_', "").parse::<f64>().ok();
        }
        if let Some(v) = bench.get("load_spike_duration") {
            self.load_spike_duration = v.replace('_', "").parse::<f64>().ok();
        }
        if let Some(v) = bench_value(bench, "load_start") {
            self.load_start = v.replace('_', "").parse::<f64>().ok();
            self.option_sources
                .insert("load_start".to_string(), BenchOptionSource::BenchSection);
        }
        if let Some(v) = bench_value(bench, "load_step") {
            self.load_step = v.replace('_', "").parse::<f64>().ok();
            self.option_sources
                .insert("load_step".to_string(), BenchOptionSource::BenchSection);
        }
        if let Some(v) = bench_value(bench, "load_end") {
            self.load_end = v.replace('_', "").parse::<f64>().ok();
            self.option_sources
                .insert("load_end".to_string(), BenchOptionSource::BenchSection);
        }
        if let Some(v) = bench_value(bench, "load_step_duration") {
            self.load_step_duration = Some(parse_duration(v)?);
            self.option_sources.insert(
                "load_step_duration".to_string(),
                BenchOptionSource::BenchSection,
            );
        }
        if let Some(v) = bench_value(bench, "concurrency_schedule") {
            self.concurrency_schedule = v.trim().to_ascii_lowercase();
        }
        if let Some(v) = bench_value(bench, "concurrency_start") {
            self.concurrency_start = Some(parse_bench_num(v, 1));
        }
        if let Some(v) = bench_value(bench, "concurrency_end") {
            self.concurrency_end = Some(parse_bench_num(v, 1));
        }
        if let Some(v) = bench_value(bench, "concurrency_step") {
            self.concurrency_step = Some(parse_bench_num(v, 1));
        }
        if let Some(v) = bench_value(bench, "concurrency_step_duration") {
            self.concurrency_step_duration = Some(parse_duration(v)?);
        }
        if let Some(v) = bench_value(bench, "load_max_duration") {
            self.load_max_duration = Some(parse_duration(v)?);
            self.option_sources.insert(
                "load_max_duration".to_string(),
                BenchOptionSource::BenchSection,
            );
        }
        if let Some(v) = bench.get("connections") {
            self.connections = parse_bench_num(v, 1);
            self.option_sources
                .insert("connections".to_string(), BenchOptionSource::BenchSection);
        }
        if let Some(v) = bench_value(bench, "request_timeout") {
            self.request_timeout = Some(parse_duration(v)?);
        }
        if let Some(v) = bench_value(bench, "connect_timeout") {
            self.connect_timeout = parse_duration(v)?;
        }
        if let Some(v) = bench.get("keepalive") {
            self.keepalive = Some(parse_duration(v)?);
        }
        if let Some(v) = bench.get("cpus") {
            self.cpus = Some(parse_bench_num(v, 1));
        }
        if let Some(v) = bench.get("name") {
            self.name = Some(v.clone());
        }
        if let Some(am) = bench_value(bench, "assert_mode") {
            self.assert_mode = am.clone();
        }
        if let Some(v) = bench_value(bench, "no_assert") {
            self.no_assert = v == "true" || v == "1";
        }
        if let Some(v) = bench_value(bench, "duration_stop") {
            self.duration_stop = DurationStopMode::parse(v)?;
        }
        if let Some(sr) = bench_value(bench, "sample_rate") {
            self.sample_rate = parse_sample_rate(sr)?;
        }
        if let Some(v) = bench_value(bench, "skip_first") {
            self.skip_first = parse_bench_num(v, 0);
        }
        if let Some(v) = bench_value(bench, "count_errors_in_latency") {
            self.count_errors_in_latency = v == "true" || v == "1";
        }
        if let Some(v) = bench_value(bench, "latency_percentiles") {
            self.latency_percentiles = parse_latency_percentiles(v);
        }
        if let Some(v) = bench_value(bench, "progress_interval") {
            self.progress_interval = parse_duration(v)?;
            self.option_sources.insert(
                "progress_interval".to_string(),
                BenchOptionSource::BenchSection,
            );
        }
        if let Some(cache) = bench.get("cache") {
            self.cache = cache == "true" || cache == "1";
        }
        if let Some(ttl) = bench.get("cache_ttl") {
            self.cache_ttl = Some(parse_duration(ttl)?);
        }

        for (key, value) in bench {
            if let Some(metric) = key.strip_prefix("thresholds.") {
                self.thresholds.insert(metric.to_string(), value.clone());
            }
        }

        if let Some(sources_yaml) = bench.get("sources") {
            self.sources =
                yaml_serde::from_str::<Vec<crate::bench::sources::SourceDefinition>>(sources_yaml)
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "BENCH.sources is not a valid list of source definitions: {e}. \
                     A malformed block used to be ignored, leaving every \
                     `{{{{source.column}}}}` placeholder unsubstituted."
                        )
                    })?;
        }
        Ok(())
    }

    pub fn from_bench_section(
        bench_section: Option<&crate::parser::OrderedStringMap>,
    ) -> Result<Self> {
        let mut config = Self::default();
        if let Some(bench) = bench_section {
            config.apply_bench_section(bench)?;
        }
        if config.option_sources.get("connections") == Some(&BenchOptionSource::Default) {
            config.connections = default_connections(config.concurrency);
        }
        if config.connections == 0 {
            anyhow::bail!("connections must be greater than 0");
        }
        if config.connections > config.concurrency {
            anyhow::bail!(
                "connections ({}) cannot exceed concurrency ({})",
                config.connections,
                config.concurrency
            );
        }
        if config.duration.is_some() {
            config.requests = None;
        }

        Ok(config)
    }

    pub fn from_cli_and_bench(
        cli: &BenchArgs,
        bench_section: Option<&crate::parser::OrderedStringMap>,
    ) -> Result<Self> {
        let defaults = Self::default();
        let mut config = defaults;

        if let Some(bench) = bench_section {
            config.apply_bench_section(bench)?;
        }
        config.protocol = cli.protocol.parse().unwrap_or_default();
        config.diagnose_request_path = cli.diagnose_request_path;
        config.force_json_request_path = cli.force_json_request_path;
        config.capture_descriptor_sets = cli.capture_descriptor_sets;
        cli_config_field!(string_clone, config, cli, profile, "profile");
        cli_config_field!(string_clone, config, cli, mode, "mode");
        cli_config_field!(direct, config, cli, concurrency, "concurrency");
        cli_config_field!(option_direct, config, cli, requests, "requests");
        cli_config_field!(duration_source, config, cli, duration, "duration");
        cli_config_field!(duration_source, config, cli, ramp_up, "ramp_up");
        cli_config_field!(duration_source, config, cli, warmup, "warmup");
        cli_config_field!(duration_source, config, cli, max_duration, "max_duration");
        cli_config_field!(option_direct, config, cli, max_rps, "max_rps");
        cli_config_field!(string_source, config, cli, load_schedule, "load_schedule");
        cli_config_field!(f64_source, config, cli, load_start, "load_start");
        cli_config_field!(f64_source, config, cli, load_step, "load_step");
        cli_config_field!(f64_source, config, cli, load_end, "load_end");
        cli_config_field!(
            duration_source,
            config,
            cli,
            load_step_duration,
            "load_step_duration"
        );
        cli_config_field!(
            duration_source,
            config,
            cli,
            load_max_duration,
            "load_max_duration"
        );
        if let Some(v) = &cli.concurrency_schedule {
            config.concurrency_schedule = v.trim().to_ascii_lowercase();
            config
                .option_sources
                .insert("concurrency_schedule".to_string(), BenchOptionSource::Cli);
        }
        cli_config_field!(
            option_direct,
            config,
            cli,
            concurrency_start,
            "concurrency_start"
        );
        cli_config_field!(
            option_direct,
            config,
            cli,
            concurrency_end,
            "concurrency_end"
        );
        cli_config_field!(
            option_direct,
            config,
            cli,
            concurrency_step,
            "concurrency_step"
        );
        cli_config_field!(
            duration_source,
            config,
            cli,
            concurrency_step_duration,
            "concurrency_step_duration"
        );
        cli_config_field!(direct, config, cli, connections, "connections");
        if let Some(v) = &cli.request_timeout {
            config.request_timeout = Some(parse_duration(v)?);
        }

        config.collect_details =
            cli.collect_details || canonical_bench_format(&cli.format) == "detail-json";
        if let Some(v) = &cli.connect_timeout {
            config.connect_timeout = parse_duration(v)?;
        }
        if let Some(v) = &cli.keepalive {
            config.keepalive = Some(parse_duration(v)?);
        }
        if let Some(v) = cli.cpus {
            config.cpus = Some(v);
        }
        if let Some(v) = &cli.name {
            config.name = Some(v.clone());
        }
        if let Some(am) = &cli.assert_mode {
            config.assert_mode = am.clone();
        }
        cli_config_field!(bool_flag, config, cli, no_assert);
        if let Some(sr) = cli.sample_rate {
            if !sr.is_finite() || !(0.0..=1.0).contains(&sr) {
                anyhow::bail!("--sample-rate must be between 0 and 1, got {sr}");
            }
            config.sample_rate = sr;
        }
        if let Some(cache) = cli.cache {
            config.cache = cache;
        }
        if let Some(skip) = cli.skip_first {
            config.skip_first = skip;
        }
        if let Some(count_err) = cli.count_errors_in_latency {
            config.count_errors_in_latency = count_err;
        }
        if let Some(dur_stop) = &cli.duration_stop {
            config.duration_stop = DurationStopMode::parse(dur_stop)?;
        }
        if let Some(v) = &cli.latency_percentiles {
            config.latency_percentiles = parse_latency_percentiles(v);
        }
        if let Some(v) = &cli.progress_interval {
            config.progress_interval = parse_duration(v)?;
            config
                .option_sources
                .insert("progress_interval".to_string(), BenchOptionSource::Cli);
        }

        let profile_name = config.profile.clone();
        apply_profile_defaults(&mut config, &profile_name);

        if config.option_sources.get("connections") == Some(&BenchOptionSource::Default) {
            config.connections = default_connections(config.concurrency);
        }

        if config.connections == 0 {
            anyhow::bail!("connections must be greater than 0");
        }
        if config.connections > config.concurrency {
            anyhow::bail!(
                "connections ({}) cannot exceed concurrency ({})",
                config.connections,
                config.concurrency
            );
        }

        if config.duration.is_some() {
            config.requests = None;
        }

        Ok(config)
    }
}
