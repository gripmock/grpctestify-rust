use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;
use tokio::sync::mpsc;

use crate::{
    commands::fmt::format_gctf_content,
    execution::{ExecutionPlan, TestExecutionResult, TestRunner, Workflow, WorkflowEvent},
    parser::{self, ErrorSeverity, SectionContent, ValidationError},
    report::{
        AstOverview, CheckReport, CheckSummary, Diagnostic, DiagnosticSeverity, DocumentStructure,
        InspectReport, SectionInfo,
    },
};

pub(crate) mod batch;

#[derive(Debug, Clone, Serialize)]
pub struct Explanation {
    pub documents: Vec<ExecutionPlan>,
    pub runtime: Vec<Vec<RuntimeOption>>,
    pub sections: Vec<SectionSpan>,
    pub mermaid: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeOption {
    pub key: String,
    pub value: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SectionSpan {
    pub section: String,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
}

pub struct TestRunInput {
    pub source: String,
    pub file_name: String,
    pub address: Option<String>,
    pub timeout: Duration,
    pub target_policy: Option<crate::application::target_policy::TargetPolicy>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum TestRunEvent {
    Started {
        #[serde(rename = "testId")]
        test_id: String,
        #[serde(rename = "sourceUri")]
        source_uri: String,
        label: String,
        index: usize,
        total: usize,
    },
    Finished {
        #[serde(rename = "testId")]
        test_id: String,
        #[serde(rename = "sourceUri")]
        source_uri: String,
        label: String,
        status: TestRunStatus,
        #[serde(rename = "durationMs")]
        duration_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TestRunStatus {
    Passed,
    Failed,
    Skipped,
    Cancelled,
}

pub type TestRunEventSender = mpsc::Sender<TestRunEvent>;

#[derive(Debug)]
pub enum BatchTestRunEvent {
    Planned {
        total: usize,
        test_total: usize,
        environment: crate::report::console::EnvironmentInfo,
        target_address: String,
    },
    Started {
        test_name: String,
        lifecycle: Option<TestRunEvent>,
    },
    Finished {
        test_name: String,
        result: Box<crate::state::TestResult>,
    },
    Lifecycle(TestRunEvent),
}

pub type BatchTestRunEventSender = mpsc::Sender<BatchTestRunEvent>;

pub struct BatchTestRunInput {
    pub selected_paths: Vec<PathBuf>,
    pub options: BatchTestRunOptions,
    pub events: Option<BatchTestRunEventSender>,
}

#[derive(Default)]
pub struct BatchTestRunOptions {
    pub dry_run: bool,
    pub coverage: bool,
    pub stream: bool,
    pub verbose: bool,
    pub exclude: Vec<String>,
    pub tags: Vec<String>,
    pub skip_tags: Vec<String>,
    pub sort: Option<String>,
    pub data: Option<PathBuf>,
    pub data_format: Option<String>,
    pub only_changed: bool,
    pub since: Option<String>,
    pub protocol: Option<String>,
    pub env_file: Option<PathBuf>,
    pub private_env_file: Option<PathBuf>,
    pub env: Option<String>,
    pub variables: Vec<String>,
    pub private_variables: Vec<String>,
    pub timeout_seconds: Option<u64>,
    pub parallel_jobs: Option<usize>,
    pub retries: Option<u32>,
    pub retry_delay_seconds: Option<f64>,
    pub no_retry: bool,
    pub no_assert: bool,
    pub write: bool,
    pub capture_exchange: bool,
    pub failure_bundle_dir: Option<PathBuf>,
    pub failure_bundle_redact: Vec<String>,
}

pub struct BatchTestRunOutput {
    pub results: crate::state::TestResults,
    pub coverage: Option<crate::report::coverage::CoverageReport>,
}

fn batch_cli(selected_paths: Vec<PathBuf>, options: BatchTestRunOptions) -> crate::cli::Cli {
    let coverage_format = if options.coverage { "json" } else { "text" };
    crate::cli::Cli {
        command: None,
        run_args: crate::cli::args::RunArgs {
            test_paths: selected_paths,
            exclude: options.exclude,
            tags: options.tags,
            skip_tags: options.skip_tags,
            sort: options.sort.unwrap_or_else(|| "path".to_string()),
            data: options.data,
            data_format: options.data_format,
            only_changed: options.only_changed,
            since: options.since.unwrap_or_else(|| "HEAD".to_string()),
            protocol: options.protocol.unwrap_or_else(|| "grpc".to_string()),
            env_file: options.env_file,
            private_env_file: options.private_env_file,
            env: options.env,
            variables: options.variables,
            private_variables: options.private_variables,
            parallel: options
                .parallel_jobs
                .map_or_else(|| "auto".to_string(), |jobs| jobs.to_string()),
            timeout: options.timeout_seconds.unwrap_or(30),
            retry: options.retries.unwrap_or(0),
            retry_delay: options.retry_delay_seconds.unwrap_or(1.0),
            no_retry: options.no_retry,
            no_assert: options.no_assert,
            mutation: false,
            write: options.write,
            dry_run: options.dry_run,
            log_format: None,
            log_output: None,
            stream: options.stream,
            progress: "auto".to_string(),
            coverage: options.coverage,
            coverage_format: coverage_format.to_string(),
            capture_exchange: options.capture_exchange,
            failure_bundle_dir: options.failure_bundle_dir,
            failure_bundle_redact: options.failure_bundle_redact,
        },
        verbose: options.verbose,
        optimize: String::new(),
        completion: None,
    }
}

pub async fn run_tests(input: BatchTestRunInput) -> Result<BatchTestRunOutput> {
    let cli = batch_cli(input.selected_paths, input.options);
    let (lifecycle_tx, mut lifecycle_rx) = mpsc::channel(32);
    let batch_tx = input.events.unwrap_or_else(|| mpsc::channel(32).0);
    let lifecycle_batch_tx = batch_tx.clone();
    let lifecycle_forwarder = tokio::spawn(async move {
        while let Some(event) = lifecycle_rx.recv().await {
            if matches!(event, TestRunEvent::Started { .. }) {
                continue;
            }
            if lifecycle_batch_tx
                .send(BatchTestRunEvent::Lifecycle(event))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let result =
        batch::run_batch_with_events(&cli, cli.get_run_args(), Some(lifecycle_tx), Some(batch_tx))
            .await;
    lifecycle_forwarder.await?;
    let (results, coverage, _) = result?;
    Ok(BatchTestRunOutput { results, coverage })
}

pub fn validate_test(source: &str, file_name: &str) -> Result<Vec<ValidationError>> {
    let document = parser::parse_gctf_from_str(source, file_name)?;
    Ok(parser::validate_document_chain_diagnostics(&document))
}

pub fn format_test(source: &str, file_name: &str) -> Result<String> {
    format_gctf_content(source, file_name)
}

pub fn check_content(source: &str, file_name: &str) -> Result<CheckReport> {
    let document = parser::parse_gctf_from_str(source, file_name)?;
    let mut diagnostics = Vec::new();

    for error in parser::validate_document_chain_diagnostics(&document) {
        diagnostics.push(validation_diagnostic(file_name, error));
    }
    diagnostics.extend(analysis_diagnostics(file_name, &document).0);
    diagnostics.extend(check_lint_diagnostics(source, file_name, &document));
    diagnostics.extend(suite_diagnostics(&document));
    diagnostics.sort_by(|left, right| {
        (
            left.file.as_str(),
            left.range.start.line,
            left.code.as_str(),
            left.message.as_str(),
        )
            .cmp(&(
                right.file.as_str(),
                right.range.start.line,
                right.code.as_str(),
                right.message.as_str(),
            ))
    });
    let files_with_errors = usize::from(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error),
    );

    let structure = document
        .iter_chain()
        .enumerate()
        .map(|(index, step)| DocumentStructure {
            file: file_name.to_string(),
            document_index: index + 1,
            sections: step
                .sections
                .iter()
                .map(|section| section.section_type.as_str().to_string())
                .collect(),
        })
        .collect();

    let summary = CheckSummary {
        total_files: 1,
        files_with_errors,
        total_errors: diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
            .count(),
        total_warnings: diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == DiagnosticSeverity::Warning)
            .count(),
    };

    Ok(CheckReport {
        diagnostics,
        summary,
        structure,
    })
}

pub fn inspect_content(source: &str, file_name: &str) -> Result<InspectReport> {
    let started = std::time::Instant::now();
    let document = parser::parse_gctf_from_str(source, file_name)?;
    let parse_time_ms = started.elapsed().as_secs_f64() * 1000.0;
    let validation_started = std::time::Instant::now();
    let checked = check_content(source, file_name)?;
    let validation_time_ms = validation_started.elapsed().as_secs_f64() * 1000.0;

    let sections = document
        .iter_chain()
        .flat_map(|step| step.sections.iter())
        .map(|section| {
            let (content_kind, message_count) = match &section.content {
                SectionContent::Single(_) => ("single", None),
                SectionContent::Json(_) => ("json", None),
                SectionContent::JsonLines(values) => ("json-lines", Some(values.len())),
                SectionContent::KeyValues(values) => ("key-values", Some(values.len())),
                SectionContent::Assertions(values) => ("assertions", Some(values.len())),
                SectionContent::Extract(values) => ("extract", Some(values.len())),
                SectionContent::Meta(_) => ("meta", None),
                SectionContent::Rows(values) => ("rows", Some(values.len())),
                SectionContent::Empty => ("empty", None),
            };
            SectionInfo {
                section_type: section.section_type.as_str().to_string(),
                start_line: section.start_line,
                end_line: section.end_line,
                content_kind: content_kind.to_string(),
                message_count,
            }
        })
        .collect();
    let plan = ExecutionPlan::from_document(&document);
    let effective_runtime = crate::execution::runner_helpers::resolve_effective_runtime_options(
        &document,
        crate::execution::runner_helpers::CliRuntimeDefaults {
            timeout_seconds: 30,
            retry: 0,
            retry_delay_seconds: 1.0,
            no_retry: false,
        },
    )
    .ok()
    .and_then(|runtime| serde_json::to_value(runtime).ok());

    let (semantic_diagnostics, optimization_hints) = analysis_diagnostics(file_name, &document);
    Ok(InspectReport {
        file: file_name.to_string(),
        parse_time_ms,
        validation_time_ms,
        ast: AstOverview { sections },
        diagnostics: checked.diagnostics,
        semantic_diagnostics,
        optimization_hints,
        inferred_rpc_mode: Some(plan.summary.rpc_mode_name),
        effective_runtime,
        bench_resolved: crate::commands::bench::resolved_options(&document),
    })
}

fn analysis_diagnostics(
    file_name: &str,
    document: &parser::GctfDocument,
) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let mut semantic_diagnostics = Vec::new();
    let mut optimization_hints = Vec::new();
    for step in document.iter_chain() {
        let workflow = Workflow::from_document_with_analysis(&step.detached());
        for event in workflow.semantic_analysis() {
            if let WorkflowEvent::SemanticAnalysis {
                type_mismatches,
                unknown_plugins,
            } = event
            {
                for error in type_mismatches.iter().chain(unknown_plugins) {
                    semantic_diagnostics.push(
                        Diagnostic::error(file_name, &error.rule_id, &error.message, error.line)
                            .with_hint(error.expression.as_deref().unwrap_or_default()),
                    );
                }
            }
        }
        for event in workflow.optimization_hints() {
            if let WorkflowEvent::OptimizationFound { hints } = event {
                optimization_hints.extend(hints.iter().map(|hint| {
                    Diagnostic::hint(
                        file_name,
                        &hint.rule_id,
                        &format!("Safe rewrite available: {} -> {}", hint.before, hint.after),
                        hint.line,
                    )
                }));
            }
        }
    }
    (semantic_diagnostics, optimization_hints)
}

pub fn explain_content(source: &str, file_name: &str) -> Explanation {
    let document = match parser::parse_gctf_from_str(source, file_name) {
        Ok(document) => document,
        Err(error) => {
            return Explanation {
                documents: Vec::new(),
                runtime: Vec::new(),
                sections: Vec::new(),
                mermaid: String::new(),
                error: Some(error.to_string()),
            };
        }
    };

    Explanation {
        documents: document
            .iter_chain()
            .map(ExecutionPlan::from_document)
            .collect(),
        runtime: document.iter_chain().map(runtime_options).collect(),
        sections: section_spans(&document),
        mermaid: crate::commands::explain::mermaid_sequence(&document),
        error: None,
    }
}

fn validation_diagnostic(file_name: &str, error: ValidationError) -> Diagnostic {
    let line = error.line.unwrap_or(0) + 1;
    match error.severity {
        ErrorSeverity::Error => {
            Diagnostic::error(file_name, "VALIDATION_ERROR", &error.message, line)
        }
        ErrorSeverity::Warning => {
            Diagnostic::warning(file_name, "VALIDATION_WARNING", &error.message, line)
        }
        ErrorSeverity::Info => Diagnostic::info(file_name, "VALIDATION_INFO", &error.message, line),
    }
}

fn suite_diagnostics(document: &parser::GctfDocument) -> Vec<Diagnostic> {
    let steps: Vec<_> = document.iter_chain().collect();
    let grpc_steps = steps
        .iter()
        .filter(|step| step.transport() == parser::ast::Transport::Grpc)
        .count();
    let error_steps = steps
        .iter()
        .filter(|step| {
            step.first_section(parser::ast::SectionType::Error)
                .is_some()
        })
        .count();
    let assert_steps = steps
        .iter()
        .filter(|step| {
            step.first_section(parser::ast::SectionType::Asserts)
                .is_some()
        })
        .count();
    let mut diagnostics = Vec::new();

    if grpc_steps > 0 && error_steps == 0 {
        diagnostics.push(
            Diagnostic::info(
                "<suite>",
                "NO_ERROR_CASE_COVERAGE",
                &format!(
                    "No test in this suite exercises an ERROR case (0/{grpc_steps} documents have an ERROR section)"
                ),
                1,
            )
            .with_hint(
                "Consider adding at least one test asserting a gRPC error status for the covered services",
            ),
        );
    }
    if !steps.is_empty() && assert_steps == 0 {
        diagnostics.push(
            Diagnostic::info(
                "<suite>",
                "NO_ASSERTS_COVERAGE",
                &format!(
                    "No test in this suite has an ASSERTS section (0/{} documents) — every test relies on exact RESPONSE/ERROR body matching",
                    steps.len()
                ),
                1,
            )
            .with_hint(
                "Exact-match RESPONSE/ERROR is a real check, but ASSERTS lets you check specific fields without pinning the whole payload",
            ),
        );
    }
    diagnostics
}

fn check_lint_diagnostics(
    source: &str,
    file_name: &str,
    document: &parser::GctfDocument,
) -> Vec<Diagnostic> {
    let mut diagnostics = common_check_lint_diagnostics(file_name, document);
    for diagnostic in crate::lsp::handlers::collect_insecure_tls_diagnostics(document, source) {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                "TLS_VERIFICATION_SKIPPED",
                &diagnostic.message,
                diagnostic.range.start.line as usize + 1,
            )
            .with_hint(
                "Name the CA with `ca_cert:` when the certificate is private, or drop `insecure: true` when it is not",
            ),
        );
    }
    for diagnostic in crate::lsp::handlers::collect_half_identity_diagnostics(document, source) {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                "TLS_CLIENT_IDENTITY_INCOMPLETE",
                &diagnostic.message,
                diagnostic.range.start.line as usize + 1,
            )
            .with_hint("Name both `client_cert:` and `client_key:`, or neither"),
        );
    }
    for diagnostic in
        crate::lsp::handlers::collect_wrong_family_plugin_diagnostics(source, file_name)
    {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                "PLUGIN_WRONG_FAMILY",
                &diagnostic.message,
                diagnostic.range.start.line as usize + 1,
            )
            .with_hint(
                "Assert on the answer this family carries, or move the check to a file of the other family",
            ),
        );
    }
    for diagnostic in
        crate::lsp::handlers::collect_unhonoured_attribute_diagnostics(source, file_name)
    {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                "ATTRIBUTE_NOT_HONOURED",
                &diagnostic.message,
                diagnostic.range.start.line as usize + 1,
            )
            .with_hint("Remove it, or write the repetition as separate documents"),
        );
    }
    for diagnostic in crate::lsp::handlers::collect_placeholder_diagnostics(source) {
        let hint = if diagnostic.message.contains("read as paths") {
            "Write the path itself — a certificate and a schema are read from the directory of the file that names them"
        } else if diagnostic.message.contains("{{dataset.") {
            "Compare the row's value with a RESPONSE section, which is substituted — or send it in REQUEST or REQUEST_HEADERS"
        } else {
            "Use $name for a value from EXTRACT, or move the placeholder into REQUEST, REQUEST_HEADERS, RESPONSE or ERROR"
        };
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                "UNSUBSTITUTED_PLACEHOLDER",
                &diagnostic.message,
                diagnostic.range.start.line as usize + 1,
            )
            .with_hint(hint),
        );
    }
    for diagnostic in crate::lsp::handlers::collect_group_race_diagnostics(document) {
        diagnostics.push(
            Diagnostic::error(
                file_name,
                "PARALLEL_RACE",
                &diagnostic.message,
                diagnostic.range.start.line as usize + 1,
            )
            .with_hint("Move the step out of the group, or bind the value before the group"),
        );
    }
    for step in document.iter_chain() {
        for section in &step.sections {
            if section.section_type == parser::ast::SectionType::Dataset
                && let SectionContent::Rows(rows) = &section.content
                && rows.len() > 50
            {
                diagnostics.push(Diagnostic::info(
                    file_name,
                    "LARGE_DATASET",
                    &format!(
                        "DATASET has {} rows — inline data works best for a handful of rows",
                        rows.len()
                    ),
                    section.start_line + 1,
                )
                .with_hint(
                    "Move large datasets to an external CSV/TSV/NDJSON file and use `run --data <file>` instead",
                ));
            }
        }
    }
    diagnostics
}

pub(crate) fn common_check_lint_diagnostics(
    file_name: &str,
    document: &parser::GctfDocument,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (line, message, hint) in crate::semantics::preamble_section_order(document) {
        diagnostics
            .push(Diagnostic::warning(file_name, "SECTION_ORDER", &message, line).with_hint(&hint));
    }
    for constant in crate::semantics::collect_constant_assertions(document) {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                &constant.rule_id,
                &constant.message,
                constant.line,
            )
            .with_hint(&format!(
                "Replace with a real check against the response, e.g. `.field {} \"expected_value\"`",
                if constant.always { "==" } else { "!=" }
            )),
        );
    }
    for duplicate in crate::semantics::collect_duplicate_assertions(document) {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                &duplicate.rule_id,
                &duplicate.message,
                duplicate.line,
            )
            .with_hint("Remove the duplicate or change it to check something else"),
        );
    }
    for redundant in crate::semantics::collect_redundant_response_assertions(document) {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                &redundant.rule_id,
                &redundant.message,
                redundant.line,
            )
            .with_hint("Remove this ASSERTS line, or move the field out of RESPONSE if you want ASSERTS to be its only check"),
        );
    }
    for unused in crate::semantics::collect_unused_variables(document) {
        diagnostics.push(
            Diagnostic::warning(
                file_name,
                "UNUSED_VARIABLE",
                &crate::semantics::unused_variable_message(&unused),
                unused.line + 1,
            )
            .with_hint("Remove the unused EXTRACT entry, or reference it via {{var_name}}"),
        );
    }
    for step in document.iter_chain() {
        for section in &step.sections {
            if section.section_type == parser::ast::SectionType::Asserts
                && let SectionContent::Assertions(assertions) = &section.content
                && assertions.is_empty()
            {
                diagnostics.push(
                    Diagnostic::warning(
                        file_name,
                        "EMPTY_ASSERTS",
                        "ASSERTS section has no assertions",
                        section.start_line + 1,
                    )
                    .with_hint("Add assertion expressions or remove the empty ASSERTS section"),
                );
            }
        }
    }
    diagnostics
}

fn runtime_options(document: &parser::GctfDocument) -> Vec<RuntimeOption> {
    use apif_execution::helpers::{
        CliRuntimeDefaults, RuntimeOptionSource, resolve_effective_runtime_options,
    };

    let Ok(effective) = resolve_effective_runtime_options(
        document,
        CliRuntimeDefaults {
            timeout_seconds: 30,
            retry: 0,
            retry_delay_seconds: 1.0,
            no_retry: false,
        },
    ) else {
        return Vec::new();
    };
    let source = |source| {
        match source {
            RuntimeOptionSource::SectionAttribute => "attribute",
            RuntimeOptionSource::FileOptions => "OPTIONS",
            RuntimeOptionSource::CliDefaults => "CLI default",
        }
        .to_string()
    };
    let mut options = vec![
        RuntimeOption {
            key: "timeout".into(),
            value: format!("{} s", effective.timeout_seconds.value),
            source: source(effective.timeout_seconds.source),
        },
        RuntimeOption {
            key: "retry".into(),
            value: effective.retry.value.to_string(),
            source: source(effective.retry.source),
        },
        RuntimeOption {
            key: "retry_delay".into(),
            value: format!("{} s", effective.retry_delay_seconds.value),
            source: source(effective.retry_delay_seconds.source),
        },
        RuntimeOption {
            key: "no_retry".into(),
            value: effective.no_retry.value.to_string(),
            source: source(effective.no_retry.source),
        },
        RuntimeOption {
            key: "compression".into(),
            value: effective.compression.value,
            source: source(effective.compression.source),
        },
    ];
    if document.transport() == parser::ast::Transport::Grpc {
        let protocol = document
            .get_options()
            .and_then(|options| options.get("protocol").cloned());
        options.push(RuntimeOption {
            key: "protocol".into(),
            value: protocol.clone().unwrap_or_else(|| "grpc".into()),
            source: if protocol.is_some() {
                "OPTIONS"
            } else {
                "CLI default"
            }
            .into(),
        });
    }
    options
}

fn section_spans(document: &parser::GctfDocument) -> Vec<SectionSpan> {
    document
        .iter_chain()
        .flat_map(|step| step.sections.iter())
        .map(|section| {
            let content = match &section.content {
                SectionContent::Single(_) => "single".to_string(),
                SectionContent::Json(_) => "json".to_string(),
                SectionContent::JsonLines(values) => format!("json lines · {}", values.len()),
                SectionContent::KeyValues(values) => format!("key-values · {}", values.len()),
                SectionContent::Assertions(values) => format!("assertions · {}", values.len()),
                SectionContent::Extract(values) => format!("extract · {}", values.len()),
                SectionContent::Meta(_) => "meta".to_string(),
                SectionContent::Rows(values) => format!("rows · {}", values.len()),
                SectionContent::Empty => "empty".to_string(),
            };
            SectionSpan {
                section: section.section_type.as_str().into(),
                start_line: section.start_line + 1,
                end_line: section.end_line.max(section.start_line + 1),
                content,
            }
        })
        .collect()
}

pub async fn run_test(input: TestRunInput) -> Result<TestExecutionResult> {
    let document = parser::parse_gctf_from_str(&input.source, &input.file_name)?;
    let runner = TestRunner::new(
        false,
        input.timeout.as_secs().max(1),
        false,
        false,
        false,
        None,
    );
    let runner = match input.target_policy {
        Some(policy) => runner.with_target_policy(policy),
        None => runner,
    };
    let runner = match input.address {
        Some(address) => runner.with_address_override(address),
        None => runner,
    };
    runner.run_test(&document).await
}

#[cfg(test)]
mod tests {
    use super::{BatchTestRunOptions, batch_cli};
    use std::path::PathBuf;

    #[test]
    fn batch_cli_preserves_typed_execution_options() {
        let cli = batch_cli(
            vec![PathBuf::from("selected.gctf")],
            BatchTestRunOptions {
                coverage: true,
                protocol: Some("connectrpc".to_string()),
                parallel_jobs: Some(3),
                timeout_seconds: Some(12),
                retries: Some(2),
                retry_delay_seconds: Some(0.25),
                ..Default::default()
            },
        );
        let args = cli.get_run_args();

        assert_eq!(args.test_paths, [PathBuf::from("selected.gctf")]);
        assert!(args.coverage);
        assert_eq!(args.coverage_format, "json");
        assert_eq!(args.protocol, "connectrpc");
        assert_eq!(args.parallel, "3");
        assert_eq!(args.timeout, 12);
        assert_eq!(args.retry, 2);
        assert_eq!(args.retry_delay, 0.25);
    }
}
