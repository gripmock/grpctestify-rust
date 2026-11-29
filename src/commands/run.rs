use anyhow::{Context as _, Result};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub(crate) use crate::application::test_workflow::batch::should_retry_result;
pub(crate) use crate::application::test_workflow::batch::{
    DirFixtures, FixtureRole, collect_data_rows, dataset_row_vars, extract_test_meta, fixture_role,
    format_row_name, partition_fixtures, tags_match,
};
use crate::application::test_workflow::batch::{
    LifecycleGuard, execute_fixture, request_lifecycle_identity,
};
#[cfg(test)]
use crate::application::test_workflow::batch::{
    WorkItem, empty_template_source, expand_dataset_document, expand_template_document,
    expand_templates_over_data, index_lifecycle_items, item_skipped_by_setup, should_retry_message,
    work_item_dir,
};
use crate::application::test_workflow::{
    BatchTestRunEvent, TestRunEvent, TestRunEventSender, TestRunStatus,
};
use crate::cli::Cli;
use crate::cli::args::RunArgs;
use crate::execution;
use crate::parser;
use crate::parser::ast::SectionType;
use crate::report;
use crate::state::{TestResult, TestResults};
use crate::utils::FileUtils;

pub(crate) fn environment_address(dir: &std::path::Path) -> Option<String> {
    crate::serve::project::address_of(&crate::serve::project::project_variables(dir))
}

pub(crate) async fn run_fixture(
    runner: &execution::TestRunner,
    file: &Path,
    reporters: &[Box<dyn report::Reporter>],
) -> (
    bool,
    HashMap<String, serde_json::Value>,
    TestResult,
    Vec<(String, Vec<u8>)>,
) {
    let name = file.to_string_lossy().to_string();
    report_batch_event(
        reporters,
        &BatchTestRunEvent::Started {
            test_name: name.clone(),
            lifecycle: None,
        },
    );
    let (passed, vars, result, descriptors) = execute_fixture(runner, file).await;
    report_batch_event(
        reporters,
        &BatchTestRunEvent::Finished {
            test_name: name,
            result: Box::new(result.clone()),
        },
    );
    (passed, vars, result, descriptors)
}

pub(crate) fn should_capture_exchange(
    explicit: bool,
    verbose_console: bool,
    format_uses_exchange: bool,
    has_log_output: bool,
) -> bool {
    explicit || verbose_console || (format_uses_exchange && has_log_output)
}

pub(crate) fn report_output_path(
    base: &Path,
    format: crate::cli::LogFormat,
    multiple: bool,
) -> PathBuf {
    if !multiple {
        return base.to_path_buf();
    }
    let file_name = match format {
        crate::cli::LogFormat::Json => "json.json",
        crate::cli::LogFormat::Yaml => "yaml.yaml",
        crate::cli::LogFormat::JUnit => "junit.xml",
        crate::cli::LogFormat::Html => "html.html",
        crate::cli::LogFormat::Allure => "allure",
        crate::cli::LogFormat::Console => "console",
    };
    base.join(file_name)
}

pub(crate) fn report_batch_event(
    reporters: &[Box<dyn report::Reporter>],
    event: &BatchTestRunEvent,
) {
    match event {
        BatchTestRunEvent::Started { test_name, .. } => {
            for reporter in reporters {
                reporter.on_test_start(test_name);
            }
        }
        BatchTestRunEvent::Finished { test_name, result } => {
            for reporter in reporters {
                reporter.on_test_end(test_name, result);
            }
        }
        BatchTestRunEvent::Planned { .. } | BatchTestRunEvent::Lifecycle(_) => {}
    }
}

pub(crate) fn create_batch_reporters(
    cli: &Cli,
    args: &RunArgs,
    total: usize,
    environment: report::console::EnvironmentInfo,
    target_address: String,
    enabled: bool,
) -> Vec<Box<dyn report::Reporter>> {
    let mut reporters: Vec<Box<dyn report::Reporter>> = Vec::new();
    if enabled && args.stream {
        reporters.push(Box::new(report::StreamingJsonReporter::new(total)));
    } else if enabled {
        let mode = match cli.progress_mode() {
            crate::cli::args::ProgressMode::Dots => report::ConsoleMode::Dots,
            crate::cli::args::ProgressMode::Verbose => report::ConsoleMode::Verbose,
            crate::cli::args::ProgressMode::None => report::ConsoleMode::Silent,
        };
        reporters.push(Box::new(report::ConsoleReporter::new(
            mode,
            total as u64,
            environment,
        )));
    }

    let requested_formats = cli.log_format_modes();
    if !requested_formats.is_empty() {
        if let Some(output_path) = &args.log_output {
            let multiple = requested_formats.len() > 1;
            if multiple && let Err(error) = std::fs::create_dir_all(output_path) {
                tracing::warn!(
                    "Failed to create --log-output directory {}: {error}",
                    output_path.display()
                );
            }

            for format in requested_formats {
                let path = report_output_path(output_path, format, multiple);
                match format {
                    crate::cli::LogFormat::Json => {
                        reporters.push(Box::new(report::JsonReporter::new(path)));
                    }
                    crate::cli::LogFormat::JUnit => {
                        reporters.push(Box::new(report::JunitReporter::new(path)));
                    }
                    crate::cli::LogFormat::Allure => reporters.push(Box::new(
                        report::AllureReporter::new(path).with_address(target_address.clone()),
                    )),
                    crate::cli::LogFormat::Yaml => {
                        reporters.push(Box::new(report::YamlReporter::new(path)));
                    }
                    crate::cli::LogFormat::Html => {
                        reporters.push(Box::new(report::HtmlReporter::new(path)));
                    }
                    crate::cli::LogFormat::Console => {}
                }
            }
        } else {
            tracing::warn!(
                "--log-format specified but --log-output is missing. File report will be skipped."
            );
        }
    }

    if enabled {
        reporters.extend(report::load_all_configured_reporters());
    }
    reporters
}

pub async fn run_tests(cli: &Cli, args: &RunArgs) -> Result<()> {
    if args.mutation {
        return run_mutation_tests(cli, args).await;
    }

    let (results, _) = run_tests_with_events(cli, args, None).await?;
    if !results.all_passed() {
        std::process::exit(1);
    }
    Ok(())
}

async fn run_mutation_tests(cli: &Cli, args: &RunArgs) -> Result<()> {
    if args.data.is_some()
        || args.write
        || args.dry_run
        || args.no_assert
        || args.stream
        || args.log_format.is_some()
    {
        anyhow::bail!(
            "--mutation cannot be combined with --data, --write, --dry-run, --no-assert, --stream, or --log-format"
        );
    }

    let mut baseline_args = args.clone();
    baseline_args.mutation = false;
    let (baseline, _) = run_tests_with_events(cli, &baseline_args, None).await?;
    if !baseline.all_passed() {
        anyhow::bail!("mutation baseline failed; no mutation score is available");
    }

    let mut paths = BTreeSet::new();
    for result in baseline.all() {
        if matches!(result.status, crate::state::TestStatus::Pass) {
            let path = PathBuf::from(
                result
                    .name
                    .split_once("#[")
                    .map_or(result.name.as_str(), |(path, _)| path),
            );
            if path.is_file()
                && fixture_role(&path).is_none()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ["gctf", "httf", "apif"].contains(&ext.to_ascii_lowercase().as_str())
                    })
            {
                paths.insert(path);
            }
        }
    }

    let current_dir = std::env::current_dir().unwrap_or_default();
    let project_vars: HashMap<String, serde_json::Value> =
        crate::serve::project::project_variables(&current_dir)
            .into_iter()
            .map(|(name, value)| (name, serde_json::Value::String(value)))
            .collect();
    let runner = execution::TestRunner::new(false, args.timeout, false, false, cli.verbose, None)
        .with_protocol(args.protocol.parse().unwrap_or_default())
        .with_quiet_output();
    let runner = match environment_address(&current_dir) {
        Some(address) => runner.with_env_address(address),
        None => runner,
    };

    let mut results = Vec::new();
    let mut setup_vars_by_dir = HashMap::new();
    let mut attempted_setup_dirs = BTreeSet::new();
    let mut failed_setup_dirs = BTreeSet::new();
    let mut active_fixture_dirs = BTreeSet::new();
    for path in paths {
        let source = std::fs::read_to_string(&path)
            .map_err(|error| anyhow::anyhow!("failed to read {}: {error}", path.display()))?;
        let mutants = crate::mutation::generate_mutants(&source, &path.to_string_lossy())?;
        if mutants.is_empty() {
            println!("No supported mutants: {}", path.display());
            continue;
        }
        let document = parser::parse_gctf_from_str(&source, &path.to_string_lossy())?;
        let is_dataset = document.iter_chain().any(|step| {
            step.sections
                .iter()
                .any(|section| section.section_type == SectionType::Dataset)
        });
        let dir = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let variables = setup_vars_by_dir
            .entry(dir.clone())
            .or_insert_with(|| project_vars.clone());
        let setup = dir.join(format!(
            "_setup.{}",
            path.extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
        ));
        let setup_failed = if setup.is_file() {
            active_fixture_dirs.insert(dir.clone());
            if attempted_setup_dirs.insert(dir.clone()) {
                let (passed, vars, _, _) = run_fixture(&runner, &setup, &[]).await;
                if passed {
                    variables.extend(vars);
                } else {
                    failed_setup_dirs.insert(dir.clone());
                }
            }
            failed_setup_dirs.contains(&dir)
        } else {
            false
        };

        for mutant in mutants {
            if is_dataset || setup_failed {
                results.push(crate::mutation::MutationResult {
                    mutant,
                    outcome: crate::mutation::MutationOutcome::NotRun,
                });
                continue;
            }

            let outcome = run_mutant(
                &runner,
                &mutant.source,
                &mutant.source_path,
                args,
                variables.clone(),
            )
            .await;
            results.push(crate::mutation::MutationResult { mutant, outcome });
        }
    }

    for dir in active_fixture_dirs {
        for extension in ["gctf", "httf", "apif"] {
            let teardown = dir.join(format!("_teardown.{extension}"));
            if teardown.is_file() {
                let _ = run_fixture(&runner, &teardown, &[]).await;
                break;
            }
        }
    }

    let report = crate::mutation::MutationReport::new(results);
    print_mutation_report(&report);
    Ok(())
}

async fn run_mutant(
    runner: &execution::TestRunner,
    source: &str,
    path: &str,
    args: &RunArgs,
    variables: HashMap<String, serde_json::Value>,
) -> crate::mutation::MutationOutcome {
    let document = match parser::parse_gctf_from_str(source, path) {
        Ok(document) => document,
        Err(error) => {
            return crate::mutation::MutationOutcome::Invalid(format!("parse error: {error}"));
        }
    };
    if let Err(error) = parser::validate_document_chain(&document) {
        return crate::mutation::MutationOutcome::Invalid(format!("validation error: {error}"));
    }
    let runtime = match execution::runner_helpers::resolve_effective_runtime_options(
        &document,
        execution::runner_helpers::CliRuntimeDefaults {
            timeout_seconds: 30,
            retry: args.retry,
            retry_delay_seconds: args.retry_delay,
            no_retry: args.no_retry,
        },
    ) {
        Ok(runtime) => runtime,
        Err(error) => {
            return crate::mutation::MutationOutcome::Invalid(format!("validation error: {error}"));
        }
    };

    let retries = if runtime.no_retry.value {
        0
    } else {
        runtime.retry.value
    };
    let execution = execution::retry::with_retries(
        retries,
        runtime.retry_delay_seconds.value,
        || runner.run_test_with_variables(&document, variables.clone()),
        should_retry_result,
    );

    match tokio::time::timeout(
        std::time::Duration::from_secs(runtime.timeout_seconds.value),
        execution,
    )
    .await
    {
        Err(_) => crate::mutation::MutationOutcome::TimedOut,
        Ok(Err(error)) => crate::mutation::MutationOutcome::Invalid(error.to_string()),
        Ok(Ok(result)) => match result.status {
            execution::TestExecutionStatus::Pass => crate::mutation::MutationOutcome::Survived,
            execution::TestExecutionStatus::Fail(message)
                if result.failure_kind == Some(execution::FailureKind::Assertion) =>
            {
                crate::mutation::MutationOutcome::Killed(message)
            }
            execution::TestExecutionStatus::Fail(message) => {
                crate::mutation::MutationOutcome::Invalid(message)
            }
        },
    }
}

fn print_mutation_report(report: &crate::mutation::MutationReport) {
    let (killed, survived, timed_out, invalid, not_run) = report.counts();
    let (numerator, denominator) = report.score_inputs();
    println!("\nMutation analysis");
    if let Some(score) = report.score() {
        println!("Score: {numerator}/{denominator} ({:.1}%)", score * 100.0);
    } else {
        println!("Score: unavailable (no killed or survived mutants)");
    }
    println!(
        "Killed: {killed}; survived: {survived}; timed out: {timed_out}; invalid: {invalid}; not run: {not_run}"
    );
    for result in &report.results {
        let (status, detail) = match &result.outcome {
            crate::mutation::MutationOutcome::Killed(detail) => ("killed", Some(detail.as_str())),
            crate::mutation::MutationOutcome::Survived => ("survived", None),
            crate::mutation::MutationOutcome::TimedOut => ("timed out", None),
            crate::mutation::MutationOutcome::Invalid(detail) => ("invalid", Some(detail.as_str())),
            crate::mutation::MutationOutcome::NotRun => ("not run", None),
        };
        println!(
            "{status}: {} [{} -> {}] {}:{}:{}{}",
            result.mutant.id,
            result.mutant.operator,
            result.mutant.replacement,
            result.mutant.source_path,
            result.mutant.line,
            result.mutant.column,
            detail.map_or_else(String::new, |text| format!(" — {text}"))
        );
    }
}

pub(crate) async fn run_tests_with_events(
    cli: &Cli,
    args: &RunArgs,
    event_tx: Option<TestRunEventSender>,
) -> Result<(TestResults, Option<crate::report::coverage::CoverageReport>)> {
    run_tests_with_batch_events(cli, args, event_tx, None).await
}

pub(crate) async fn run_tests_with_batch_events(
    cli: &Cli,
    args: &RunArgs,
    event_tx: Option<TestRunEventSender>,
    batch_event_tx: Option<crate::application::test_workflow::BatchTestRunEventSender>,
) -> Result<(TestResults, Option<crate::report::coverage::CoverageReport>)> {
    let (batch_tx, mut batch_rx) = tokio::sync::mpsc::channel(32);
    let run = crate::application::test_workflow::batch::run_batch_with_events(
        cli,
        args,
        event_tx.clone(),
        Some(batch_tx),
    );
    let consume = async {
        let mut reporters = Vec::new();
        while let Some(event) = batch_rx.recv().await {
            if let BatchTestRunEvent::Planned {
                total,
                test_total,
                environment,
                target_address,
            } = &event
            {
                if event_tx.is_none() && !args.stream {
                    let noun = if *test_total == 1 { "test" } else { "tests" };
                    let workers = if *test_total > 1 && cli.parallel_jobs() > 1 {
                        report::style::dim_style()
                            .apply_to(format!(" · {} workers", cli.parallel_jobs()))
                            .to_string()
                    } else {
                        String::new()
                    };
                    println!(
                        "{} {test_total} {noun}{workers}",
                        report::style::bold_style().apply_to("Running")
                    );
                }
                reporters = create_batch_reporters(
                    cli,
                    args,
                    *total,
                    environment.clone(),
                    target_address.clone(),
                    event_tx.is_none(),
                );
            }
            report_batch_event(&reporters, &event);
            if let Some(sender) = &batch_event_tx {
                let _ = sender.send(event).await;
            }
        }
        reporters
    };
    let (result, reporters) = tokio::join!(run, consume);
    let (results, coverage, collector) = result?;
    for reporter in &reporters {
        reporter.on_suite_end(&results)?;
    }
    if event_tx.is_none()
        && let (Some(collector), Some(coverage)) = (collector, coverage.as_ref())
    {
        if args.is_json_coverage() {
            println!("{}", serde_json::to_string_pretty(coverage)?);
        } else if args.is_html_coverage() {
            println!("{}", collector.generate_html_report());
        } else if !args.stream {
            println!("\n{}", collector.generate_text_report());
        }
    }
    Ok((results, coverage))
}

#[expect(
    clippy::too_many_arguments,
    reason = "request-file state is format-specific"
)]
pub(crate) async fn run_request_file(
    file: &Path,
    source: &str,
    requests: &[apif_request_file::Request],
    file_variables: &[apif_request_file::FileVariable],
    variables: &HashMap<String, serde_json::Value>,
    args: &RunArgs,
    reporters: &[Box<dyn report::Reporter>],
    event_tx: Option<TestRunEventSender>,
    batch_event_tx: Option<crate::application::test_workflow::BatchTestRunEventSender>,
    first_index: Option<usize>,
    lifecycle_total: usize,
) -> Vec<TestResult> {
    let mut results = Vec::with_capacity(requests.len());
    let variables_result = request_file_variables(file_variables, variables, args);
    let environment_variables = variables_result
        .as_ref()
        .map(|(_, environment)| environment.clone())
        .unwrap_or_default();
    let variables_error = variables_result.as_ref().err().map(ToString::to_string);
    let mut global_variables = variables.clone();
    let file_scope: HashMap<String, serde_json::Value> = file_variables
        .iter()
        .map(|variable| {
            (
                variable.name.clone(),
                serde_json::Value::String(variable.value.clone()),
            )
        })
        .collect();
    let mut global_headers = HashMap::new();
    let cookie_jar = std::sync::Arc::new(apif_http_transport::CookieJar::default());
    for (index, request) in requests.iter().enumerate() {
        let mut request_variables = HashMap::new();
        let started = std::time::Instant::now();
        let line = source
            .get(..request.span.start)
            .unwrap_or(source)
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        let label = request
            .name
            .as_deref()
            .map(str::to_string)
            .unwrap_or_else(|| format!("request {}", index + 1));
        let name = format!(
            "{}#[request={} name={} line={line}]",
            file.display(),
            index + 1,
            label
        );
        let lifecycle = first_index.map(|first_index| {
            (
                request_lifecycle_identity(file, request, index + 1),
                first_index + index,
            )
        });
        let lifecycle_started =
            lifecycle
                .as_ref()
                .map(
                    |((test_id, source_uri, label), event_index)| TestRunEvent::Started {
                        test_id: test_id.clone(),
                        source_uri: source_uri.clone(),
                        label: label.clone(),
                        index: *event_index,
                        total: lifecycle_total,
                    },
                );
        if let (Some(sender), Some(event)) = (&event_tx, lifecycle_started.as_ref()) {
            let _ = sender.send(event.clone()).await;
        }
        if let Some(sender) = &batch_event_tx {
            let _ = sender
                .send(
                    crate::application::test_workflow::BatchTestRunEvent::Started {
                        test_name: name.clone(),
                        lifecycle: lifecycle_started.clone(),
                    },
                )
                .await;
        }
        let mut lifecycle_guard =
            lifecycle
                .as_ref()
                .and_then(|((test_id, source_uri, label), _)| {
                    event_tx.as_ref().map(|sender| {
                        LifecycleGuard::new(
                            sender.clone(),
                            (test_id.clone(), source_uri.clone(), label.clone()),
                        )
                    })
                });
        report_batch_event(
            reporters,
            &BatchTestRunEvent::Started {
                test_name: name.clone(),
                lifecycle: lifecycle_started.clone(),
            },
        );
        let result = match variables_error.as_deref() {
            Some(error) => TestResult::fail(name, error.to_string(), 0, None),
            None => {
                let pre_request = evaluate_request_scripts(
                    file,
                    request,
                    apif_request_file::ScriptKind::PreRequest,
                    &mut global_variables,
                    &mut request_variables,
                    &file_scope,
                    &environment_variables,
                    &mut global_headers,
                    None,
                )
                .map(|_| ());
                match pre_request {
                    Err(error) => {
                        TestResult::fail(name, format!("Pre-request hook failed: {error}"), 0, None)
                    }
                    Ok(()) => {
                        let mut resolved_variables = request_variables.clone();
                        resolved_variables.extend(file_scope.clone());
                        resolved_variables.extend(global_variables.clone());
                        resolved_variables.extend(environment_variables.clone());
                        if request.kind == apif_request_file::RequestKind::WebSocket {
                            if args.dry_run {
                                TestResult::pass(name, 0, None)
                            } else {
                                run_websocket_request(
                                    name,
                                    file,
                                    request,
                                    &resolved_variables,
                                    args.timeout,
                                    &mut global_variables,
                                    &mut request_variables,
                                    &file_scope,
                                    &environment_variables,
                                    &mut global_headers,
                                )
                                .await
                            }
                        } else {
                            match request_call_input(
                                file,
                                request,
                                &resolved_variables,
                                args.timeout,
                                &args.protocol,
                            ) {
                                Ok(_) if args.dry_run => TestResult::pass(name, 0, None),
                                Ok(mut input) => {
                                    apply_global_headers(&mut input, &global_headers);
                                    let http_options = request_http_options(
                                        request,
                                        Some(cookie_jar.clone()),
                                        std::time::Duration::from_secs(args.timeout.max(1)),
                                    );
                                    let response_file =
                                        response_file_target(file, request, &resolved_variables);
                                    match (http_options, response_file) {
                                        (Ok(http_options), Ok(response_file)) => {
                                            let outcome = crate::application::call::execute_call_with_http_options(
                                            input,
                                            http_options.transport_options(),
                                        )
                                        .await;
                                            let response_hook = evaluate_response_scripts(
                                                file,
                                                request,
                                                &mut global_variables,
                                                &mut request_variables,
                                                &file_scope,
                                                &environment_variables,
                                                &mut global_headers,
                                                &outcome,
                                            );
                                            match outcome {
                                                crate::application::call::CallOutcome::Http(
                                                    answer,
                                                ) => {
                                                    let write_result = response_file
                                                        .map(|(path, overwrite)| {
                                                            write_response_file(
                                                                &path,
                                                                &answer.raw_body_bytes,
                                                                overwrite,
                                                            )
                                                        })
                                                        .transpose();
                                                    match (response_hook, write_result) {
                                                        (Ok(assertions), Ok(_)) => {
                                                            with_response_assertions(
                                                                TestResult::pass(
                                                                    name,
                                                                    answer.duration_ms,
                                                                    Some(answer.duration_ms),
                                                                ),
                                                                assertions,
                                                            )
                                                        }
                                                        (Err(error), _) => TestResult::fail(
                                                            name,
                                                            format!(
                                                                "Response hook failed: {error}"
                                                            ),
                                                            answer.duration_ms,
                                                            Some(answer.duration_ms),
                                                        ),
                                                        (_, Err(error)) => TestResult::fail(
                                                            name,
                                                            format!(
                                                                "Response file write failed: {error}"
                                                            ),
                                                            answer.duration_ms,
                                                            Some(answer.duration_ms),
                                                        ),
                                                    }
                                                }
                                                crate::application::call::CallOutcome::Grpc(
                                                    answer,
                                                ) => match response_hook {
                                                    Err(error) => TestResult::fail(
                                                        name,
                                                        format!("Response hook failed: {error}"),
                                                        answer.duration_ms,
                                                        Some(answer.duration_ms),
                                                    ),
                                                    Ok(assertions) => {
                                                        let result = match answer.status {
                                                            Some(status) => TestResult::fail(
                                                                name,
                                                                status.message,
                                                                answer.duration_ms,
                                                                Some(answer.duration_ms),
                                                            ),
                                                            None => TestResult::pass(
                                                                name,
                                                                answer.duration_ms,
                                                                Some(answer.duration_ms),
                                                            ),
                                                        };
                                                        with_response_assertions(result, assertions)
                                                    }
                                                },
                                                crate::application::call::CallOutcome::Failure(
                                                    failure,
                                                ) => {
                                                    TestResult::fail(name, failure.message, 0, None)
                                                }
                                            }
                                        }
                                        (Err(error), _) | (_, Err(error)) => {
                                            TestResult::fail(name, error.to_string(), 0, None)
                                        }
                                    }
                                }
                                Err(error) => TestResult::fail(name, error.to_string(), 0, None),
                            }
                        }
                    }
                }
            }
        };
        let mut result = result;
        result.duration_ms = started.elapsed().as_millis() as u64;
        report_batch_event(
            reporters,
            &BatchTestRunEvent::Finished {
                test_name: result.name.clone(),
                result: Box::new(result.clone()),
            },
        );
        if let Some(sender) = &batch_event_tx {
            let _ = sender
                .send(
                    crate::application::test_workflow::BatchTestRunEvent::Finished {
                        test_name: result.name.clone(),
                        result: Box::new(result.clone()),
                    },
                )
                .await;
        }
        if let Some(guard) = lifecycle_guard.take() {
            let status = match result.status {
                crate::state::TestStatus::Pass => TestRunStatus::Passed,
                crate::state::TestStatus::Fail => TestRunStatus::Failed,
                crate::state::TestStatus::Skip => TestRunStatus::Skipped,
            };
            guard.finish(status).await;
        }
        results.push(result);
    }
    results
}

fn request_file_variables(
    file_variables: &[apif_request_file::FileVariable],
    inherited: &HashMap<String, serde_json::Value>,
    args: &RunArgs,
) -> anyhow::Result<(
    HashMap<String, serde_json::Value>,
    HashMap<String, serde_json::Value>,
)> {
    let environment = args.env.as_deref();
    let mut environment_variables =
        load_request_environment(args.env_file.as_deref(), environment)?;
    environment_variables.extend(load_request_environment(
        args.private_env_file.as_deref(),
        environment,
    )?);
    environment_variables.extend(parse_request_variables(&args.variables)?);
    environment_variables.extend(parse_request_variables(&args.private_variables)?);
    let mut variables = inherited.clone();
    for variable in file_variables {
        variables.insert(
            variable.name.clone(),
            serde_json::Value::String(variable.value.clone()),
        );
    }
    variables.extend(environment_variables.clone());
    Ok((variables, environment_variables))
}

fn load_request_environment(
    path: Option<&Path>,
    environment: Option<&str>,
) -> anyhow::Result<HashMap<String, serde_json::Value>> {
    let Some(path) = path else {
        return Ok(HashMap::new());
    };
    let environment = environment.ok_or_else(|| {
        anyhow::anyhow!("--env is required when an HTTP Client environment file is selected")
    })?;
    let source = std::fs::read_to_string(path).map_err(|error| {
        anyhow::anyhow!(
            "failed to read environment file {}: {error}",
            path.display()
        )
    })?;
    let document: serde_json::Value = serde_json::from_str(&source)
        .map_err(|error| anyhow::anyhow!("invalid environment file {}: {error}", path.display()))?;
    let values = document
        .get(environment)
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "environment {environment:?} is missing or not an object in {}",
                path.display()
            )
        })?;
    Ok(values
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect())
}

fn parse_request_variables(
    assignments: &[String],
) -> anyhow::Result<HashMap<String, serde_json::Value>> {
    assignments
        .iter()
        .map(|assignment| {
            let (name, value) = assignment
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("variable must use NAME=VALUE: {assignment:?}"))?;
            if name.is_empty() {
                anyhow::bail!("variable name cannot be empty: {assignment:?}");
            }
            Ok((
                name.to_string(),
                serde_json::Value::String(value.to_string()),
            ))
        })
        .collect()
}

fn interpolate_request_variables(
    text: &str,
    variables: &HashMap<String, serde_json::Value>,
    process_environment: &HashMap<String, String>,
) -> String {
    let mut resolved = variables.clone();
    resolved.extend(process_environment.iter().map(|(name, value)| {
        (
            format!("$env.{name}"),
            serde_json::Value::String(value.clone()),
        )
    }));
    #[cfg(windows)]
    {
        let mut cursor = 0;
        while let Some(open_relative) = text[cursor..].find("{{") {
            let open = cursor + open_relative + 2;
            let Some(close_relative) = text[open..].find("}}") else {
                break;
            };
            let close = open + close_relative;
            if let Some(name) = text[open..close].trim().strip_prefix("$env.")
                && let Some(value) = process_environment_value(process_environment, name)
            {
                resolved.insert(
                    format!("$env.{name}"),
                    serde_json::Value::String(value.clone()),
                );
            }
            cursor = close + 2;
        }
    }
    crate::execution::runner_helpers::interpolate_variables(text, &resolved)
        .unwrap_or_else(|| text.to_string())
}

fn process_environment_value<'a>(
    process_environment: &'a HashMap<String, String>,
    name: &str,
) -> Option<&'a String> {
    #[cfg(windows)]
    {
        process_environment.get(name).or_else(|| {
            process_environment
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    }
    #[cfg(not(windows))]
    {
        process_environment.get(name)
    }
}

fn dynamic_integer(name: &str, arguments: Option<&str>) -> anyhow::Result<serde_json::Value> {
    let (from, to) = match arguments {
        None | Some("") => (0, 1000),
        Some(arguments) => {
            let (from, to) = arguments
                .split_once(',')
                .ok_or_else(|| anyhow::anyhow!("{name} expects two integer bounds"))?;
            let from = from
                .trim()
                .parse::<i64>()
                .map_err(|_| anyhow::anyhow!("{name} has an invalid lower bound"))?;
            let to = to
                .trim()
                .parse::<i64>()
                .map_err(|_| anyhow::anyhow!("{name} has an invalid upper bound"))?;
            (from, to)
        }
    };
    if from >= to {
        anyhow::bail!("{name} requires the lower bound to be less than the upper bound");
    }
    Ok(serde_json::json!(rand::random_range(from..to)))
}

fn dynamic_float(name: &str, arguments: Option<&str>) -> anyhow::Result<serde_json::Value> {
    let (from, to) = match arguments {
        None | Some("") => (0.0, 1000.0),
        Some(arguments) => {
            let (from, to) = arguments
                .split_once(',')
                .ok_or_else(|| anyhow::anyhow!("{name} expects two numeric bounds"))?;
            let from = from
                .trim()
                .parse::<f64>()
                .map_err(|_| anyhow::anyhow!("{name} has an invalid lower bound"))?;
            let to = to
                .trim()
                .parse::<f64>()
                .map_err(|_| anyhow::anyhow!("{name} has an invalid upper bound"))?;
            (from, to)
        }
    };
    if !from.is_finite() || !to.is_finite() || from >= to {
        anyhow::bail!("{name} requires finite bounds with lower less than upper");
    }
    Ok(serde_json::json!(rand::random_range(from..to)))
}

fn random_dynamic_string(name: &str, alphabet: &[u8]) -> anyhow::Result<String> {
    let length = name
        .split_once('(')
        .and_then(|(_, args)| args.strip_suffix(')'))
        .ok_or_else(|| anyhow::anyhow!("{name} expects a length"))?
        .trim()
        .parse::<usize>()
        .map_err(|_| anyhow::anyhow!("{name} has an invalid length"))?;
    if length == 0 {
        anyhow::bail!("{name} requires a positive length");
    }
    let mut value = String::new();
    value
        .try_reserve_exact(length)
        .map_err(|error| anyhow::anyhow!("{name} length cannot be allocated: {error}"))?;
    for _ in 0..length {
        value.push(alphabet[rand::random_range(0..alphabet.len())] as char);
    }
    Ok(value)
}

fn localized_faker_value(
    category: &str,
    locale: &str,
    seed: Option<u64>,
) -> anyhow::Result<String> {
    use fake::Fake;
    use fake::rand::SeedableRng;

    macro_rules! localized {
        ($locale:ident) => {{
            match (category, seed) {
                ("name.fullName", Some(seed)) => {
                    let mut rng = fake::rand::rngs::StdRng::seed_from_u64(seed);
                    fake::faker::name::raw::Name(fake::locales::$locale)
                        .fake_with_rng::<String, _>(&mut rng)
                }
                ("name.fullName", None) => {
                    fake::faker::name::raw::Name(fake::locales::$locale).fake()
                }
                ("address.fullAddress", Some(seed)) => {
                    let mut rng = fake::rand::rngs::StdRng::seed_from_u64(seed);
                    let number: String =
                        fake::faker::address::raw::BuildingNumber(fake::locales::$locale)
                            .fake_with_rng(&mut rng);
                    let street: String =
                        fake::faker::address::raw::StreetName(fake::locales::$locale)
                            .fake_with_rng(&mut rng);
                    let city: String = fake::faker::address::raw::CityName(fake::locales::$locale)
                        .fake_with_rng(&mut rng);
                    format!("{number} {street}, {city}")
                }
                ("address.fullAddress", None) => {
                    let number: String =
                        fake::faker::address::raw::BuildingNumber(fake::locales::$locale).fake();
                    let street: String =
                        fake::faker::address::raw::StreetName(fake::locales::$locale).fake();
                    let city: String =
                        fake::faker::address::raw::CityName(fake::locales::$locale).fake();
                    format!("{number} {street}, {city}")
                }
                ("phoneNumber.cellPhone", Some(seed)) => {
                    let mut rng = fake::rand::rngs::StdRng::seed_from_u64(seed);
                    fake::faker::phone_number::raw::CellNumber(fake::locales::$locale)
                        .fake_with_rng::<String, _>(&mut rng)
                }
                ("phoneNumber.cellPhone", None) => {
                    fake::faker::phone_number::raw::CellNumber(fake::locales::$locale).fake()
                }
                _ => anyhow::bail!(
                    "unsupported localized dynamic variable: $random.locale.{category}"
                ),
            }
        }};
    }

    Ok(match locale {
        "en" | "en_US" => localized!(EN),
        "fr" | "fr_FR" => localized!(FR_FR),
        "zh_TW" => localized!(ZH_TW),
        "zh_CN" => localized!(ZH_CN),
        "ar_SA" => localized!(AR_SA),
        "ja_JP" => localized!(JA_JP),
        "pt_BR" => localized!(PT_BR),
        "pt_PT" => localized!(PT_PT),
        "de_DE" => localized!(DE_DE),
        "it_IT" => localized!(IT_IT),
        "cy_GB" => localized!(CY_GB),
        "nl_NL" => localized!(NL_NL),
        "tr_TR" => localized!(TR_TR),
        "fa_IR" => localized!(FA_IR),
        _ => anyhow::bail!("unsupported dynamic-variable locale: {locale}"),
    })
}

fn localized_dynamic_variable(name: &str) -> anyhow::Result<Option<serde_json::Value>> {
    let Some(expression) = name.strip_prefix("$random.locale.") else {
        return Ok(None);
    };
    let Some(open) = expression.find('(') else {
        anyhow::bail!("localized dynamic variables require a locale argument");
    };
    let category = &expression[..open];
    let args = expression[open + 1..]
        .strip_suffix(')')
        .ok_or_else(|| anyhow::anyhow!("invalid localized dynamic variable: {name}"))?
        .replace("\\\"", "\"");
    let mut arguments = args.splitn(2, ',').map(str::trim);
    let locale = arguments
        .next()
        .unwrap_or_default()
        .trim_matches('"')
        .trim_matches('\'');
    let seed = arguments
        .next()
        .map(|seed| {
            seed.parse::<u64>()
                .map_err(|_| anyhow::anyhow!("invalid seed for localized dynamic variable: {name}"))
        })
        .transpose()?;
    Ok(Some(serde_json::Value::String(localized_faker_value(
        category, locale, seed,
    )?)))
}

fn faker_dynamic_variable(name: &str) -> anyhow::Result<Option<serde_json::Value>> {
    use fake::Fake;

    let value = match name {
        "$random.address" => format!(
            "{} {}, {}",
            fake::faker::address::en::BuildingNumber().fake::<String>(),
            fake::faker::address::en::StreetName().fake::<String>(),
            fake::faker::address::en::CityName().fake::<String>()
        ),
        "$random.beer" => ["Amber Ale", "Pale Lager", "Stout", "Pilsner", "Wheat Beer"]
            [rand::random_range(0..5)]
        .to_string(),
        "$random.bool" => return Ok(Some(serde_json::Value::Bool(rand::random::<bool>()))),
        "$random.business" => fake::faker::company::en::CatchPhrase().fake(),
        "$random.ChuckNorris.fact" => [
            "Chuck Norris can divide by zero.",
            "Chuck Norris counted to infinity twice.",
            "Chuck Norris can hear sign language.",
        ][rand::random_range(0..3)]
        .to_string(),
        "$random.code" => {
            random_dynamic_string("$random.code(8)", b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789")?
        }
        "$random.color" => format!("#{:06x}", rand::random_range(0..=0x00ff_ffffu32)),
        "$random.commerce" => format!(
            "{} {}",
            fake::faker::lorem::en::Word().fake::<String>(),
            ["Bottle", "Chair", "Device", "Lamp", "Table"][rand::random_range(0..5)]
        ),
        "$random.company" => fake::faker::company::en::CompanyName().fake(),
        "$random.crypto" => format!(
            "0x{}",
            random_dynamic_string("$random.crypto(40)", b"0123456789abcdef")?
        ),
        "$random.educator" => fake::faker::job::en::Title().fake(),
        "$random.finance" => fake::faker::finance::en::Bic().fake(),
        "$random.hacker" => fake::faker::internet::en::Username().fake(),
        "$random.idNumber" => random_dynamic_string("$random.idNumber(9)", b"0123456789")?,
        "$random.internet" | "$random.email" => fake::faker::internet::en::FreeEmail().fake(),
        "$random.lorem" => fake::faker::lorem::en::Sentence(4..8).fake(),
        "$random.name" => fake::faker::name::en::Name().fake(),
        "$random.number" => {
            return Ok(Some(serde_json::json!(rand::random_range(0..1000))));
        }
        "$random.phoneNumber" => fake::faker::phone_number::en::PhoneNumber().fake(),
        "$random.shakespeare" => [
            "To be, or not to be, that is the question.",
            "Some are born great, some achieve greatness.",
            "The course of true love never did run smooth.",
        ][rand::random_range(0..3)]
        .to_string(),
        "$random.superhero" => ["Aegis", "Night Falcon", "Solar Sentinel", "Violet Comet"]
            [rand::random_range(0..4)]
        .to_string(),
        "$random.team" => [
            "Northstar Falcons",
            "River City Wolves",
            "Summit Tigers",
            "Coastal Rangers",
        ][rand::random_range(0..4)]
        .to_string(),
        "$random.university" => [
            "Northbridge University",
            "Westhaven Institute",
            "Redwood State University",
            "Kingswell College",
        ][rand::random_range(0..4)]
        .to_string(),
        _ => return Ok(None),
    };
    Ok(Some(serde_json::Value::String(value)))
}

fn dynamic_variable(name: &str) -> anyhow::Result<serde_json::Value> {
    if let Some(value) = localized_dynamic_variable(name)? {
        return Ok(value);
    }
    if let Some(value) = faker_dynamic_variable(name)? {
        return Ok(value);
    }
    if let Some(arguments) = name
        .strip_prefix("$random.integer")
        .and_then(|suffix| suffix.strip_prefix('('))
        .and_then(|arguments| arguments.strip_suffix(')'))
    {
        return dynamic_integer(name, Some(arguments));
    }
    if name == "$random.integer" {
        return dynamic_integer(name, None);
    }
    if let Some(arguments) = name
        .strip_prefix("$random.float")
        .and_then(|suffix| suffix.strip_prefix('('))
        .and_then(|arguments| arguments.strip_suffix(')'))
    {
        return dynamic_float(name, Some(arguments));
    }
    if name == "$random.float" {
        return dynamic_float(name, None);
    }
    for (prefix, alphabet) in [
        (
            "$random.alphabetic",
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz".as_slice(),
        ),
        (
            "$random.alphanumeric",
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_".as_slice(),
        ),
        ("$random.hexadecimal", b"0123456789abcdef".as_slice()),
    ] {
        if name.starts_with(prefix) {
            return Ok(serde_json::Value::String(random_dynamic_string(
                name, alphabet,
            )?));
        }
    }
    match name {
        "$uuid" | "$random.uuid" => Ok(serde_json::Value::String(uuid::Uuid::new_v4().to_string())),
        "$timestamp" => Ok(serde_json::json!(apif_cfg_runtime::now_timestamp())),
        "$isoTimestamp" => Ok(serde_json::Value::String(apif_cfg_runtime::now_rfc3339())),
        "$randomInt" => Ok(serde_json::json!(rand::random_range(0..=1000))),
        "$exampleServer" => Ok(serde_json::Value::String(
            "https://examples.http-client.intellij.net".to_string(),
        )),
        _ => anyhow::bail!("unresolved request-file placeholder: {{{{{name}}}}}"),
    }
}

fn request_dynamic_variables(texts: &[&str]) -> anyhow::Result<HashMap<String, serde_json::Value>> {
    let mut variables = HashMap::new();
    for text in texts {
        let mut cursor = 0;
        while let Some(open_relative) = text[cursor..].find("{{") {
            let open = cursor + open_relative;
            let value_start = open + 2;
            let Some(close_relative) = text[value_start..].find("}}") else {
                break;
            };
            let close = value_start + close_relative;
            let name = text[value_start..close].trim();
            if name.starts_with('$') && !name.starts_with("$env.") && !variables.contains_key(name)
            {
                variables.insert(name.to_string(), dynamic_variable(name)?);
            }
            cursor = close + 2;
        }
    }
    Ok(variables)
}

fn find_unresolved_process_variables(
    text: &str,
    process_environment: &HashMap<String, String>,
    unresolved: &mut Vec<String>,
) {
    let mut cursor = 0;
    while let Some(open_relative) = text[cursor..].find("{{") {
        let open = cursor + open_relative + 2;
        let Some(close_relative) = text[open..].find("}}") else {
            break;
        };
        let close = open + close_relative;
        let name = text[open..close].trim();
        if let Some(name) = name.strip_prefix("$env.")
            && process_environment_value(process_environment, name).is_none()
            && !unresolved
                .iter()
                .any(|unresolved| unresolved == &format!("$env.{name}"))
        {
            unresolved.push(format!("$env.{name}"));
        }
        cursor = close + 2;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "request-file hook state is format-specific"
)]
fn evaluate_request_scripts(
    file: &Path,
    request: &apif_request_file::Request,
    kind: apif_request_file::ScriptKind,
    variables: &mut HashMap<String, serde_json::Value>,
    request_variables: &mut HashMap<String, serde_json::Value>,
    file_variables: &HashMap<String, serde_json::Value>,
    environment_variables: &HashMap<String, serde_json::Value>,
    global_headers: &mut HashMap<String, String>,
    response: Option<&serde_json::Value>,
) -> anyhow::Result<Vec<crate::state::AssertionRecord>> {
    let mut assertions = Vec::new();
    for script in request.scripts.iter().filter(|script| script.kind == kind) {
        let source = if script.source_is_file {
            load_request_script(file, &script.source)?
        } else {
            script.source.clone()
        };
        let evaluation = crate::request_file_scripts::evaluate_hook_with_scopes(
            &source,
            variables,
            request_variables,
            file_variables,
            environment_variables,
            global_headers,
            response,
        )?;
        for message in evaluation.logs {
            eprintln!("{message}");
        }
        assertions.extend(evaluation.assertions);
    }
    Ok(assertions)
}

#[expect(
    clippy::too_many_arguments,
    reason = "request-file response hooks use the same scoped state"
)]
fn evaluate_response_scripts(
    file: &Path,
    request: &apif_request_file::Request,
    variables: &mut HashMap<String, serde_json::Value>,
    request_variables: &mut HashMap<String, serde_json::Value>,
    file_variables: &HashMap<String, serde_json::Value>,
    environment_variables: &HashMap<String, serde_json::Value>,
    global_headers: &mut HashMap<String, String>,
    outcome: &crate::application::call::CallOutcome,
) -> anyhow::Result<Vec<crate::state::AssertionRecord>> {
    let Some(response) = crate::request_file_scripts::response_for_outcome(outcome) else {
        return Ok(Vec::new());
    };
    evaluate_response_scripts_for_value(
        file,
        request,
        variables,
        request_variables,
        file_variables,
        environment_variables,
        global_headers,
        &response,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "request-file response hooks use the same scoped state"
)]
fn evaluate_response_scripts_for_value(
    file: &Path,
    request: &apif_request_file::Request,
    variables: &mut HashMap<String, serde_json::Value>,
    request_variables: &mut HashMap<String, serde_json::Value>,
    file_variables: &HashMap<String, serde_json::Value>,
    environment_variables: &HashMap<String, serde_json::Value>,
    global_headers: &mut HashMap<String, String>,
    response: &serde_json::Value,
) -> anyhow::Result<Vec<crate::state::AssertionRecord>> {
    evaluate_request_scripts(
        file,
        request,
        apif_request_file::ScriptKind::Response,
        variables,
        request_variables,
        file_variables,
        environment_variables,
        global_headers,
        Some(response),
    )
}

fn with_response_assertions(
    mut result: TestResult,
    assertions: Vec<crate::state::AssertionRecord>,
) -> TestResult {
    let failures = assertions.iter().filter(|assertion| !assertion.passed);
    let failure_messages: Vec<String> = failures
        .map(|assertion| match assertion.message.as_deref() {
            Some(message) => format!("{}: {message}", assertion.expression),
            None => assertion.expression.clone(),
        })
        .collect();
    if !failure_messages.is_empty() {
        let message = format!("Response tests failed: {}", failure_messages.join("; "));
        result.status = crate::state::TestStatus::Fail;
        result.error_message = Some(match result.error_message.take() {
            Some(existing) => format!("{existing}; {message}"),
            None => message,
        });
    }
    result.assertions = assertions;
    result
}

fn apply_global_headers(
    input: &mut crate::application::call::CallInput,
    global_headers: &HashMap<String, String>,
) {
    if !matches!(
        &input.protocol,
        crate::application::call::CallProtocol::Http { .. }
    ) {
        return;
    }
    for (name, value) in global_headers {
        if !input
            .headers
            .iter()
            .any(|(request_name, _)| request_name.eq_ignore_ascii_case(name))
        {
            input.headers.push((name.clone(), value.clone()));
        }
    }
}

fn load_request_script(request_file: &Path, script_path: &str) -> anyhow::Result<String> {
    let portable_path = script_path.replace('\\', "/");
    let relative = Path::new(&portable_path);
    if relative.is_absolute()
        || portable_path.as_bytes().get(1) == Some(&b':')
        || relative.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        anyhow::bail!("handler script path must stay within the request file directory");
    }

    let root = request_file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .context("failed to resolve request file directory")?;
    let path = root
        .join(relative)
        .canonicalize()
        .with_context(|| format!("failed to resolve handler script {script_path:?}"))?;
    if !path.starts_with(&root) || !path.is_file() {
        anyhow::bail!("handler script path must stay within the request file directory");
    }
    std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read handler script {}", path.display()))
}

fn request_call_input(
    file: &Path,
    request: &apif_request_file::Request,
    variables: &HashMap<String, serde_json::Value>,
    timeout_seconds: u64,
    protocol: &str,
) -> anyhow::Result<crate::application::call::CallInput> {
    use crate::application::call::{CallInput, CallProtocol, GrpcCallOptions};
    use apif_request_file::{BodyKind, RequestKind};

    let process_environment: HashMap<String, String> = std::env::vars().collect();
    let mut unresolved = Vec::new();
    let body_is_file = request
        .body
        .as_ref()
        .is_some_and(|body| body.kind == BodyKind::File);
    let raw_body_bytes = match &request.body {
        Some(body) if body.kind == BodyKind::File => {
            let relative = body
                .source
                .trim()
                .strip_prefix('<')
                .unwrap_or(&body.source)
                .trim();
            let path = FileUtils::resolve_relative_path(file, relative);
            std::fs::read(&path).map_err(|error| {
                anyhow::anyhow!("failed to read body file {}: {error}", path.display())
            })?
        }
        Some(body) => body.source.as_bytes().to_vec(),
        None => Vec::new(),
    };
    let raw_body = std::str::from_utf8(&raw_body_bytes)
        .ok()
        .map(|body| interpolate_request_variables(body, &HashMap::new(), &process_environment));
    let mut dynamic_inputs = vec![request.target.as_str()];
    if let Some(raw_body) = &raw_body {
        dynamic_inputs.push(raw_body);
    }
    dynamic_inputs.extend(request.headers.iter().map(|header| header.value.as_str()));
    let dynamic_variables = request_dynamic_variables(&dynamic_inputs)?;
    let mut request_variables = variables.clone();
    request_variables.extend(dynamic_variables.clone());
    let interpolate =
        |text: &str| interpolate_request_variables(text, &request_variables, &process_environment);
    let target = interpolate(&request.target);
    let target = if request.kind == RequestKind::Http
        && !request_has_directive(request, "@no-auto-encoding")
    {
        encode_request_target(&target)
    } else {
        target
    };
    crate::execution::runner_helpers::find_unresolved_placeholders(
        &target,
        &request_variables,
        &mut unresolved,
    );
    find_unresolved_process_variables(&target, &process_environment, &mut unresolved);
    let headers: Vec<(String, String)> = request
        .headers
        .iter()
        .map(|header| (header.name.clone(), interpolate(&header.value)))
        .collect();
    for (_, value) in &headers {
        crate::execution::runner_helpers::find_unresolved_placeholders(
            value,
            &request_variables,
            &mut unresolved,
        );
        find_unresolved_process_variables(value, &process_environment, &mut unresolved);
    }
    let timeout = std::time::Duration::from_secs(timeout_seconds.max(1));
    match request.kind {
        RequestKind::Http => {
            let request_options = request_http_options(request, None, timeout)?;
            let body = raw_body.as_deref().map(interpolate);
            if let Some(body) = &body {
                crate::execution::runner_helpers::find_unresolved_placeholders(
                    body,
                    &request_variables,
                    &mut unresolved,
                );
                find_unresolved_process_variables(body, &process_environment, &mut unresolved);
            }
            reject_unresolved_placeholders(&mut unresolved)?;
            let (http_raw_body, http_raw_body_bytes) = if body_is_file {
                (
                    None,
                    Some(body.map(String::into_bytes).unwrap_or(raw_body_bytes)),
                )
            } else if let Some(body) = body {
                if let Some(boundary) = multipart_boundary(&headers)? {
                    (None, Some(multipart_body(file, &body, &boundary)?))
                } else if !request_has_directive(request, "@no-auto-encoding")
                    && is_form_urlencoded(&headers, &body)
                {
                    (Some(encode_form_urlencoded(&body)), None)
                } else {
                    ((!body.is_empty()).then_some(body), None)
                }
            } else {
                (None, None)
            };
            Ok(CallInput {
                endpoint: target,
                address: Some(request_default_address(&request_variables)),
                protocol: CallProtocol::Http {
                    method: request.method.clone().unwrap_or_else(|| "GET".to_string()),
                },
                headers,
                body: None,
                http_raw_body,
                http_raw_body_bytes,
                follow_redirects: request_options.follow_redirects,
                grpc_options: None,
                network_policy: None,
                timeout: request_options.timeout,
            })
        }
        RequestKind::Grpc => {
            let raw_body = raw_body
                .ok_or_else(|| anyhow::anyhow!("gRPC request body is not valid UTF-8 JSON"))?;
            let (address, endpoint) = match target.rsplit_once('/') {
                Some((prefix, method)) => match prefix.rsplit_once('/') {
                    Some((address, service)) => {
                        (address.to_string(), format!("{service}/{method}"))
                    }
                    None => (
                        request_default_address(&request_variables),
                        format!("{prefix}/{method}"),
                    ),
                },
                None => {
                    anyhow::bail!("gRPC target must be Service/Method or ADDRESS/Service/Method")
                }
            };
            let mut message = if raw_body.trim().is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&raw_body)
                    .map_err(|error| anyhow::anyhow!("invalid gRPC JSON request body: {error}"))?
            };
            crate::execution::runner_helpers::substitute_variables(
                &mut message,
                &request_variables,
            );
            crate::execution::runner_helpers::collect_unresolved_placeholders(
                &message,
                &request_variables,
                &mut unresolved,
            );
            find_unresolved_process_variables(&raw_body, &process_environment, &mut unresolved);
            reject_unresolved_placeholders(&mut unresolved)?;
            let protocol = protocol.parse().unwrap_or_default();
            Ok(CallInput {
                endpoint,
                address: Some(if address.is_empty() {
                    request_default_address(&request_variables)
                } else {
                    address
                }),
                protocol: CallProtocol::Grpc,
                headers,
                body: None,
                http_raw_body: None,
                http_raw_body_bytes: None,
                follow_redirects: false,
                grpc_options: Some(GrpcCallOptions {
                    protocol,
                    messages: vec![message],
                    ..Default::default()
                }),
                network_policy: None,
                timeout,
            })
        }
        RequestKind::Graphql => {
            let raw_body = raw_body
                .as_deref()
                .map(interpolate)
                .ok_or_else(|| anyhow::anyhow!("GraphQL request body is not valid UTF-8"))?;
            crate::execution::runner_helpers::find_unresolved_placeholders(
                &raw_body,
                &request_variables,
                &mut unresolved,
            );
            find_unresolved_process_variables(&raw_body, &process_environment, &mut unresolved);
            reject_unresolved_placeholders(&mut unresolved)?;
            let request_options = request_http_options(request, None, timeout)?;
            let body = graphql_request_body(&raw_body)?;
            let mut headers = headers;
            if !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("Content-Type".to_string(), "application/json".to_string()));
            }
            Ok(CallInput {
                endpoint: target,
                address: Some(request_default_address(&request_variables)),
                protocol: CallProtocol::Http {
                    method: "POST".to_string(),
                },
                headers,
                body: None,
                http_raw_body: Some(body),
                http_raw_body_bytes: None,
                follow_redirects: request_options.follow_redirects,
                grpc_options: None,
                network_policy: None,
                timeout: request_options.timeout,
            })
        }
        RequestKind::WebSocket => {
            anyhow::bail!("WebSocket request execution is not implemented yet")
        }
    }
}

fn graphql_request_body(source: &str) -> anyhow::Result<String> {
    let mut line_start = 0;
    let mut variable_start = None;
    for line in source.split_inclusive('\n') {
        let leading_whitespace = line.len() - line.trim_start().len();
        if line[leading_whitespace..].starts_with('{') {
            let start = line_start + leading_whitespace;
            let operation = source[..start].trim();
            if !operation.is_empty() {
                match serde_json::from_str::<serde_json::Value>(&source[start..]) {
                    Ok(value) => {
                        if !value.is_object() {
                            anyhow::bail!("GraphQL variables must be a JSON object");
                        }
                        variable_start = Some((start, value));
                    }
                    Err(_) if operation.ends_with('}') => {
                        anyhow::bail!("invalid GraphQL variables JSON");
                    }
                    Err(_) => {}
                }
            }
        }
        line_start += line.len();
    }
    let (query, variables) = match variable_start {
        Some((start, variables)) => (source[..start].trim(), Some(variables)),
        None => (source.trim(), None),
    };
    if query.is_empty() {
        anyhow::bail!("GraphQL operation is empty");
    }
    let mut request = serde_json::json!({ "query": query });
    if let Some(variables) = variables {
        request["variables"] = variables;
    }
    serde_json::to_string(&request).context("failed to serialize GraphQL request")
}

#[expect(
    clippy::too_many_arguments,
    reason = "request-file hooks share per-file variable state"
)]
async fn run_websocket_request(
    name: String,
    file: &Path,
    request: &apif_request_file::Request,
    variables: &HashMap<String, serde_json::Value>,
    default_timeout_seconds: u64,
    global_variables: &mut HashMap<String, serde_json::Value>,
    request_variables: &mut HashMap<String, serde_json::Value>,
    file_variables: &HashMap<String, serde_json::Value>,
    environment_variables: &HashMap<String, serde_json::Value>,
    global_headers: &mut HashMap<String, String>,
) -> TestResult {
    let started = std::time::Instant::now();
    let mut run_hooks = |response: Option<&serde_json::Value>| {
        let assertions = response
            .map(|response| {
                evaluate_response_scripts_for_value(
                    file,
                    request,
                    global_variables,
                    request_variables,
                    file_variables,
                    environment_variables,
                    global_headers,
                    response,
                )
            })
            .transpose()
            .context("WebSocket response hook failed")?
            .unwrap_or_default();
        let mut variables = request_variables.clone();
        variables.extend(file_variables.clone());
        variables.extend(global_variables.clone());
        variables.extend(environment_variables.clone());
        Ok((variables, assertions))
    };
    let exchange =
        websocket_request_exchange(request, variables, default_timeout_seconds, &mut run_hooks)
            .await;
    match exchange {
        Ok(assertions) => {
            let duration = started.elapsed().as_millis() as u64;
            with_response_assertions(TestResult::pass(name, duration, Some(duration)), assertions)
        }
        Err(error) => {
            let duration = started.elapsed().as_millis() as u64;
            TestResult::fail(
                name,
                format!("WebSocket request failed: {error}"),
                duration,
                Some(duration),
            )
        }
    }
}

async fn websocket_request_exchange<RunHooks>(
    request: &apif_request_file::Request,
    variables: &HashMap<String, serde_json::Value>,
    default_timeout_seconds: u64,
    run_hooks: &mut RunHooks,
) -> anyhow::Result<Vec<crate::state::AssertionRecord>>
where
    RunHooks: FnMut(
        Option<&serde_json::Value>,
    ) -> anyhow::Result<(
        HashMap<String, serde_json::Value>,
        Vec<crate::state::AssertionRecord>,
    )>,
{
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};

    if request.websocket_messages.is_empty() {
        anyhow::bail!("WebSocket request contains no messages");
    }
    let process_environment: HashMap<String, String> = std::env::vars().collect();
    let mut dynamic_inputs = vec![request.target.as_str()];
    dynamic_inputs.extend(
        request
            .websocket_messages
            .iter()
            .map(|message| message.source.as_str()),
    );
    dynamic_inputs.extend(request.headers.iter().map(|header| header.value.as_str()));
    let dynamic_variables = request_dynamic_variables(&dynamic_inputs)?;
    let mut request_variables = variables.clone();
    request_variables.extend(dynamic_variables.clone());
    let interpolate =
        |text: &str| interpolate_request_variables(text, &request_variables, &process_environment);
    let target = interpolate(&request.target);
    let headers: Vec<(String, String)> = request
        .headers
        .iter()
        .map(|header| (header.name.clone(), interpolate(&header.value)))
        .collect();
    let mut unresolved = Vec::new();
    crate::execution::runner_helpers::find_unresolved_placeholders(
        &target,
        &request_variables,
        &mut unresolved,
    );
    find_unresolved_process_variables(&target, &process_environment, &mut unresolved);
    for (_, value) in &headers {
        crate::execution::runner_helpers::find_unresolved_placeholders(
            value,
            &request_variables,
            &mut unresolved,
        );
        find_unresolved_process_variables(value, &process_environment, &mut unresolved);
    }
    reject_unresolved_placeholders(&mut unresolved)?;

    let timeout = request_duration(request, "@timeout")?
        .unwrap_or_else(|| std::time::Duration::from_secs(default_timeout_seconds.max(1)));
    let connect_timeout = request_duration(request, "@connection-timeout")?.unwrap_or(timeout);
    let mut client_request = target
        .into_client_request()
        .context("invalid WebSocket request target")?;
    for (name, value) in headers {
        client_request
            .headers_mut()
            .append(name.parse::<HeaderName>()?, value.parse::<HeaderValue>()?);
    }
    let operation = async {
        let (mut socket, handshake) = tokio::time::timeout(
            connect_timeout,
            tokio_tungstenite::connect_async(client_request),
        )
        .await
        .map_err(|_| anyhow::anyhow!("WebSocket connection timed out after {connect_timeout:?}"))?
        .context("WebSocket connection failed")?;
        let status = handshake.status().as_u16();
        let headers = handshake
            .headers()
            .iter()
            .map(|(name, value)| {
                Ok((
                    name.to_string(),
                    value
                        .to_str()
                        .context("WebSocket response header is not valid text")?
                        .to_owned(),
                ))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut assertions = Vec::new();
        for message in &request.websocket_messages {
            if message.wait_for_server {
                let body = receive_websocket_response(&mut socket).await?;
                let response = crate::request_file_scripts::response_value(
                    i32::from(status),
                    body,
                    headers.clone(),
                );
                let (_, mut response_assertions) = run_hooks(Some(&response))?;
                assertions.append(&mut response_assertions);
            }
            let (mut message_variables, _) = run_hooks(None)?;
            message_variables.extend(dynamic_variables.clone());
            let body = interpolate_request_variables(
                &message.source,
                &message_variables,
                &process_environment,
            );
            let mut unresolved = Vec::new();
            crate::execution::runner_helpers::find_unresolved_placeholders(
                &body,
                &message_variables,
                &mut unresolved,
            );
            find_unresolved_process_variables(&body, &process_environment, &mut unresolved);
            reject_unresolved_placeholders(&mut unresolved)?;
            socket
                .send(tokio_tungstenite::tungstenite::Message::Text(body.into()))
                .await
                .context("failed to send WebSocket message")?;
        }
        let _ = socket.close(None).await;
        Ok(assertions)
    };
    tokio::time::timeout(timeout, operation)
        .await
        .map_err(|_| anyhow::anyhow!("WebSocket request timed out after {timeout:?}"))?
}

async fn receive_websocket_response<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
) -> anyhow::Result<serde_json::Value>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    while let Some(message) = socket.next().await {
        match message.context("failed to receive WebSocket message")? {
            Message::Text(text) => {
                return Ok(serde_json::from_str(&text)
                    .unwrap_or_else(|_| serde_json::Value::String(text.to_string())));
            }
            Message::Binary(bytes) => {
                return Ok(serde_json::Value::Array(
                    bytes.iter().map(|byte| serde_json::json!(byte)).collect(),
                ));
            }
            Message::Ping(payload) => socket
                .send(Message::Pong(payload))
                .await
                .context("failed to reply to WebSocket ping")?,
            Message::Pong(_) | Message::Frame(_) => {}
            Message::Close(frame) => anyhow::bail!(
                "WebSocket server closed before replying: {}",
                frame
                    .map(|frame| frame.reason.to_string())
                    .unwrap_or_else(|| "no close reason".to_string())
            ),
        }
    }
    anyhow::bail!("WebSocket server closed before sending a response")
}

struct RequestHttpOptions {
    follow_redirects: bool,
    timeout: std::time::Duration,
    connect_timeout: Option<std::time::Duration>,
    version: Option<apif_http_transport::HttpVersion>,
    cookie_jar: Option<std::sync::Arc<apif_http_transport::CookieJar>>,
}

impl RequestHttpOptions {
    fn transport_options(&self) -> apif_http_transport::HttpRequestOptions {
        apif_http_transport::HttpRequestOptions {
            connect_timeout: self.connect_timeout,
            version: self.version,
            cookie_jar: self.cookie_jar.clone(),
            stream: None,
        }
    }
}

fn request_http_options(
    request: &apif_request_file::Request,
    cookie_jar: Option<std::sync::Arc<apif_http_transport::CookieJar>>,
    default_timeout: std::time::Duration,
) -> anyhow::Result<RequestHttpOptions> {
    let no_redirect = request_has_directive(request, "@no-redirect");
    let no_cookie_jar = request_has_directive(request, "@no-cookie-jar");
    Ok(RequestHttpOptions {
        follow_redirects: !no_redirect,
        timeout: request_duration(request, "@timeout")?.unwrap_or(default_timeout),
        connect_timeout: request_duration(request, "@connection-timeout")?,
        version: request.http_version.map(|version| match version {
            apif_request_file::HttpVersion::Http11 => apif_http_transport::HttpVersion::Http11,
            apif_request_file::HttpVersion::Http2 => apif_http_transport::HttpVersion::Http2,
            apif_request_file::HttpVersion::Http2PriorKnowledge => {
                apif_http_transport::HttpVersion::Http2PriorKnowledge
            }
        }),
        cookie_jar: (!no_cookie_jar).then_some(cookie_jar).flatten(),
    })
}

fn request_has_directive(request: &apif_request_file::Request, directive: &str) -> bool {
    request
        .comments
        .iter()
        .any(|comment| comment.trim() == directive)
}

fn request_duration(
    request: &apif_request_file::Request,
    directive: &str,
) -> anyhow::Result<Option<std::time::Duration>> {
    let mut values = request.comments.iter().filter_map(|comment| {
        let rest = comment.trim().strip_prefix(directive)?;
        (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest.trim())
    });
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        anyhow::bail!("{directive} may be specified only once");
    }
    let mut parts = value.split_whitespace();
    let amount = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("{directive} requires a duration"))?
        .parse::<u64>()
        .map_err(|_| anyhow::anyhow!("{directive} has an invalid duration"))?;
    let unit = parts.next().unwrap_or("s");
    if parts.next().is_some() || amount == 0 {
        anyhow::bail!("{directive} requires one positive duration");
    }
    let duration = match unit {
        "ms" => std::time::Duration::from_millis(amount),
        "s" => std::time::Duration::from_secs(amount),
        "m" => std::time::Duration::from_secs(
            amount
                .checked_mul(60)
                .ok_or_else(|| anyhow::anyhow!("{directive} duration is too large"))?,
        ),
        _ => anyhow::bail!("{directive} has an unsupported duration unit: {unit}"),
    };
    Ok(Some(duration))
}

fn response_file_target(
    file: &Path,
    request: &apif_request_file::Request,
    variables: &HashMap<String, serde_json::Value>,
) -> anyhow::Result<Option<(std::path::PathBuf, bool)>> {
    let Some(target) = &request.response_file else {
        return Ok(None);
    };
    let environment: HashMap<String, String> = std::env::vars().collect();
    let path = interpolate_request_variables(&target.path, variables, &environment);
    if path.contains("{{") {
        anyhow::bail!("unresolved response-file path: {path}");
    }
    let path = std::path::PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else {
        file.parent().unwrap_or(Path::new(".")).join(path)
    };
    Ok(Some((path, target.overwrite)))
}

fn write_response_file(
    path: &Path,
    bytes: &[u8],
    overwrite: bool,
) -> anyhow::Result<std::path::PathBuf> {
    use std::fs::OpenOptions;
    use std::io::Write;

    if overwrite {
        std::fs::write(path, bytes)?;
        return Ok(path.to_path_buf());
    }
    let mut suffix = 0u64;
    loop {
        let candidate = if suffix == 0 {
            path.to_path_buf()
        } else {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let extension = path.extension().map(|value| value.to_string_lossy());
            let name = match extension {
                Some(extension) => format!("{stem}-{suffix}.{extension}"),
                None => format!("{stem}-{suffix}"),
            };
            path.with_file_name(name)
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                suffix = suffix
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("response file suffix overflow"))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn is_form_urlencoded(headers: &[(String, String)], body: &str) -> bool {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value)
        .is_some_and(|value| {
            value.split(';').next().is_some_and(|media_type| {
                media_type
                    .trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            })
        })
        || (!headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            && apif_http_transport::content_type_of(body) == "application/x-www-form-urlencoded")
}

fn encode_form_urlencoded(body: &str) -> String {
    encode_urlencoded_fields(body, ComponentEncoding::Form)
}

#[derive(Clone, Copy)]
enum ComponentEncoding {
    Form,
    Uri,
}

fn encode_component(value: &str, encoding: ComponentEncoding) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = value.as_bytes();
    let mut encoded = String::with_capacity(value.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%'
            && index + 2 < bytes.len()
            && bytes[index + 1].is_ascii_hexdigit()
            && bytes[index + 2].is_ascii_hexdigit()
        {
            encoded.push_str(&value[index..index + 3]);
            index += 3;
            continue;
        }
        let safe = byte.is_ascii_alphanumeric()
            || match encoding {
                ComponentEncoding::Form => matches!(byte, b'*' | b'-' | b'.' | b'_'),
                ComponentEncoding::Uri => matches!(byte, b'-' | b'.' | b'_' | b'~'),
            };
        if byte == b' ' && matches!(encoding, ComponentEncoding::Form) {
            encoded.push('+');
        } else if safe {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
        index += 1;
    }
    encoded
}

fn encode_urlencoded_fields(fields: &str, encoding: ComponentEncoding) -> String {
    fields
        .split('&')
        .map(|field| {
            let (key, value) = field.split_once('=').unwrap_or((field, ""));
            format!(
                "{}={}",
                encode_component(key.trim(), encoding),
                encode_component(value.trim(), encoding)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_request_target(target: &str) -> String {
    let Some((path, query)) = target.split_once('?') else {
        return target.to_string();
    };
    let fragment_start = query
        .rfind('#')
        .filter(|index| !query[index + 1..].contains(['&', '=']));
    let (query, fragment) = fragment_start
        .map(|index| (&query[..index], Some(&query[index + 1..])))
        .unwrap_or((query, None));
    let query = encode_urlencoded_fields(query, ComponentEncoding::Uri);
    match fragment {
        Some(fragment) => format!("{path}?{query}#{fragment}"),
        None => format!("{path}?{query}"),
    }
}

fn multipart_boundary(headers: &[(String, String)]) -> anyhow::Result<Option<String>> {
    let Some(value) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value)
    else {
        return Ok(None);
    };
    let media_type = value.split(';').next().unwrap_or_default().trim();
    if !media_type.eq_ignore_ascii_case("multipart/form-data") {
        return Ok(None);
    }
    let boundary = value
        .split(';')
        .skip(1)
        .find_map(|parameter| {
            let (name, value) = parameter.trim().split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("boundary")
                .then(|| value.trim().trim_matches('"').to_string())
        })
        .filter(|boundary| !boundary.is_empty())
        .ok_or_else(|| anyhow::anyhow!("multipart/form-data requires a non-empty boundary"))?;
    if boundary.contains(['\r', '\n']) {
        anyhow::bail!("multipart boundary cannot contain a line break");
    }
    Ok(Some(boundary))
}

fn multipart_body(file: &Path, body: &str, boundary: &str) -> anyhow::Result<Vec<u8>> {
    let opening = format!("--{boundary}");
    let closing = format!("--{boundary}--");
    let mut output = Vec::with_capacity(body.len());
    let mut in_part_headers = false;
    let mut in_part_body = false;
    let mut found_opening = false;
    let mut found_closing = false;
    for line in body.split_inclusive('\n') {
        let content = line
            .strip_suffix('\n')
            .unwrap_or(line)
            .strip_suffix('\r')
            .unwrap_or_else(|| line.strip_suffix('\n').unwrap_or(line));
        if content == opening || content == closing {
            found_opening |= content == opening;
            found_closing |= content == closing;
            in_part_headers = content == opening;
            in_part_body = false;
            output.extend_from_slice(line.as_bytes());
        } else if in_part_headers {
            output.extend_from_slice(line.as_bytes());
            if content.is_empty() {
                in_part_headers = false;
                in_part_body = true;
            }
        } else if in_part_body && let Some(path) = content.trim_start().strip_prefix('<') {
            let path = path.trim().trim_matches('"');
            let path = FileUtils::resolve_relative_path(file, path);
            let bytes = std::fs::read(&path).map_err(|error| {
                anyhow::anyhow!(
                    "failed to read multipart file part {}: {error}",
                    path.display()
                )
            })?;
            output.extend_from_slice(&bytes);
            if line.ends_with("\r\n") {
                output.extend_from_slice(b"\r\n");
            } else if line.ends_with('\n') {
                output.push(b'\n');
            }
        } else {
            output.extend_from_slice(line.as_bytes());
        }
    }
    if !found_opening || !found_closing {
        anyhow::bail!("multipart body must contain its declared opening and closing boundary");
    }
    Ok(output)
}

fn reject_unresolved_placeholders(names: &mut Vec<String>) -> anyhow::Result<()> {
    names.sort();
    names.dedup();
    if !names.is_empty() {
        anyhow::bail!(
            "unresolved request-file placeholders: {}",
            names
                .iter()
                .map(|name| format!("{{{{{name}}}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

fn request_default_address(variables: &HashMap<String, serde_json::Value>) -> String {
    ["GRPCTESTIFY_ADDRESS", "GRPC_ADDRESS"]
        .iter()
        .find_map(|key| variables.get(*key).and_then(serde_json::Value::as_str))
        .filter(|address| !address.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var(crate::config::ENV_GRPCTESTIFY_ADDRESS)
                .ok()
                .filter(|address| !address.trim().is_empty())
        })
        .unwrap_or_else(crate::config::default_address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::ast::{
        GctfAttribute, GctfDocument, Section, SectionContent, SectionSpan, SectionType,
    };
    #[cfg(not(miri))]
    use clap::Parser;
    use std::sync::{Arc, Mutex};

    struct EventRecorder(Arc<Mutex<Vec<String>>>);

    impl report::Reporter for EventRecorder {
        fn on_test_start(&self, test_name: &str) {
            self.0.lock().unwrap().push(format!("start:{test_name}"));
        }

        fn on_test_end(&self, test_name: &str, result: &TestResult) {
            self.0
                .lock()
                .unwrap()
                .push(format!("finish:{test_name}:{}", result.name));
        }

        fn on_suite_end(&self, _results: &TestResults) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cli_reporter_adapter_dispatches_typed_start_and_finish_events() {
        let received = Arc::new(Mutex::new(Vec::new()));
        let reporters: Vec<Box<dyn report::Reporter>> =
            vec![Box::new(EventRecorder(received.clone()))];
        let result = TestResult::pass("case.gctf", 0, None);

        report_batch_event(
            &reporters,
            &BatchTestRunEvent::Started {
                test_name: "case.gctf".into(),
                lifecycle: None,
            },
        );
        report_batch_event(
            &reporters,
            &BatchTestRunEvent::Finished {
                test_name: "case.gctf".into(),
                result: Box::new(result),
            },
        );

        assert_eq!(
            *received.lock().unwrap(),
            ["start:case.gctf", "finish:case.gctf:case.gctf"]
        );
    }

    #[test]
    fn component_encoding_preserves_form_and_uri_rules() {
        assert_eq!(
            encode_component("a b+c/~", ComponentEncoding::Form),
            "a+b%2Bc%2F%7E"
        );
        assert_eq!(
            encode_component("a b+c/~", ComponentEncoding::Uri),
            "a%20b%2Bc%2F~"
        );
        assert_eq!(
            encode_component("%2f/%zz", ComponentEncoding::Uri),
            "%2f%2F%25zz"
        );
    }

    #[test]
    fn urlencoded_fields_share_form_and_uri_component_rules() {
        assert_eq!(
            encode_urlencoded_fields("a b=c d&flag", ComponentEncoding::Form),
            "a+b=c+d&flag="
        );
        assert_eq!(
            encode_urlencoded_fields("a b=c d&flag", ComponentEncoding::Uri),
            "a%20b=c%20d&flag="
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn request_environment_layers_private_and_file_values_over_public_values() {
        let dir = tempfile::tempdir().unwrap();
        let public_file = dir.path().join("http-client.env.json");
        let private_file = dir.path().join("http-client.private.env.json");
        std::fs::write(
            &public_file,
            r#"{"dev":{"privateWins":"public","fromCli":"environment","fileWins":"environment"},"other":{"privateWins":"other"}}"#,
        )
        .unwrap();
        std::fs::write(&private_file, r#"{"dev":{"privateWins":"private"}}"#).unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            "--env",
            "dev",
            "--env-file",
            public_file.to_str().unwrap(),
            "--private-env-file",
            private_file.to_str().unwrap(),
            "--variable",
            "fromCli=public-cli",
            "-P",
            "fromCli=private-cli",
        ])
        .unwrap();
        let parsed = apif_request_file::parse("@fileWins = file\nGET https://example.test\n");

        let (resolved, environment) =
            request_file_variables(&parsed.file_variables, &HashMap::new(), cli.get_run_args())
                .unwrap();

        assert_eq!(resolved["privateWins"], "private");
        assert_eq!(resolved["fromCli"], "private-cli");
        assert_eq!(resolved["fileWins"], "environment");
        assert_eq!(environment["fileWins"], "environment");
    }

    #[test]
    fn request_process_environment_placeholders_are_resolved_without_changing_httf_helpers() {
        let variables = HashMap::new();
        let process = HashMap::from([("USER".to_string(), "alice".to_string())]);

        assert_eq!(
            interpolate_request_variables(
                "https://example.test/{{$env.USER}}",
                &variables,
                &process
            ),
            "https://example.test/alice"
        );
        let mut unresolved = Vec::new();
        find_unresolved_process_variables("{{$env.MISSING}}", &process, &mut unresolved);
        assert_eq!(unresolved, ["$env.MISSING"]);
    }

    #[cfg(windows)]
    #[test]
    fn request_process_environment_placeholders_ignore_case_on_windows() {
        let variables = HashMap::new();
        let process = HashMap::from([("Path".to_string(), "C:\\Windows".to_string())]);

        assert_eq!(
            interpolate_request_variables("{{$env.PATH}}", &variables, &process),
            "C:\\Windows"
        );
        let mut unresolved = Vec::new();
        find_unresolved_process_variables("{{$env.PATH}}", &process, &mut unresolved);
        assert!(unresolved.is_empty());
    }

    #[test]
    fn lifecycle_positions_exclude_error_work_items() {
        let (items, total) = index_lifecycle_items(vec![
            WorkItem::Error {
                name: "empty.gctf".to_string(),
                message: "DATASET section has zero rows".to_string(),
            },
            WorkItem::File(PathBuf::from("test.gctf")),
            WorkItem::Error {
                name: "invalid.gctf".to_string(),
                message: "invalid item".to_string(),
            },
        ]);
        assert_eq!(total, 1);
        assert_eq!(
            items.iter().map(|(_, index)| *index).collect::<Vec<_>>(),
            vec![None, Some(1), None]
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn a_closed_lifecycle_receiver_does_not_change_run_results() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("one.gctf");
        std::fs::write(
            &file,
            "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();
        let cli = Cli::try_parse_from(["grpctestify", "run", file.to_str().unwrap(), "--dry-run"])
            .unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        drop(receiver);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 1);
        assert!(results.all_passed());
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_files_emit_lifecycle_events_per_request() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("grpc.gctf"),
            "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("http.httf"),
            "--- ADDRESS ---\nhttps://example.test\n\n--- ENDPOINT ---\nGET /health\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("api.apif"),
            "--- ADDRESS ---\nhttps://example.test\n\n--- ENDPOINT ---\nGET /health\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();
        let requests =
            "### first\nGET https://example.test/one\n\n### second\nGET https://example.test/two\n";
        std::fs::write(dir.path().join("requests.http"), requests).unwrap();
        std::fs::write(dir.path().join("requests.rest"), requests).unwrap();
        std::fs::write(
            dir.path().join("invalid.http"),
            "GET http://{{MISSING}}/not-called\n",
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            dir.path().to_str().unwrap(),
            "--dry-run",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(32);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender.clone()))
            .await
            .unwrap();
        drop(sender);

        let mut started = Vec::new();
        let mut finished = Vec::new();
        while let Some(event) = receiver.recv().await {
            match event {
                TestRunEvent::Started {
                    test_id,
                    index,
                    total,
                    ..
                } => started.push((test_id, index, total)),
                TestRunEvent::Finished {
                    test_id, status, ..
                } => finished.push((test_id, status)),
            }
        }

        assert_eq!(results.total(), 8);
        assert_eq!(
            results
                .all()
                .iter()
                .filter(|result| matches!(result.status, crate::state::TestStatus::Pass))
                .count(),
            7
        );
        assert_eq!(
            results
                .all()
                .iter()
                .filter(|result| matches!(result.status, crate::state::TestStatus::Fail))
                .count(),
            1
        );
        assert_eq!(started.len(), 8);
        assert_eq!(finished.len(), 8);
        for (index, (test_id, event_index, total)) in started.iter().enumerate() {
            assert_eq!(*event_index, index + 1);
            assert_eq!(*total, 8);
            assert_eq!(test_id, &finished[index].0);
        }
        assert_eq!(
            started
                .iter()
                .map(|(test_id, _, _)| test_id)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            8
        );
        assert_eq!(
            finished
                .iter()
                .filter(|(_, status)| matches!(status, TestRunStatus::Failed))
                .count(),
            1,
            "{finished:?}"
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn cancelling_a_request_run_does_not_start_later_requests() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let _ = listener.accept().await;
            let _ = accepted_tx.send(());
            std::future::pending::<()>().await;
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("requests.http");
        std::fs::write(
            &file,
            format!(
                "### first\nGET http://{address}/one\n\n### second\nGET http://{address}/two\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(8);
        let run = tokio::spawn(async move {
            run_tests_with_events(&cli, cli.get_run_args(), Some(sender)).await
        });

        let first = tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        let started_id = match first {
            TestRunEvent::Started {
                test_id,
                index: 1,
                total: 2,
                ..
            } => test_id,
            other => panic!("unexpected first lifecycle event: {other:?}"),
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), accepted_rx)
            .await
            .unwrap()
            .unwrap();

        run.abort();
        assert!(run.await.unwrap_err().is_cancelled());
        let cancelled = receiver.recv().await.unwrap();
        match cancelled {
            TestRunEvent::Finished {
                test_id, status, ..
            } => {
                assert_eq!(test_id, started_id);
                assert_eq!(serde_json::to_value(status).unwrap(), "cancelled");
            }
            TestRunEvent::Started { .. } => panic!("unexpected second start"),
        }
        assert!(receiver.recv().await.is_none());
        server.abort();
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn pre_hook_failure_skips_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let Ok(Ok((mut stream, _))) =
                tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept()).await
            else {
                return false;
            };
            let mut request = vec![0; 4096];
            let _ = stream.read(&mut request).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
            true
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pre-hook-failure.http");
        std::fs::write(
            &file,
            format!("< {{% throw new Error('stop'); %}}\nGET http://{address}/health\n"),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--timeout",
            "1",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);
        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert!(!results.all_passed());
        assert!(
            results.all()[0]
                .error_message
                .as_deref()
                .unwrap()
                .contains("stop")
        );
        assert!(!server.await.unwrap());
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn pre_hook_variables_resolve_in_current_and_later_requests() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for _ in 0..2 {
                let Ok(Ok((mut stream, _))) =
                    tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
                        .await
                else {
                    return paths;
                };
                let mut request = vec![0; 4096];
                let size = stream.read(&mut request).await.unwrap();
                paths.push(
                    String::from_utf8_lossy(&request[..size])
                        .lines()
                        .next()
                        .unwrap()
                        .to_string(),
                );
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await
                    .unwrap();
            }
            paths
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pre-hook-variables.http");
        std::fs::write(
            &file,
            format!(
                "@path = /file\n\
                 < {{% client.global.set('path', '/hooked'); %}}\n\
                 GET http://{address}{{{{path}}}}\n\n\
                 ### second\n\
                 GET http://{address}{{{{path}}}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--timeout",
            "1",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert!(results.all_passed());
        assert_eq!(
            server.await.unwrap(),
            ["GET /hooked HTTP/1.1", "GET /hooked HTTP/1.1"]
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_local_variables_do_not_leak_to_later_requests() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) =
                tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
            let mut request = vec![0; 4096];
            let size = stream.read(&mut request).await.unwrap();
            let first_line = String::from_utf8_lossy(&request[..size])
                .lines()
                .next()
                .unwrap()
                .to_string();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            first_line
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("request-local-variables.http");
        std::fs::write(
            &file,
            format!(
                "< {{% client.variables.set('path', '/local'); %}}\n\
                 GET http://{address}{{{{path}}}}\n\
                 ### second\n\
                 GET http://{address}{{{{path}}}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--timeout",
            "1",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert_eq!(results.all()[0].status, crate::state::TestStatus::Pass);
        assert_eq!(results.all()[1].status, crate::state::TestStatus::Fail);
        assert!(
            results.all()[1]
                .error_message
                .as_deref()
                .unwrap()
                .contains("{{path}}")
        );
        assert_eq!(server.await.unwrap(), "GET /local HTTP/1.1");
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn http_response_hook_exposes_response_and_updates_later_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let size = stream.read(&mut request).await.unwrap();
                paths.push(
                    String::from_utf8_lossy(&request[..size])
                        .lines()
                        .next()
                        .unwrap()
                        .to_string(),
                );
                let response = if index == 0 {
                    b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"next\":\"after\"}"
                        .as_slice()
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                stream.write_all(response).await.unwrap();
            }
            paths
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("response-hook.http");
        std::fs::write(
            &file,
            format!(
                "GET http://{address}/first\n\
                 > {{% client.global.set('next', 'wrong'); %}}\n\
                 > {{% client.global.set('next', response.status === 201 && response.headers['content-type'] === 'application/json' ? response.body.next : 'wrong'); %}}\n\
                 ### second\n\
                 GET http://{address}/{{{{next}}}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--timeout",
            "1",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert!(results.all_passed());
        assert_eq!(
            server.await.unwrap(),
            ["GET /first HTTP/1.1", "GET /after HTTP/1.1"]
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn response_tests_are_recorded_on_their_request_and_fail_the_cli_result() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                )
                .await
                .unwrap();
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("response-tests.http");
        std::fs::write(
            &file,
            format!(
                "GET http://{address}/tested\n\
                 > {{% client.test('created response', () => client.assert(response.status === 201)); \
                      client.test('rejected response', () => client.assert(response.status === 200, 'expected 200')); \
                      client.test('runs after handler', () => client.assert(client.global.get('handlerFinished') === true)); \
                      client.global.set('handlerFinished', true); %}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--timeout",
            "1",
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        server.await.unwrap();
        assert_eq!(results.total(), 1);
        assert_eq!(results.failed(), 1);
        assert!(!results.all_passed());
        let result = &results.all()[0];
        assert_eq!(result.status, crate::state::TestStatus::Fail);
        assert_eq!(result.assertions.len(), 3);
        assert_eq!(result.assertions[0].expression, "created response");
        assert!(result.assertions[0].passed);
        assert_eq!(result.assertions[1].expression, "rejected response");
        assert!(!result.assertions[1].passed);
        assert_eq!(
            result.assertions[1].message.as_deref(),
            Some("expected 200")
        );
        assert_eq!(result.assertions[2].expression, "runs after handler");
        assert!(result.assertions[2].passed);
        assert!(
            result
                .error_message
                .as_deref()
                .unwrap()
                .contains("rejected response")
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn response_hook_failure_does_not_stop_later_requests() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let size = stream.read(&mut request).await.unwrap();
                paths.push(
                    String::from_utf8_lossy(&request[..size])
                        .lines()
                        .next()
                        .unwrap()
                        .to_string(),
                );
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await
                    .unwrap();
            }
            paths
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("response-hook-failure.http");
        std::fs::write(
            &file,
            format!(
                "GET http://{address}/first\n\
                 > {{% throw new Error('response-stop'); %}}\n\
                 ### second\n\
                 GET http://{address}/second\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--timeout",
            "1",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert_eq!(results.all()[0].status, crate::state::TestStatus::Fail);
        assert!(
            results.all()[0]
                .error_message
                .as_deref()
                .unwrap()
                .contains("response-stop")
        );
        assert_eq!(results.all()[1].status, crate::state::TestStatus::Pass);
        assert_eq!(
            server.await.unwrap(),
            ["GET /first HTTP/1.1", "GET /second HTTP/1.1"]
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn dry_run_runs_pre_hook_but_skips_response_hook() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dry-run-hooks.http");
        std::fs::write(
            &file,
            format!(
                "< {{% client.global.set('path', '/prepared'); %}}\n\
                 GET http://{address}{{{{path}}}}\n\
                 > {{% throw new Error('response hooks must not run'); %}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--dry-run",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert!(results.all_passed());
        let listener = listener.into_std().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_files_run_each_request_in_source_order() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let size = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..size]);
                paths.push(request.lines().next().unwrap().to_string());
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await
                    .unwrap();
            }
            paths
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("requests.http");
        std::fs::write(
            &file,
            format!(
                "### first\nGET http://{address}/first\n\n### second\nGET http://{address}/second\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert!(results.all_passed());
        assert_eq!(
            server.await.unwrap(),
            ["GET /first HTTP/1.1", "GET /second HTTP/1.1"]
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn graphql_requests_use_http_and_report_response_assertions() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut request_bodies = Vec::new();
            for greeting in ["Hello Ada", "Hello Bob"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).await.unwrap();
                    request.push(byte[0]);
                    if request.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let content_length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                let mut body = vec![0; content_length];
                stream.read_exact(&mut body).await.unwrap();
                request_bodies.push(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
                let response_body = serde_json::json!({"data": {"greeting": greeting}}).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            request_bodies
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("graphql.http");
        let mut source =
            format!("GRAPHQL http://{address}/graphql\nContent-Type: application/json\n\n");
        source.push_str(
            "query Greeting($name: String!) {\n  greeting(name: $name)\n}\n\
             {\"name\":\"Ada\"}\n\
             > {% client.test(\"response\", () => { client.assert(response.body.data.greeting === \"Hello Ada\"); }); %}\n\
             ### mismatched response\n",
        );
        source.push_str(&format!(
            "GRAPHQL http://{address}/graphql\nContent-Type: application/json\n\n"
        ));
        source.push_str(
            "query Greeting($name: String!) {\n  greeting(name: $name)\n}\n\
             {\"name\":\"Bob\"}\n\
             > {% client.test(\"response\", () => { client.assert(response.body.data.greeting === \"Hello Ada\"); }); %}\n",
        );
        std::fs::write(&file, source).unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert!(!results.all_passed());
        assert!(results.all()[0].assertions[0].passed);
        assert!(!results.all()[1].assertions[0].passed);
        let requests = server.await.unwrap();
        assert_eq!(
            requests,
            [
                serde_json::json!({
                    "query": "query Greeting($name: String!) {\n  greeting(name: $name)\n}",
                    "variables": {"name": "Ada"}
                }),
                serde_json::json!({
                    "query": "query Greeting($name: String!) {\n  greeting(name: $name)\n}",
                    "variables": {"name": "Bob"}
                })
            ]
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn websocket_requests_preserve_message_order_and_run_response_tests() {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::{accept_async, tungstenite::Message};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(first, r#"{"message":"first"}"#);
            socket
                .send(Message::Text(r#"{"token":"from-server"}"#.into()))
                .await
                .unwrap();
            let second = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(second, r#"{"message":"from-server"}"#);
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("websocket.http");
        std::fs::write(
            &file,
            format!(
                "WEBSOCKET ws://{address}/events\n\n\
                 {{\"message\":\"first\"}}\n\
                 === wait-for-server\n\
                 {{\"message\":\"{{{{token}}}}\"}}\n\
                 > {{% client.global.set(\"token\", response.body.token); \
                 client.test(\"response\", () => {{ client.assert(response.body.token === \"from-server\"); }}); %}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        assert!(results.all_passed(), "{:?}", results.all()[0].error_message);
        assert_eq!(results.all()[0].assertions.len(), 1);
        assert!(results.all()[0].assertions[0].passed);
        server.await.unwrap();
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn websocket_wait_for_server_obeys_the_request_deadline() {
        use futures::StreamExt;
        use tokio_tungstenite::accept_async;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let _ = connected_tx.send(());
            let _ = socket.next().await;
            let _ = socket.next().await;
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("websocket-timeout.http");
        std::fs::write(
            &file,
            format!(
                "# @timeout 50 ms\n\
                 WEBSOCKET ws://{address}/events\n\n\
                 {{\"message\":\"first\"}}\n\
                 === wait-for-server\n\
                 {{\"message\":\"second\"}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), connected_rx)
                .await
                .unwrap()
                .is_ok()
        );
        assert!(!results.all_passed());
        assert!(
            results.all()[0]
                .error_message
                .as_deref()
                .unwrap()
                .contains("timed out")
        );
        server.abort();
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn cancelling_a_websocket_request_closes_its_connection() {
        use futures::StreamExt;
        use tokio_tungstenite::accept_async;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
        let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let _ = connected_tx.send(());
            let _ = socket.next().await;
            let _ = sent_tx.send(());
            let closed = matches!(socket.next().await, None | Some(Err(_)));
            let _ = closed_tx.send(closed);
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("websocket-cancel.http");
        std::fs::write(
            &file,
            format!(
                "# @timeout 20 s\n\
                 WEBSOCKET ws://{address}/events\n\n\
                 {{\"message\":\"first\"}}\n\
                 === wait-for-server\n\
                 {{\"message\":\"second\"}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let run =
            tokio::spawn(
                async move { run_tests_with_events(&cli, cli.get_run_args(), None).await },
            );

        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), connected_rx)
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), sent_rx)
                .await
                .unwrap()
                .is_ok()
        );
        run.abort();
        let _ = run.await;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), closed_rx)
                .await
                .unwrap()
                .unwrap()
        );
        server.abort();
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn websocket_response_assertion_failure_fails_the_request() {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::{accept_async, tungstenite::Message};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let _ = socket.next().await;
            socket
                .send(Message::Text(r#"{"ok":true}"#.into()))
                .await
                .unwrap();
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("websocket-assertion.http");
        std::fs::write(
            &file,
            format!(
                "WEBSOCKET ws://{address}/events\n\n\
                 {{\"message\":\"first\"}}\n\
                 === wait-for-server\n\
                 {{\"message\":\"second\"}}\n\
                 > {{% client.test(\"response\", () => {{ client.assert(response.body.ok === false); }}); %}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        assert!(!results.all_passed());
        assert!(!results.all()[0].assertions[0].passed);
        server.await.unwrap();
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_file_runner_loads_pre_request_and_response_scripts() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).await.unwrap();
                    request.push(byte[0]);
                    if request.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                requests.push(String::from_utf8_lossy(&request).to_ascii_lowercase());
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await
                    .unwrap();
            }
            requests
        });
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("scripts")).unwrap();
        std::fs::write(
            directory.path().join("scripts/pre-request.js"),
            r#"request.variables.set("path", "loaded-from-file"); client.global.headers.set("X-From-Script", "present"); client.global.headers.set("x-from-script", "updated");"#,
        )
        .unwrap();
        std::fs::write(
            directory.path().join("scripts/response.js"),
            r#"client.global.set("path", "from-response-file");"#,
        )
        .unwrap();
        let file = directory.path().join("requests.http");
        std::fs::write(
            &file,
            format!(
                "< scripts/pre-request.js GET http://{address}/{{{{path}}}}\n\n\
                 > scripts/response.js\n\n\
                 ### second\nGET http://{address}/{{{{path}}}}\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        assert!(results.all_passed(), "{:?}", results.all()[0].error_message);
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("get /loaded-from-file http/1.1"));
        assert!(requests[1].starts_with("get /from-response-file http/1.1"));
        assert!(
            requests
                .iter()
                .all(|request| request.contains("x-from-script: updated")
                    && !request.contains("x-from-script: present"))
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn failing_pre_request_script_marks_request_failed_without_sending_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        });
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("scripts")).unwrap();
        std::fs::write(
            directory.path().join("scripts/fail.js"),
            "throw new Error('stop before send');",
        )
        .unwrap();
        let file = directory.path().join("requests.http");
        std::fs::write(
            &file,
            format!("< scripts/fail.js\nGET http://{address}/must-not-send\n"),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        server.abort();
        let _ = server.await;
        assert!(!results.all_passed());
        assert!(
            results.all()[0]
                .error_message
                .as_deref()
                .unwrap()
                .contains("Pre-request hook failed")
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn handler_script_paths_cannot_escape_the_request_file_directory() {
        let directory = tempfile::tempdir().unwrap();
        let request_dir = directory.path().join("requests");
        std::fs::create_dir(&request_dir).unwrap();
        let outside_script = directory.path().join("outside.js");
        std::fs::write(&outside_script, "client.log('outside');").unwrap();
        let request_file = request_dir.join("requests.http");

        assert!(
            load_request_script(&request_file, "../outside.js")
                .unwrap_err()
                .to_string()
                .contains("must stay within")
        );
        assert!(
            load_request_script(&request_file, outside_script.to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("must stay within")
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside_script, request_dir.join("escape.js")).unwrap();
            assert!(
                load_request_script(&request_file, "escape.js")
                    .unwrap_err()
                    .to_string()
                    .contains("must stay within")
            );
        }
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_file_runner_applies_redirect_directives_and_writes_response_bytes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).await.unwrap();
                    request.push(byte[0]);
                    if request.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let request_line = request
                    .split(|byte| *byte == b'\n')
                    .next()
                    .map(|line| String::from_utf8_lossy(line).trim().to_string())
                    .unwrap();
                let response: &[u8] = if request_line.contains("/redirect ") {
                    b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 3\r\nConnection: close\r\n\r\nred"
                } else if request_line.contains("/final ") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfinal"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                stream.write_all(response).await.unwrap();
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("redirects.http");
        let followed_file = directory.path().join("followed.bin");
        let unredirected_file = directory.path().join("unredirected.bin");
        std::fs::write(
            &file,
            format!(
                "GET http://{address}/redirect\n\n\
                 >> followed.bin\n\n\
                 ### no redirect\n\
                 # @no-redirect\n\
                 GET http://{address}/redirect\n\n\
                 >>! unredirected.bin\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert!(
            results.all_passed(),
            "{:?}",
            results
                .all()
                .iter()
                .map(|result| (&result.name, &result.error_message))
                .collect::<Vec<_>>()
        );
        assert_eq!(std::fs::read(followed_file).unwrap(), b"final");
        assert_eq!(std::fs::read(unredirected_file).unwrap(), b"red");
        server.await.unwrap();
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_file_runner_keeps_cookies_run_local_and_honors_no_cookie_jar() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for index in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).await.unwrap();
                    request.push(byte[0]);
                    if request.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                requests.push(String::from_utf8_lossy(&request).to_ascii_lowercase());
                let response: &[u8] = if index == 0 {
                    b"HTTP/1.1 200 OK\r\nSet-Cookie: session=abc; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                stream.write_all(response).await.unwrap();
            }
            requests
        });
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("cookies.http");
        std::fs::write(
            &file,
            format!(
                "### set cookie\nGET http://{address}/set\n\n\
                 ### reuse cookie\nGET http://{address}/reuse\n\n\
                 ### opt out\n# @no-cookie-jar\nGET http://{address}/no-jar\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), None)
            .await
            .unwrap();

        assert!(results.all_passed());
        let requests = server.await.unwrap();
        assert!(requests[1].contains("cookie: session=abc"));
        assert!(!requests[2].contains("cookie:"));
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn malformed_request_file_fails_without_running_requests() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("invalid.http");
        std::fs::write(&file, "GET /users\n: invalid\n").unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 1);
        assert!(!results.all_passed());
        assert!(
            results.all()[0]
                .error_message
                .as_deref()
                .unwrap()
                .contains("Request-file parse error")
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_file_dry_run_does_not_send_requests() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dry-run.http");
        std::fs::write(&file, format!("GET http://{address}/health\n")).unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--dry-run",
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert!(results.all_passed());
        let listener = listener.into_std().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_files_are_discovered_when_running_a_directory() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let size = stream.read(&mut request).await.unwrap();
            let first_line = String::from_utf8_lossy(&request[..size])
                .lines()
                .next()
                .unwrap()
                .to_string();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            first_line
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("request.rest"),
            format!("GET http://{address}/health\n"),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            dir.path().to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 1);
        assert!(results.all_passed());
        assert_eq!(server.await.unwrap(), "GET /health HTTP/1.1");
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn request_file_continues_after_a_transport_failure() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let size = stream.read(&mut request).await.unwrap();
            let first_line = String::from_utf8_lossy(&request[..size])
                .lines()
                .next()
                .unwrap()
                .to_string();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            first_line
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("requests.rest");
        std::fs::write(
            &file,
            format!(
                "### unavailable\nGET http://127.0.0.1:1/fail\n\n### available\nGET http://{address}/ok\n"
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "grpctestify",
            "run",
            file.to_str().unwrap(),
            "--parallel",
            "1",
        ])
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);

        let (results, _) = run_tests_with_events(&cli, cli.get_run_args(), Some(sender))
            .await
            .unwrap();

        assert_eq!(results.total(), 2);
        assert!(!results.all_passed());
        assert!(results.all()[0].name.contains("unavailable"));
        assert!(results.all()[1].name.contains("available"));
        assert_eq!(server.await.unwrap(), "GET /ok HTTP/1.1");
    }

    #[test]
    fn request_call_input_interpolates_http_fields() {
        let file = Path::new("requests.http");
        let parsed = apif_request_file::parse(
            "POST {{base}}/users\nAuthorization: Bearer {{token}}\n\n{\"id\":\"{{id}}\"}\n",
        );
        let request = &parsed.requests[0];
        let variables = HashMap::from([
            (
                "base".to_string(),
                serde_json::json!("http://localhost:8080"),
            ),
            ("token".to_string(), serde_json::json!("secret")),
            ("id".to_string(), serde_json::json!(7)),
        ]);

        let input = request_call_input(file, request, &variables, 9, "grpc").unwrap();

        assert_eq!(input.endpoint, "http://localhost:8080/users");
        assert_eq!(
            input.headers,
            [("Authorization".into(), "Bearer secret".into())]
        );
        assert_eq!(input.http_raw_body.as_deref(), Some("{\"id\":\"7\"}"));
        assert_eq!(input.timeout, std::time::Duration::from_secs(9));
    }

    #[test]
    fn request_call_input_builds_graphql_json_with_interpolated_variables() {
        let request = apif_request_file::parse(
            "GRAPHQL https://example.test/graphql\n\
             \n\
             query Greeting($name: String!) {\n\
               greeting(name: $name)\n\
             }\n\
             {\"name\":\"{{name}}\"}\n",
        )
        .requests
        .remove(0);
        let variables = HashMap::from([("name".to_string(), serde_json::json!("Ada"))]);

        let input = request_call_input(Path::new("requests.http"), &request, &variables, 9, "grpc")
            .unwrap();

        assert_eq!(input.endpoint, "https://example.test/graphql");
        assert_eq!(
            input.protocol,
            crate::application::call::CallProtocol::Http {
                method: "POST".to_string()
            }
        );
        assert_eq!(
            input.headers,
            [("Content-Type".to_string(), "application/json".to_string())]
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(input.http_raw_body.as_deref().unwrap())
                .unwrap(),
            serde_json::json!({
                "query": "query Greeting($name: String!) {\ngreeting(name: $name)\n}",
                "variables": {"name": "Ada"}
            })
        );
    }

    #[test]
    fn request_call_input_rejects_malformed_graphql_variables_json() {
        let request = apif_request_file::parse(
            "GRAPHQL https://example.test/graphql\n\n\
             query Greeting {\n  greeting\n}\n\
             {\"name\": }\n",
        )
        .requests
        .remove(0);

        let error = request_call_input(
            Path::new("requests.http"),
            &request,
            &HashMap::new(),
            9,
            "grpc",
        )
        .unwrap_err();

        assert!(error.to_string().contains("invalid GraphQL variables JSON"));
    }

    #[cfg(not(miri))]
    #[test]
    fn request_file_binary_body_accepts_non_utf8_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("requests.http");
        let body_path = directory.path().join("payload.bin");
        std::fs::write(&body_path, [0x00, 0x80, 0xff, 0x41]).unwrap();
        let request = apif_request_file::parse("POST https://example.test\n\n< payload.bin\n")
            .requests
            .remove(0);

        let input = request_call_input(&file, &request, &HashMap::new(), 9, "grpc");

        let input = input.expect("binary file body should not require UTF-8");
        assert_eq!(
            input.http_raw_body_bytes.as_deref(),
            Some([0x00, 0x80, 0xff, 0x41].as_slice())
        );
    }

    #[test]
    fn form_body_encodes_components_and_preserves_existing_escapes() {
        let request = apif_request_file::parse(
            "POST https://example.test\n\
             Content-Type: application/x-www-form-urlencoded\n\n\
             key1 = value 1 & key2=value@#$%40\n",
        )
        .requests
        .remove(0);

        let input = request_call_input(
            Path::new("requests.http"),
            &request,
            &HashMap::new(),
            9,
            "grpc",
        )
        .unwrap();

        assert_eq!(
            input.http_raw_body.as_deref(),
            Some("key1=value+1&key2=value%40%23%24%40")
        );
    }

    #[test]
    fn no_auto_encoding_preserves_form_body_text() {
        let request = apif_request_file::parse(
            "# @no-auto-encoding\n\
             POST https://example.test\n\
             Content-Type: application/x-www-form-urlencoded\n\n\
             key=value+plus&other=value%26\n",
        )
        .requests
        .remove(0);
        let input = request_call_input(
            Path::new("requests.http"),
            &request,
            &HashMap::new(),
            9,
            "grpc",
        )
        .unwrap();

        assert_eq!(
            input.http_raw_body.as_deref(),
            Some("key=value+plus&other=value%26")
        );
    }

    #[test]
    fn request_target_encodes_query_components_by_default() {
        let request = apif_request_file::parse(
            "GET https://example.test/api\n  ?name=@#$somebody\n  &qwerty=%40%23%24\n",
        )
        .requests
        .remove(0);
        let input = request_call_input(
            Path::new("requests.http"),
            &request,
            &HashMap::new(),
            9,
            "grpc",
        )
        .unwrap();

        assert_eq!(
            input.endpoint,
            "https://example.test/api?name=%40%23%24somebody&qwerty=%40%23%24"
        );
    }

    #[test]
    fn no_auto_encoding_preserves_query_components() {
        let request = apif_request_file::parse(
            "# @no-auto-encoding\nGET https://example.test/api\n  ?name=@#$somebody\n  &qwerty=%40%23%24\n",
        )
        .requests
        .remove(0);
        let input = request_call_input(
            Path::new("requests.http"),
            &request,
            &HashMap::new(),
            9,
            "grpc",
        )
        .unwrap();

        assert_eq!(
            input.endpoint,
            "https://example.test/api?name=@#$somebody&qwerty=%40%23%24"
        );
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn multipart_file_parts_keep_the_declared_boundary_and_exact_bytes() {
        use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
        use std::sync::{Arc, Mutex};

        let directory = tempfile::tempdir().unwrap();
        let request_file = directory.path().join("requests.http");
        let payload = [0x00, 0x80, 0xff, 0x41];
        std::fs::write(directory.path().join("payload.bin"), payload).unwrap();
        let received = Arc::new(Mutex::new(None));
        let app = Router::new().route(
            "/upload",
            post({
                let received = received.clone();
                move |headers: HeaderMap, body: Bytes| {
                    let received = received.clone();
                    async move {
                        let content_type = headers
                            .get("content-type")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        *received.lock().unwrap() = Some((content_type, body.to_vec()));
                        "ok"
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let source = format!(
            "POST http://{address}/upload\n\
             Content-Type: multipart/form-data; boundary=chosen-boundary\n\n\
             --chosen-boundary\n\
             Content-Disposition: form-data; name=\"upload\"; filename=\"payload.bin\"\n\n\
             < payload.bin\n\
             --chosen-boundary--\n"
        );
        let request = apif_request_file::parse(&source).requests.remove(0);
        let input =
            request_call_input(&request_file, &request, &HashMap::new(), 9, "grpc").unwrap();
        let outcome = crate::application::call::execute_call(input).await;

        assert!(matches!(
            outcome,
            crate::application::call::CallOutcome::Http(_)
        ));
        let (content_type, body) = received.lock().unwrap().take().unwrap();
        assert_eq!(
            content_type,
            "multipart/form-data; boundary=chosen-boundary"
        );
        let mut expected = b"--chosen-boundary\n\
            Content-Disposition: form-data; name=\"upload\"; filename=\"payload.bin\"\n\n"
            .to_vec();
        expected.extend_from_slice(&payload);
        expected.extend_from_slice(b"\n--chosen-boundary--");
        assert_eq!(body, expected);
    }

    #[test]
    fn request_http_options_apply_directives_and_keep_cookie_state_run_local() {
        use std::{sync::Arc, time::Duration};

        let request = apif_request_file::parse(
            "# @no-redirect\n\
             # @no-cookie-jar\n\
             # @timeout 100 ms\n\
             # @connection-timeout 2 m\n\
             GET https://example.test HTTP/1.1\n",
        )
        .requests
        .remove(0);
        let jar = Arc::new(reqwest::cookie::Jar::default());

        let options = request_http_options(&request, Some(jar), Duration::from_secs(30)).unwrap();

        assert!(!options.follow_redirects);
        assert!(options.cookie_jar.is_none());
        assert_eq!(options.timeout, Duration::from_millis(100));
        assert_eq!(options.connect_timeout, Some(Duration::from_secs(120)));
        assert_eq!(
            options.version,
            Some(apif_http_transport::HttpVersion::Http11)
        );

        let request = apif_request_file::parse("GET https://example.test\n")
            .requests
            .remove(0);
        let options = request_http_options(
            &request,
            Some(std::sync::Arc::new(
                apif_http_transport::CookieJar::default(),
            )),
            Duration::from_secs(30),
        )
        .unwrap();
        assert!(options.follow_redirects);
        assert!(options.cookie_jar.is_some());
        assert_eq!(options.timeout, Duration::from_secs(30));
    }

    #[cfg(not(miri))]
    #[test]
    fn response_file_write_preserves_bytes_and_uses_unique_suffixes() {
        let directory = tempfile::tempdir().unwrap();
        let request_file = directory.path().join("requests.http");
        let path = directory.path().join("response.bin");
        let bytes = [0x00, 0x80, 0xff, 0x41];
        let request = apif_request_file::parse("GET https://example.test\n\n>> response.bin\n")
            .requests
            .remove(0);

        assert_eq!(
            response_file_target(&request_file, &request, &HashMap::new()).unwrap(),
            Some((path.clone(), false))
        );

        let first = write_response_file(&path, &bytes, false).unwrap();
        let second = write_response_file(&path, &bytes, false).unwrap();

        assert_eq!(first, path);
        assert_eq!(second, directory.path().join("response-1.bin"));
        assert_eq!(std::fs::read(first).unwrap(), bytes);
        assert_eq!(std::fs::read(second).unwrap(), bytes);
        write_response_file(&path, b"replacement", true).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"replacement");
    }

    #[test]
    fn dynamic_variables_are_resolved_once_per_request() {
        let file = Path::new("requests.http");
        let parsed = apif_request_file::parse(
            "POST https://example.test/{{$uuid}}\n\n\
             {\"id\":\"{{$uuid}}\",\"timestamp\":{{$timestamp}},\
             \"iso\":\"{{$isoTimestamp}}\",\"random\":{{$randomInt}}}\n",
        );
        let request = &parsed.requests[0];
        let before = apif_cfg_runtime::now_timestamp();

        let input = request_call_input(file, request, &HashMap::new(), 9, "grpc").unwrap();

        let after = apif_cfg_runtime::now_timestamp();
        let uuid = input
            .endpoint
            .strip_prefix("https://example.test/")
            .unwrap();
        let raw_body = input.http_raw_body.as_deref().unwrap();
        assert!(!raw_body.contains("{{"), "{raw_body}");
        let body: serde_json::Value = serde_json::from_str(raw_body).unwrap();
        assert_eq!(body["id"], uuid);
        assert!(uuid::Uuid::parse_str(uuid).is_ok());
        let timestamp = body["timestamp"].as_i64().unwrap();
        assert!((before..=after).contains(&timestamp));
        assert!(
            time::OffsetDateTime::parse(
                body["iso"].as_str().unwrap(),
                &time::format_description::well_known::Rfc3339
            )
            .is_ok()
        );
        assert!((0..=1000).contains(&body["random"].as_i64().unwrap()));
    }

    #[test]
    fn unknown_dynamic_variables_are_rejected() {
        let file = Path::new("requests.http");
        let request = apif_request_file::parse("GET https://example.test/{{$random.unknown}}\n")
            .requests
            .remove(0);

        let error = request_call_input(file, &request, &HashMap::new(), 9, "grpc").unwrap_err();

        assert!(error.to_string().contains("{{$random.unknown}}"));
    }

    #[test]
    fn unresolved_http_body_and_header_variables_are_rejected() {
        let file = Path::new("requests.http");
        let request = apif_request_file::parse(
            "POST https://example.test\nX-Token: {{MISSING_HEADER}}\n\n\
             {\"name\":\"{{MISSING_BODY}}\"}\n",
        )
        .requests
        .remove(0);

        let error = request_call_input(file, &request, &HashMap::new(), 9, "grpc").unwrap_err();

        assert!(error.to_string().contains("{{MISSING_HEADER}}"));
        assert!(error.to_string().contains("{{MISSING_BODY}}"));
    }

    #[test]
    fn parameterized_dynamic_variables_resolve_with_their_documented_ranges() {
        let file = Path::new("requests.http");
        let parsed = apif_request_file::parse(
            "POST https://example.test\n\n\
             {\"integer\":{{$random.integer(10, 20)}},\
             \"float\":{{$random.float(1.5, 2.5)}},\
             \"default_integer\":{{$random.integer}},\
             \"default_float\":{{$random.float}},\
             \"letters\":\"{{$random.alphabetic(8)}}\",\
             \"alphanumeric\":\"{{$random.alphanumeric(12)}}\",\
             \"hex\":\"{{$random.hexadecimal(10)}}\"}\n",
        );
        let request = &parsed.requests[0];

        let input = request_call_input(file, request, &HashMap::new(), 9, "grpc").unwrap();
        let body: serde_json::Value =
            serde_json::from_str(input.http_raw_body.as_deref().unwrap()).unwrap();

        assert!((10..20).contains(&body["integer"].as_i64().unwrap()));
        assert!((1.5..2.5).contains(&body["float"].as_f64().unwrap()));
        assert!((0..1000).contains(&body["default_integer"].as_i64().unwrap()));
        assert!((0.0..1000.0).contains(&body["default_float"].as_f64().unwrap()));
        assert_eq!(body["letters"].as_str().unwrap().len(), 8);
        assert!(
            body["letters"]
                .as_str()
                .unwrap()
                .chars()
                .all(|ch| ch.is_ascii_alphabetic())
        );
        assert_eq!(body["alphanumeric"].as_str().unwrap().len(), 12);
        assert!(
            body["alphanumeric"]
                .as_str()
                .unwrap()
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        );
        assert_eq!(body["hex"].as_str().unwrap().len(), 10);
        assert!(
            body["hex"]
                .as_str()
                .unwrap()
                .chars()
                .all(|ch| ch.is_ascii_hexdigit())
        );
    }

    #[test]
    fn faker_variables_and_seeded_locales_resolve() {
        let file = Path::new("requests.http");
        let parsed = apif_request_file::parse(
            "POST https://example.test\n\n\
             {\"address\":\"{{$random.address}}\",\
             \"email\":\"{{$random.email}}\",\
             \"name\":\"{{$random.name}}\",\
             \"localized\":\"{{$random.locale.name.fullName(\\\"fr\\\", 12)}}\",\
             \"localized_address\":\"{{$random.locale.address.fullAddress(\\\"fr\\\", 42)}}\",\
             \"localized_phone\":\"{{$random.locale.phoneNumber.cellPhone(\\\"fr\\\", 42)}}\",\
             \"enabled\":{{$random.bool}},\
             \"number\":{{$random.number}},\
             \"server\":\"{{$exampleServer}}\"}\n",
        );
        let request = &parsed.requests[0];

        let first = request_call_input(file, request, &HashMap::new(), 9, "grpc").unwrap();
        let second = request_call_input(file, request, &HashMap::new(), 9, "grpc").unwrap();
        let first: serde_json::Value =
            serde_json::from_str(first.http_raw_body.as_deref().unwrap()).unwrap();
        let second: serde_json::Value =
            serde_json::from_str(second.http_raw_body.as_deref().unwrap()).unwrap();

        assert!(!first["address"].as_str().unwrap().is_empty());
        assert!(first["email"].as_str().unwrap().contains('@'));
        assert!(!first["name"].as_str().unwrap().is_empty());
        assert_eq!(first["localized"], second["localized"]);
        assert_eq!(first["localized_address"], second["localized_address"]);
        assert_eq!(first["localized_phone"], second["localized_phone"]);
        assert!(first["enabled"].is_boolean());
        assert!(first["number"].is_number());
        assert_eq!(first["server"], "https://examples.http-client.intellij.net");
    }

    #[test]
    fn documented_faker_categories_resolve() {
        let names = [
            "$random.address",
            "$random.beer",
            "$random.bool",
            "$random.business",
            "$random.ChuckNorris.fact",
            "$random.code",
            "$random.color",
            "$random.commerce",
            "$random.company",
            "$random.crypto",
            "$random.educator",
            "$random.finance",
            "$random.hacker",
            "$random.idNumber",
            "$random.internet",
            "$random.lorem",
            "$random.name",
            "$random.number",
            "$random.phoneNumber",
            "$random.shakespeare",
            "$random.superhero",
            "$random.team",
            "$random.university",
        ];
        let placeholders = names
            .iter()
            .map(|name| format!("{{{{{name}}}}}"))
            .collect::<String>();

        let values = request_dynamic_variables(&[&placeholders]).unwrap();

        assert_eq!(values.len(), names.len());
        for name in names {
            assert!(!values[name].is_null(), "{name}");
        }
        assert!(values["$random.bool"].is_boolean());
        assert!(values["$random.number"].is_number());
    }

    #[test]
    fn invalid_dynamic_variable_arguments_are_rejected() {
        for placeholder in [
            "{{$random.integer(5, 5)}}",
            "{{$random.float(2, 1)}}",
            "{{$random.alphabetic(0)}}",
            "{{$random.locale.name.fullName(\"xx\", 12)}}",
        ] {
            let error = request_dynamic_variables(&[placeholder]).unwrap_err();
            assert!(!error.to_string().is_empty(), "{placeholder}");
        }
    }

    #[test]
    fn seeded_locale_fakers_are_deterministic_for_supported_locales() {
        let locales = [
            "en", "en_US", "fr", "fr_FR", "zh_TW", "zh_CN", "ar_SA", "ja_JP", "pt_BR", "pt_PT",
            "de_DE", "it_IT", "cy_GB", "nl_NL", "tr_TR", "fa_IR",
        ];
        let categories = [
            "name.fullName",
            "address.fullAddress",
            "phoneNumber.cellPhone",
        ];
        let placeholders = locales
            .iter()
            .flat_map(|locale| {
                categories.iter().map(move |category| {
                    format!("{{{{$random.locale.{category}(\\\"{locale}\\\", 12)}}}}")
                })
            })
            .collect::<Vec<_>>();
        let text = placeholders.join(" ");

        let first = request_dynamic_variables(&[&text]).unwrap();
        let second = request_dynamic_variables(&[&text]).unwrap();

        assert_eq!(first, second);
        assert_eq!(first.len(), locales.len() * categories.len());
    }

    #[test]
    fn request_call_input_resolves_process_variables_and_rejects_missing_ones() {
        let file = Path::new("requests.http");
        let value = std::env::var("PATH").unwrap();
        let parsed =
            apif_request_file::parse("GET https://example.test/\nX-Environment: {{$env.PATH}}\n");
        let request = &parsed.requests[0];

        let input = request_call_input(file, request, &HashMap::new(), 9, "grpc").unwrap();

        assert_eq!(input.headers, [("X-Environment".into(), value)]);
        let missing = apif_request_file::parse(
            "GET https://example.test/{{$env.GRPCTESTIFY_MISSING_REQUEST_ENV}}\n",
        )
        .requests
        .remove(0);
        assert!(
            request_call_input(file, &missing, &HashMap::new(), 9, "grpc")
                .unwrap_err()
                .to_string()
                .contains("{{$env.GRPCTESTIFY_MISSING_REQUEST_ENV}}")
        );
    }

    #[test]
    fn request_call_input_interpolates_grpc_message_and_rejects_missing_variables() {
        let file = Path::new("requests.http");
        let parsed = apif_request_file::parse(
            "GRPC {{host}}/example.Greeter/SayHello\n\n{\"name\":\"{{name}}\",\"count\":\"{{count}}\"}\n",
        );
        let request = &parsed.requests[0];
        let variables = HashMap::from([
            ("host".to_string(), serde_json::json!("127.0.0.1:50051")),
            ("name".to_string(), serde_json::json!("Ada")),
            ("count".to_string(), serde_json::json!(3)),
        ]);

        let input = request_call_input(file, request, &variables, 9, "grpc").unwrap();

        assert_eq!(input.endpoint, "example.Greeter/SayHello");
        assert_eq!(input.address.as_deref(), Some("127.0.0.1:50051"));
        assert_eq!(
            input.grpc_options.unwrap().messages,
            [serde_json::json!({"name": "Ada", "count": 3})]
        );

        let missing = apif_request_file::parse("GET {{unknown}}/users\n")
            .requests
            .remove(0);
        assert!(
            request_call_input(file, &missing, &HashMap::new(), 9, "grpc")
                .unwrap_err()
                .to_string()
                .contains("{{unknown}}")
        );
    }

    #[test]
    fn should_capture_exchange_explicit_flag_forces_it() {
        assert!(should_capture_exchange(true, false, false, false));
    }

    #[test]
    fn should_capture_exchange_default_paths_unchanged() {
        assert!(!should_capture_exchange(false, false, false, false));
        assert!(should_capture_exchange(false, true, false, false));
        assert!(!should_capture_exchange(false, false, true, false));
        assert!(should_capture_exchange(false, false, true, true));
    }

    #[test]
    fn report_output_path_single_format_keeps_exact_path() {
        let base = PathBuf::from("report.xml");
        assert_eq!(
            report_output_path(&base, crate::cli::LogFormat::JUnit, false),
            base
        );
    }

    #[test]
    fn report_output_path_multiple_formats_join_under_base() {
        let base = PathBuf::from("out");
        assert_eq!(
            report_output_path(&base, crate::cli::LogFormat::JUnit, true),
            base.join("junit.xml")
        );
        assert_eq!(
            report_output_path(&base, crate::cli::LogFormat::Html, true),
            base.join("html.html")
        );
        assert_eq!(
            report_output_path(&base, crate::cli::LogFormat::Allure, true),
            base.join("allure")
        );
    }

    #[test]
    fn retry_only_on_retryable_transport_status() {
        assert!(should_retry_message(
            "Validation failed:\n  - Failed to start gRPC stream: gRPC error code=14 message=connection refused"
        ));
        assert!(should_retry_message(
            "gRPC error: code=4 message=deadline exceeded"
        ));
    }

    #[test]
    fn no_retry_on_non_retryable_transport_status() {
        assert!(!should_retry_message(
            "gRPC error: code=5 message=not found"
        ));
        assert!(!should_retry_message(
            "gRPC error: code=3 message=invalid argument"
        ));
    }

    #[test]
    fn retry_result_requires_transport_kind() {
        let assertion = execution::TestExecutionResult::fail(
            "Validation failed:\n  - gRPC error code=14 message=unavailable".to_string(),
            None,
        );
        assert_eq!(
            assertion.failure_kind,
            Some(execution::FailureKind::Assertion)
        );
        assert!(!should_retry_result(&assertion));

        let transport = execution::TestExecutionResult::fail(
            "Validation failed:\n  - Failed to start gRPC stream: gRPC error code=14 message=unavailable".to_string(),
            None,
        )
        .with_failure_kind(execution::FailureKind::Transport);
        assert!(should_retry_result(&transport));

        let transport_terminal = execution::TestExecutionResult::fail(
            "gRPC error code=5 message=not found".to_string(),
            None,
        )
        .with_failure_kind(execution::FailureKind::Transport);
        assert!(!should_retry_result(&transport_terminal));

        assert!(!should_retry_result(&execution::TestExecutionResult::pass(
            None
        )));
    }

    #[test]
    fn an_http_answer_that_did_not_arrive_is_retried_like_unavailable() {
        let unreachable = execution::TestExecutionResult::fail(
            "Could not reach http://127.0.0.1:1/health: connection refused".to_string(),
            None,
        )
        .with_failure_kind(execution::FailureKind::Transport);
        assert!(should_retry_result(&unreachable));
    }

    fn with_assertion(
        result: execution::TestExecutionResult,
        expression: &str,
        passed: bool,
    ) -> execution::TestExecutionResult {
        let mut result = result;
        result.assertions.push(apif_state::AssertionRecord {
            line: 1,
            expression: expression.to_string(),
            passed,
            elapsed_ms: 0,
            message: None,
            endpoint: None,
            expected: None,
            actual: None,
            hint: None,
        });
        result
    }

    #[test]
    fn a_grpc_failure_is_not_retried_because_some_step_answered_503() {
        let chain = execution::TestExecutionResult::fail(
            "Validation failed:\n  - .status == \"SERVING\": got \"NOT_SERVING\"".to_string(),
            Some(3),
        )
        .with_http_status(503);
        assert!(
            !should_retry_result(&chain),
            "an assertion failure is settled, whatever status some other step carried"
        );
    }

    #[test]
    fn only_a_failed_status_assertion_makes_a_transient_answer_worth_dialling_again() {
        let expected = with_assertion(
            execution::TestExecutionResult::fail(
                "Validation failed:\n  - .error == \"slow down\"".to_string(),
                Some(3),
            )
            .with_http_status(429),
            "@status() == 429",
            true,
        );
        assert!(
            !should_retry_result(&expected),
            "the test asked for the 429 and failed on the body — retrying changes nothing"
        );

        let unexpected = with_assertion(
            execution::TestExecutionResult::fail(
                "Validation failed:\n  - @status() == 200: got 429".to_string(),
                Some(3),
            )
            .with_http_status(429),
            "@status() == 200",
            false,
        );
        assert!(should_retry_result(&unexpected));
    }

    #[test]
    fn an_http_5xx_or_429_that_failed_the_test_is_retried_but_a_4xx_is_not() {
        for status in [429u16, 502, 503, 504] {
            let overloaded = with_assertion(
                execution::TestExecutionResult::fail(
                    format!("Validation failed:\n  - @status() == 200: got {status}"),
                    Some(3),
                )
                .with_http_status(status),
                "@status() == 200",
                false,
            );
            assert!(should_retry_result(&overloaded), "{status}");
        }
        for status in [400u16, 404, 500, 200] {
            let settled = with_assertion(
                execution::TestExecutionResult::fail(
                    format!("Validation failed:\n  - @status() == 201: got {status}"),
                    Some(3),
                )
                .with_http_status(status),
                "@status() == 201",
                false,
            );
            assert!(!should_retry_result(&settled), "{status}");
        }
        let expected = execution::TestExecutionResult::pass(Some(3)).with_http_status(503);
        assert!(!should_retry_result(&expected));
    }

    #[test]
    fn a_body_check_that_failed_on_a_503_is_settled_not_retried() {
        let body_only = execution::TestExecutionResult::fail(
            "Validation failed:\n  - Response mismatch at line 7".to_string(),
            Some(3),
        )
        .with_http_status(503);
        assert!(
            !should_retry_result(&body_only),
            "only a status the test asked for and did not get is worth dialling again"
        );
    }

    #[test]
    fn assertion_failure_with_timeout_text_is_not_retried() {
        assert!(!should_retry_message(
            "Validation failed:\n  - Error mismatch at line 12:\n  - expected \"request timeout exceeded\", got \"ok\""
        ));
        assert!(!should_retry_message(
            "Validation failed:\n  - expected error message to contain 'network unavailable'"
        ));
        assert!(!should_retry_message(
            "Validation failed:\n  - expected {\"code\": 14} got {\"code\": 0}"
        ));
    }

    #[test]
    fn extract_test_meta_from_file_meta() {
        let mut doc = GctfDocument::new("test.gctf".to_string());
        let file_meta = crate::parser::ast::FileMeta {
            name: Some("suite name".to_string()),
            tags: vec!["smoke".to_string()],
            owner: Some("team-a".to_string()),
            summary: Some("test summary".to_string()),
            links: vec![],
        };
        doc.sections.push(Section {
            section_type: SectionType::Meta,
            content: SectionContent::Meta(file_meta),
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 1,
            end_line: 5,
            attributes: vec![],
            span: SectionSpan::default(),
        });

        let meta = extract_test_meta(&doc);
        assert_eq!(meta.name, Some("suite name".to_string()));
        assert_eq!(meta.tags, vec!["smoke".to_string()]);
        assert_eq!(meta.owner, Some("team-a".to_string()));
        assert_eq!(meta.summary, Some("test summary".to_string()));
    }

    #[test]
    fn extract_test_meta_fallback_tags_from_attributes() {
        let mut doc = GctfDocument::new("test.gctf".to_string());
        doc.sections.push(Section {
            section_type: SectionType::Request,
            content: SectionContent::Empty,
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 1,
            end_line: 2,
            attributes: vec![GctfAttribute::new("tag", "smoke,integration")],
            span: SectionSpan::default(),
        });

        let meta = extract_test_meta(&doc);
        assert_eq!(
            meta.tags,
            vec!["smoke".to_string(), "integration".to_string()]
        );
    }

    #[test]
    fn extract_test_meta_no_fallback_when_meta_has_tags() {
        let file_meta = crate::parser::ast::FileMeta {
            tags: vec!["smoke".to_string()],
            ..Default::default()
        };
        let mut doc = GctfDocument::new("test.gctf".to_string());
        doc.sections.push(Section {
            section_type: SectionType::Meta,
            content: SectionContent::Meta(file_meta),
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 1,
            end_line: 2,
            attributes: vec![],
            span: SectionSpan::default(),
        });
        doc.sections.push(Section {
            section_type: SectionType::Request,
            content: SectionContent::Empty,
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 3,
            end_line: 4,
            attributes: vec![GctfAttribute::new("tag", "integration")],
            span: SectionSpan::default(),
        });

        let meta = extract_test_meta(&doc);
        assert_eq!(meta.tags, vec!["smoke".to_string()]);
    }

    #[test]
    fn extract_test_meta_fallback_owner_from_attributes() {
        let mut doc = GctfDocument::new("test.gctf".to_string());
        doc.sections.push(Section {
            section_type: SectionType::Request,
            content: SectionContent::Empty,
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 1,
            end_line: 2,
            attributes: vec![GctfAttribute::new("owner", "team-b")],
            span: SectionSpan::default(),
        });

        let meta = extract_test_meta(&doc);
        assert_eq!(meta.owner, Some("team-b".to_string()));
    }

    #[test]
    fn extract_test_meta_fallback_summary_from_attributes() {
        let mut doc = GctfDocument::new("test.gctf".to_string());
        doc.sections.push(Section {
            section_type: SectionType::Request,
            content: SectionContent::Empty,
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 1,
            end_line: 2,
            attributes: vec![GctfAttribute::new("summary", "quick test")],
            span: SectionSpan::default(),
        });

        let meta = extract_test_meta(&doc);
        assert_eq!(meta.summary, Some("quick test".to_string()));
    }

    #[test]
    fn extract_test_meta_dedup_tags() {
        let mut doc = GctfDocument::new("test.gctf".to_string());
        doc.sections.push(Section {
            section_type: SectionType::Request,
            content: SectionContent::Empty,
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 1,
            end_line: 2,
            attributes: vec![GctfAttribute::new("tag", "smoke")],
            span: SectionSpan::default(),
        });
        doc.sections.push(Section {
            section_type: SectionType::Response,
            content: SectionContent::Empty,
            inline_options: Default::default(),
            raw_content: String::new(),
            start_line: 3,
            end_line: 4,
            attributes: vec![GctfAttribute::new("tag", "smoke")],
            span: SectionSpan::default(),
        });

        let meta = extract_test_meta(&doc);
        assert_eq!(meta.tags, vec!["smoke".to_string()]);
    }

    #[test]
    fn extract_test_meta_empty() {
        let doc = GctfDocument::new("test.gctf".to_string());
        let meta = extract_test_meta(&doc);
        assert!(meta.is_empty());
    }

    const TEMPLATE_GCTF: &str = "--- ENDPOINT ---\nsvc.Svc/Call\n\n--- REQUEST ---\n{ \"user\": \"{{users.user}}\" }\n\n--- RESPONSE ---\n{ \"role\": \"{{users.role}}\" }\n";

    #[test]
    fn per_row_failure_fails_the_suite_but_keeps_all_results() {
        let mut results = TestResults::new();
        results.add(TestResult::pass("t.gctf#[row=0 users.user=alice]", 0, None));
        results.add(TestResult::fail(
            "t.gctf#[row=1 users.user=bob]",
            "assertion failed".to_string(),
            0,
            None,
        ));
        assert_eq!(results.total(), 2);
        assert!(!results.all_passed());
    }

    #[test]
    fn expand_rejects_write_with_data() {
        let items = expand_templates_over_data(
            vec![PathBuf::from("t.gctf")],
            Path::new("users.csv"),
            None,
            true,
        );
        assert_eq!(items.len(), 1);
        match &items[0] {
            WorkItem::Error { message, .. } => assert!(message.contains("--write")),
            _ => panic!("expected --write rejection"),
        }
    }

    #[test]
    fn expand_over_csv_yields_one_item_per_row() {
        let doc = parser::parse_gctf_from_str(TEMPLATE_GCTF, "template.gctf").unwrap();
        let rows = vec![
            HashMap::from([
                ("users.user".into(), serde_json::json!("alice")),
                ("users.role".into(), serde_json::json!("admin")),
            ]),
            HashMap::from([
                ("users.user".into(), serde_json::json!("bob")),
                ("users.role".into(), serde_json::json!("guest")),
            ]),
        ];
        let items = expand_template_document(Path::new("template.gctf"), doc, &rows);
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|it| matches!(it, WorkItem::Row { .. })));

        let names: Vec<String> = items.iter().map(WorkItem::display_name).collect();
        assert_ne!(names[0], names[1], "row identities must be distinct");
        assert!(names.iter().any(|n| n.contains("users.user=alice")));
        assert!(names.iter().any(|n| n.contains("users.user=bob")));

        let alice = items
            .iter()
            .find_map(|it| match it {
                WorkItem::Row { vars, name, .. } if name.contains("users.user=alice") => Some(vars),
                _ => None,
            })
            .expect("alice row");
        assert_eq!(
            alice.get("users.role"),
            Some(&serde_json::json!("admin".to_string()))
        );
    }

    #[test]
    fn expand_empty_source_is_a_failure() {
        let items =
            empty_template_source(vec![PathBuf::from("template.gctf")], Path::new("users.csv"));
        assert_eq!(items.len(), 1);
        match &items[0] {
            WorkItem::Error { message, .. } => assert!(message.contains("zero rows")),
            _ => panic!("expected zero-row failure"),
        }
    }

    #[test]
    fn expand_dataset_files_passes_through_files_without_a_dataset_section() {
        let doc = parser::parse_gctf_from_str(TEMPLATE_GCTF, "plain.gctf").unwrap();
        assert!(expand_dataset_document(Path::new("plain.gctf"), doc, false).is_none());
    }

    #[test]
    fn expand_dataset_files_rejects_zero_rows() {
        let content = "--- ENDPOINT ---\nsvc.Svc/Call\n\n--- DATASET ---\n[]\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n";
        let doc = parser::parse_gctf_from_str(content, "template.gctf").unwrap();
        let items = expand_dataset_document(Path::new("template.gctf"), doc, false).unwrap();
        assert_eq!(items.len(), 1);
        match &items[0] {
            WorkItem::Error { message, .. } => assert!(message.contains("zero rows")),
            _ => panic!("expected zero-rows rejection"),
        }
    }

    #[test]
    fn expand_rejects_bad_data_format() {
        let items = expand_templates_over_data(
            vec![PathBuf::from("t.gctf")],
            Path::new("users.dat"),
            Some("xlsx"),
            false,
        );
        assert_eq!(items.len(), 1);
        match &items[0] {
            WorkItem::Error { message, .. } => assert!(message.contains("invalid --data-format")),
            _ => panic!("expected format rejection"),
        }
    }

    #[test]
    fn a_directory_of_http_tests_has_fixtures_too() {
        let files = vec![
            PathBuf::from("api/_setup.httf"),
            PathBuf::from("api/list.httf"),
            PathBuf::from("api/_teardown.httf"),
        ];
        let (tests, fixtures) = partition_fixtures(files);

        assert_eq!(tests, vec![PathBuf::from("api/list.httf")]);
        let fx = &fixtures[&PathBuf::from("api")];
        assert_eq!(fx.setup, Some(PathBuf::from("api/_setup.httf")));
        assert_eq!(fx.teardown, Some(PathBuf::from("api/_teardown.httf")));
    }

    #[test]
    fn only_a_test_file_can_be_a_fixture() {
        assert_eq!(
            fixture_role(Path::new("d/_setup.gctf")),
            Some(FixtureRole::Setup)
        );
        assert_eq!(
            fixture_role(Path::new("d/_setup.httf")),
            Some(FixtureRole::Setup)
        );
        assert_eq!(
            fixture_role(Path::new("d/_teardown.httf")),
            Some(FixtureRole::Teardown)
        );
        assert_eq!(fixture_role(Path::new("d/_setup.md")), None);
        assert_eq!(fixture_role(Path::new("d/_setup")), None);
        assert_eq!(fixture_role(Path::new("d/setup.httf")), None);
    }

    #[test]
    fn partition_fixtures_excludes_and_groups_by_dir() {
        let files = vec![
            PathBuf::from("suite/a.gctf"),
            PathBuf::from("suite/_setup.gctf"),
            PathBuf::from("suite/_teardown.gctf"),
            PathBuf::from("suite/b.gctf"),
            PathBuf::from("suite/nested/c.gctf"),
            PathBuf::from("suite/nested/_setup.gctf"),
        ];
        let (tests, fixtures) = partition_fixtures(files);

        assert_eq!(
            tests,
            vec![
                PathBuf::from("suite/a.gctf"),
                PathBuf::from("suite/b.gctf"),
                PathBuf::from("suite/nested/c.gctf"),
            ]
        );
        assert!(!tests.iter().any(|t| t.to_string_lossy().contains("_setup")));
        assert!(
            !tests
                .iter()
                .any(|t| t.to_string_lossy().contains("_teardown"))
        );

        let suite = fixtures.get(Path::new("suite")).expect("suite fixtures");
        assert_eq!(suite.setup, Some(PathBuf::from("suite/_setup.gctf")));
        assert_eq!(suite.teardown, Some(PathBuf::from("suite/_teardown.gctf")));

        let nested = fixtures
            .get(Path::new("suite/nested"))
            .expect("nested fixtures");
        assert_eq!(
            nested.setup,
            Some(PathBuf::from("suite/nested/_setup.gctf"))
        );
        assert_eq!(nested.teardown, None);
    }

    #[test]
    fn partition_fixtures_no_fixtures_is_passthrough() {
        let files = vec![PathBuf::from("a.gctf"), PathBuf::from("dir/b.gctf")];
        let (tests, fixtures) = partition_fixtures(files.clone());
        assert_eq!(tests, files);
        assert!(fixtures.is_empty());
    }

    #[test]
    fn work_item_dir_resolves_parent() {
        assert_eq!(
            work_item_dir(&WorkItem::File(PathBuf::from("suite/a.gctf"))),
            Some(PathBuf::from("suite"))
        );
        let err = WorkItem::Error {
            name: "x".to_string(),
            message: "boom".to_string(),
        };
        assert_eq!(work_item_dir(&err), None);
    }

    #[test]
    fn setup_failure_skips_only_dependent_dir_tests() {
        let mut failed = HashMap::new();
        failed.insert(PathBuf::from("suite"), "_setup.httf".to_string());

        assert_eq!(
            item_skipped_by_setup(Some(Path::new("suite")), &failed),
            Some("_setup.httf")
        );
        assert_eq!(
            item_skipped_by_setup(Some(Path::new("other")), &failed),
            None
        );
        assert_eq!(item_skipped_by_setup(None, &failed), None);
    }

    #[test]
    fn parse_run_data_flags() {
        use clap::Parser;
        let cli = crate::cli::Cli::parse_from([
            "grpctestify",
            "run",
            "tests/",
            "--data",
            "rows.csv",
            "--data-format",
            "csv",
        ]);
        let args = cli.get_run_args();
        assert_eq!(args.data, Some(PathBuf::from("rows.csv")));
        assert_eq!(args.data_format.as_deref(), Some("csv"));
    }
}
