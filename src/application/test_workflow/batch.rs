use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{TestRunEvent, TestRunEventSender, TestRunStatus};
use anyhow::Result;
use futures::stream::StreamExt;
use std::sync::Arc;
use tracing::{info, warn};

use crate::cli::{Cli, args::RunArgs};
use crate::commands::run::{
    environment_address, run_fixture, run_request_file, should_capture_exchange,
};
use crate::{
    config, execution, parser, report,
    state::{TestResult, TestResults},
};

pub(crate) enum WorkItem {
    File(PathBuf),
    RequestFile {
        file: PathBuf,
        source: String,
        requests: Vec<apif_request_file::Request>,
        file_variables: Vec<apif_request_file::FileVariable>,
    },
    Row {
        doc: std::sync::Arc<crate::parser::ast::GctfDocument>,
        vars: HashMap<String, serde_json::Value>,
        name: String,
        row_index: usize,
    },
    Error {
        name: String,
        message: String,
    },
}

impl WorkItem {
    pub(crate) fn test_count(&self) -> usize {
        match self {
            Self::RequestFile { requests, .. } => requests.len(),
            _ => 1,
        }
    }

    pub(crate) fn display_name(&self) -> String {
        match self {
            Self::File(path) => path.to_string_lossy().to_string(),
            Self::RequestFile { file, .. } => file.to_string_lossy().to_string(),
            Self::Row { name, .. } | Self::Error { name, .. } => name.clone(),
        }
    }
}

pub(crate) fn stringify_row_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn format_row_name(
    file: &str,
    index: usize,
    vars: &HashMap<String, serde_json::Value>,
) -> String {
    let mut keys: Vec<&String> = vars.keys().collect();
    keys.sort();
    let fields = keys
        .iter()
        .map(|key| format!("{key}={}", stringify_row_value(&vars[*key])))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{file}#[row={index} {fields}]")
}

pub(crate) fn collect_data_rows(
    data: &Path,
    format: Option<crate::bench::sources::SourceFormat>,
) -> Result<Vec<HashMap<String, serde_json::Value>>> {
    let abs = std::path::absolute(data).unwrap_or_else(|_| data.to_path_buf());
    let name = data
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "data".to_string());
    let definition = crate::bench::sources::SourceDefinition {
        file: abs.to_string_lossy().to_string(),
        name: Some(name),
        format,
        delimiter: None,
        indexed_by: None,
        memory_budget: None,
        filter: None,
        join_type: None,
    };
    let Some(config) = crate::bench::sources::SourceDrivenConfig::prepare(&[definition], data)?
    else {
        return Ok(Vec::new());
    };
    let mut rows = Vec::new();
    while let Some(vars) = config.next_row_variables()? {
        rows.push(vars);
    }
    Ok(rows)
}

pub(crate) fn empty_template_source(files: Vec<PathBuf>, data: &Path) -> Vec<WorkItem> {
    let message = format!("--data source produced zero rows: {}", data.display());
    files
        .into_iter()
        .map(|file| WorkItem::Error {
            name: file.to_string_lossy().to_string(),
            message: message.clone(),
        })
        .collect()
}

pub(crate) fn expand_template_document(
    file: &Path,
    doc: crate::parser::ast::GctfDocument,
    rows: &[HashMap<String, serde_json::Value>],
) -> Vec<WorkItem> {
    let doc = std::sync::Arc::new(doc);
    let file = file.to_string_lossy().to_string();
    rows.iter()
        .enumerate()
        .map(|(index, vars)| WorkItem::Row {
            doc: doc.clone(),
            vars: vars.clone(),
            name: format_row_name(&file, index, vars),
            row_index: index,
        })
        .collect()
}

pub(crate) fn expand_templates_over_data(
    files: Vec<PathBuf>,
    data: &Path,
    data_format: Option<&str>,
    write: bool,
) -> Vec<WorkItem> {
    let per_file_error = |files: Vec<PathBuf>, message: String| -> Vec<WorkItem> {
        files
            .into_iter()
            .map(|file| WorkItem::Error {
                name: file.to_string_lossy().to_string(),
                message: message.clone(),
            })
            .collect()
    };
    if write {
        return per_file_error(
            files,
            "--write is not supported with --data (parameterized) runs".to_string(),
        );
    }
    let format = match data_format {
        Some(value) => match value.parse::<crate::bench::sources::SourceFormat>() {
            Ok(format) => Some(format),
            Err(_) => {
                return per_file_error(
                    files,
                    format!("invalid --data-format '{value}' (expected csv, tsv, or ndjson)"),
                );
            }
        },
        None => None,
    };
    let rows = match collect_data_rows(data, format) {
        Ok(rows) => rows,
        Err(error) => return per_file_error(files, format!("--data error: {error}")),
    };
    if rows.is_empty() {
        return empty_template_source(files, data);
    }
    let mut items = Vec::new();
    for file in files {
        let doc = match crate::parser::parse_gctf(&file) {
            Ok(doc) => doc,
            Err(_) => {
                items.push(WorkItem::File(file));
                continue;
            }
        };
        items.extend(expand_template_document(&file, doc, &rows));
    }
    items
}

pub(crate) fn expand_dataset_files(
    files: Vec<PathBuf>,
    write: bool,
) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<WorkItem>) {
    let mut plain = Vec::new();
    let mut dataset_files = Vec::new();
    let mut items = Vec::new();
    for file in files {
        let doc = match crate::parser::parse_gctf(&file) {
            Ok(doc) => doc,
            Err(_) => {
                plain.push(file);
                continue;
            }
        };
        match expand_dataset_document(&file, doc, write) {
            Some(mut expanded) => {
                dataset_files.push(file);
                items.append(&mut expanded);
            }
            None => plain.push(file),
        }
    }
    (plain, dataset_files, items)
}

pub(crate) fn expand_dataset_document(
    file: &Path,
    doc: crate::parser::ast::GctfDocument,
    write: bool,
) -> Option<Vec<WorkItem>> {
    let section = doc.first_section(crate::parser::ast::SectionType::Dataset)?;
    let rows = match &section.content {
        crate::parser::ast::SectionContent::Rows(rows) => rows.clone(),
        crate::parser::ast::SectionContent::Empty => Vec::new(),
        _ => return None,
    };
    let name = file.to_string_lossy().into_owned();
    if write {
        return Some(vec![WorkItem::Error {
            name,
            message: "--write is not supported with a DATASET section (parameterized) run"
                .to_string(),
        }]);
    }
    if rows.is_empty() {
        return Some(vec![WorkItem::Error {
            name,
            message: "DATASET section has zero rows".to_string(),
        }]);
    }
    let doc = std::sync::Arc::new(doc);
    Some(
        rows.iter()
            .enumerate()
            .map(|(index, row)| {
                let vars = dataset_row_vars(row);
                WorkItem::Row {
                    doc: doc.clone(),
                    vars: vars.clone(),
                    name: format_row_name(&name, index, &vars),
                    row_index: index,
                }
            })
            .collect(),
    )
}

pub(crate) fn dataset_row_vars(row: &serde_json::Value) -> HashMap<String, serde_json::Value> {
    match row {
        serde_json::Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| (format!("dataset.{key}"), value.clone()))
            .collect(),
        _ => HashMap::new(),
    }
}

pub(crate) fn extract_test_meta(
    document: &crate::parser::ast::GctfDocument,
) -> crate::state::TestMeta {
    let mut meta = document
        .sections
        .iter()
        .find_map(|section| {
            if let crate::parser::ast::SectionContent::Meta(file_meta) = &section.content
                && section.section_type == crate::parser::ast::SectionType::Meta
            {
                return Some(crate::state::TestMeta::from_file_meta(file_meta));
            }
            None
        })
        .unwrap_or_default();
    if meta.tags.is_empty() {
        for section in &document.sections {
            if let Some(tag_attr) = section.get_attribute("tag") {
                for tag in tag_attr.value.split(',') {
                    let tag = tag.trim();
                    if !tag.is_empty() && !meta.tags.iter().any(|existing| existing == tag) {
                        meta.tags.push(tag.to_string());
                    }
                }
            }
        }
    }
    if meta.owner.is_none() {
        for section in &document.sections {
            if let Some(owner_attr) = section.get_attribute("owner") {
                meta.owner = Some(owner_attr.value.clone());
                break;
            }
        }
    }
    if meta.summary.is_none() {
        for section in &document.sections {
            if let Some(summary_attr) = section.get_attribute("summary") {
                meta.summary = Some(summary_attr.value.clone());
                break;
            }
        }
    }
    meta
}

pub(crate) fn tags_match(
    file_tags: &[String],
    tags_include: &[String],
    skip_tags: &[String],
) -> bool {
    tags_include
        .iter()
        .all(|tag| file_tags.iter().any(|file_tag| file_tag == tag))
        && !file_tags.iter().any(|tag| skip_tags.contains(tag))
}

pub(crate) fn file_matches_meta(
    path: &Path,
    tags_include: &[String],
    skip_tags: &[String],
    noticed: &mut Vec<String>,
) -> bool {
    let parse_result = crate::parser::parse_with_recovery(path);
    for diagnostic in &parse_result.diagnostics.diagnostics {
        if diagnostic.message.contains("Invalid META") {
            let warning = format!(
                "{}: {} — its tags are not what --tags reads",
                path.display(),
                diagnostic.message
            );
            tracing::warn!("{warning}");
            noticed.push(warning);
        }
    }
    let tags = extract_test_meta(&parse_result.document).tags;
    tags_match(&tags, tags_include, skip_tags)
}

#[derive(Debug, Default)]
pub(crate) struct DirFixtures {
    pub(crate) setup: Option<PathBuf>,
    pub(crate) teardown: Option<PathBuf>,
}

pub(crate) fn partition_fixtures(
    files: Vec<PathBuf>,
) -> (Vec<PathBuf>, HashMap<PathBuf, DirFixtures>) {
    let mut tests = Vec::new();
    let mut fixtures: HashMap<PathBuf, DirFixtures> = HashMap::new();
    for file in files {
        let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        match fixture_role(&file) {
            Some(FixtureRole::Setup) => fixtures.entry(dir).or_default().setup = Some(file),
            Some(FixtureRole::Teardown) => fixtures.entry(dir).or_default().teardown = Some(file),
            None => tests.push(file),
        }
    }
    (tests, fixtures)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FixtureRole {
    Setup,
    Teardown,
}

pub(crate) fn fixture_role(file: &Path) -> Option<FixtureRole> {
    let known = file
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["gctf", "httf", "apif"].contains(&extension.to_ascii_lowercase().as_str())
        });
    if !known {
        return None;
    }
    match file.file_stem().and_then(|name| name.to_str()) {
        Some("_setup") => Some(FixtureRole::Setup),
        Some("_teardown") => Some(FixtureRole::Teardown),
        _ => None,
    }
}

pub(crate) fn work_item_dir(item: &WorkItem) -> Option<PathBuf> {
    match item {
        WorkItem::File(path) | WorkItem::RequestFile { file: path, .. } => {
            path.parent().map(Path::to_path_buf)
        }
        WorkItem::Row { doc, .. } => Path::new(&doc.file_path).parent().map(Path::to_path_buf),
        WorkItem::Error { .. } => None,
    }
}

pub(crate) fn is_request_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("http") || extension.eq_ignore_ascii_case("rest")
    })
}

pub(crate) fn item_skipped_by_setup<'a>(
    item_dir: Option<&Path>,
    dirs_setup_failed: &'a HashMap<PathBuf, String>,
) -> Option<&'a str> {
    item_dir
        .and_then(|dir| dirs_setup_failed.get(dir))
        .map(String::as_str)
}

pub(crate) struct BatchTestRunPlan {
    pub(crate) work_items: Vec<WorkItem>,
    pub(crate) fixtures: HashMap<PathBuf, DirFixtures>,
    pub(crate) active_dirs: std::collections::BTreeSet<PathBuf>,
    pub(crate) fixture_count: usize,
    pub(crate) notices: Vec<String>,
    pub(crate) nothing_changed: bool,
}

pub(crate) fn plan_batch(
    selected_paths: &[PathBuf],
    options: &super::BatchTestRunOptions,
) -> Result<BatchTestRunPlan> {
    let mut collected = Vec::new();
    let mut missing = Vec::new();
    for path in selected_paths {
        if path.is_dir() {
            collected.extend(crate::utils::FileUtils::collect_test_files(
                path,
                &options.exclude,
            ));
            collected.extend(crate::utils::FileUtils::collect_request_files(
                path,
                &options.exclude,
            ));
        } else if path.is_file() {
            collected.push(path.clone());
        } else {
            missing.push(path.display().to_string());
        }
    }
    if !missing.is_empty() {
        anyhow::bail!("test path not found: {}", missing.join(", "));
    }

    let (mut test_files, fixtures) = partition_fixtures(collected);
    let mut nothing_changed = false;
    if options.only_changed {
        match crate::only_changed::changed_files(
            &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            options.since.as_deref().unwrap_or("HEAD"),
            &test_files,
        ) {
            Ok(changed) => {
                let before = test_files.len();
                test_files.retain(|file| changed.contains(file));
                tracing::info!(
                    "--only-changed: {} of {before} test file(s) changed since '{}'",
                    test_files.len(),
                    options.since.as_deref().unwrap_or("HEAD")
                );
                nothing_changed = before > 0 && test_files.is_empty();
            }
            Err(error) => {
                tracing::warn!("--only-changed: {error:#} — running all files instead");
            }
        }
    }

    let mut notices = Vec::new();
    if !options.tags.is_empty() || !options.skip_tags.is_empty() {
        let tags_include = options
            .tags
            .iter()
            .flat_map(|tag| tag.split(','))
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect::<Vec<_>>();
        let tags_skip = options
            .skip_tags
            .iter()
            .flat_map(|tag| tag.split(','))
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect::<Vec<_>>();
        test_files.retain(|path| file_matches_meta(path, &tags_include, &tags_skip, &mut notices));
        tracing::info!("Filtered to {} test file(s) by META", test_files.len());
    }

    tracing::info!("Found {} test file(s)", test_files.len());
    if nothing_changed && test_files.is_empty() {
        return Ok(BatchTestRunPlan {
            work_items: Vec::new(),
            fixtures: HashMap::new(),
            active_dirs: std::collections::BTreeSet::new(),
            fixture_count: 0,
            notices,
            nothing_changed: true,
        });
    }
    if test_files.is_empty() {
        anyhow::bail!("No test files found (paths or tag filters matched nothing)");
    }

    crate::utils::FileUtils::sort_files(&mut test_files, options.sort.as_deref().unwrap_or("path"));
    let request_files = test_files
        .iter()
        .filter(|path| is_request_file(path))
        .cloned()
        .collect::<Vec<_>>();
    test_files.retain(|path| !is_request_file(path));
    if options.data.is_some() && !request_files.is_empty() {
        anyhow::bail!("--data is not supported with .http or .rest request files");
    }

    let active_dirs = test_files
        .iter()
        .chain(&request_files)
        .filter_map(|file| file.parent().map(Path::to_path_buf))
        .collect::<std::collections::BTreeSet<_>>();
    let fixture_count = active_dirs
        .iter()
        .filter_map(|dir| fixtures.get(dir))
        .map(|fixture| {
            usize::from(fixture.setup.is_some()) + usize::from(fixture.teardown.is_some())
        })
        .sum();
    let (test_files, dataset_files, dataset_work_items) =
        expand_dataset_files(test_files, options.write);
    if options.data.is_some() && !dataset_files.is_empty() {
        anyhow::bail!(
            "--data cannot be combined with a DATASET section (found in: {}) — pick one row source per run",
            dataset_files
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let mut work_items = match &options.data {
        Some(data) => expand_templates_over_data(
            test_files,
            data,
            options.data_format.as_deref(),
            options.write,
        ),
        None => test_files.into_iter().map(WorkItem::File).collect(),
    };
    work_items.extend(dataset_work_items);
    for file in request_files {
        match std::fs::read_to_string(&file) {
            Ok(source) => {
                let parsed = apif_request_file::parse(&source);
                if parsed.diagnostics.is_empty() {
                    if parsed.requests.is_empty() {
                        work_items.push(WorkItem::Error {
                            name: file.to_string_lossy().to_string(),
                            message: "Request-file contains no requests".to_string(),
                        });
                    } else {
                        work_items.push(WorkItem::RequestFile {
                            file,
                            source,
                            requests: parsed.requests,
                            file_variables: parsed.file_variables,
                        });
                    }
                } else {
                    let request_name = parsed
                        .requests
                        .iter()
                        .enumerate()
                        .find(|(_, request)| {
                            parsed.diagnostics.iter().all(|diagnostic| {
                                diagnostic.span.start >= request.span.start
                                    && diagnostic.span.start < request.span.end
                            })
                        })
                        .map(|(index, request)| {
                            let line = source
                                .get(..request.span.start)
                                .unwrap_or(&source)
                                .bytes()
                                .filter(|byte| *byte == b'\n')
                                .count()
                                + 1;
                            let label = request
                                .name
                                .as_deref()
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("request {}", index + 1));
                            format!(
                                "{}#[request={} name={} line={line}]",
                                file.display(),
                                index + 1,
                                label
                            )
                        })
                        .unwrap_or_else(|| file.to_string_lossy().to_string());
                    let message = parsed
                        .diagnostics
                        .into_iter()
                        .map(|diagnostic| {
                            let line = source
                                .get(..diagnostic.span.start)
                                .unwrap_or(&source)
                                .bytes()
                                .filter(|byte| *byte == b'\n')
                                .count()
                                + 1;
                            format!("line {line}: {}", diagnostic.message)
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    work_items.push(WorkItem::Error {
                        name: request_name,
                        message: format!("Request-file parse error: {message}"),
                    });
                }
            }
            Err(error) => work_items.push(WorkItem::Error {
                name: file.to_string_lossy().to_string(),
                message: format!("Failed to read request file: {error}"),
            }),
        }
    }

    Ok(BatchTestRunPlan {
        work_items,
        fixtures,
        active_dirs,
        fixture_count,
        notices,
        nothing_changed: false,
    })
}

pub(crate) async fn execute_fixture(
    runner: &crate::execution::TestRunner,
    file: &Path,
) -> (
    bool,
    HashMap<String, serde_json::Value>,
    crate::state::TestResult,
    Vec<(String, Vec<u8>)>,
) {
    let name = file.to_string_lossy().to_string();
    let start = std::time::Instant::now();
    let (passed, vars, mut result, descriptors) = match crate::parser::parse_gctf(file) {
        Err(error) => (
            false,
            HashMap::new(),
            crate::state::TestResult::fail(name.clone(), format!("Parse error: {error}"), 0, None),
            Vec::new(),
        ),
        Ok(document) => {
            if let Err(error) = crate::parser::validate_document_chain(&document) {
                (
                    false,
                    HashMap::new(),
                    crate::state::TestResult::fail(
                        name.clone(),
                        format!("Validation error: {error}"),
                        0,
                        None,
                    ),
                    Vec::new(),
                )
            } else {
                match runner.run_test_capturing_vars(&document).await {
                    Err(error) => (
                        false,
                        HashMap::new(),
                        crate::state::TestResult::fail(
                            name.clone(),
                            format!("Execution error: {error}"),
                            0,
                            None,
                        ),
                        Vec::new(),
                    ),
                    Ok((result, variables)) => {
                        let descriptors = result.descriptor_sets.clone();
                        match result.status {
                            crate::execution::TestExecutionStatus::Pass => (
                                true,
                                variables,
                                crate::state::TestResult::pass(
                                    name.clone(),
                                    0,
                                    result.call_duration_ms,
                                )
                                .with_document_durations(result.document_durations_ms.clone())
                                .with_steps(result.steps.clone()),
                                descriptors,
                            ),
                            crate::execution::TestExecutionStatus::Fail(message) => (
                                false,
                                HashMap::new(),
                                crate::state::TestResult::fail(
                                    name.clone(),
                                    message,
                                    0,
                                    result.call_duration_ms,
                                )
                                .with_document_durations(result.document_durations_ms.clone())
                                .with_steps(result.steps.clone()),
                                descriptors,
                            ),
                        }
                    }
                }
            }
        }
    };

    result.duration_ms = start.elapsed().as_millis() as u64;
    (passed, vars, result, descriptors)
}

pub(crate) fn is_retryable_grpc_code(code: u32) -> bool {
    matches!(code, 4 | 14)
}

pub(crate) fn extract_transport_grpc_code(message: &str) -> Option<u32> {
    let marker = message.find("gRPC error")?;
    let after = &message[marker..];
    let code_pos = after.find("code=")?;
    let digits: String = after[code_pos + "code=".len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<u32>().ok()
}

pub(crate) fn should_retry_message(message: &str) -> bool {
    extract_transport_grpc_code(message).is_some_and(is_retryable_grpc_code)
}

pub(crate) fn is_retryable_http_status(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

pub(crate) fn the_status_is_what_failed(result: &crate::execution::TestExecutionResult) -> bool {
    result
        .assertions
        .iter()
        .any(|assertion| !assertion.passed && assertion.expression.contains("@status("))
}

pub(crate) fn http_answer_is_worth_dialling_again(
    result: &crate::execution::TestExecutionResult,
) -> bool {
    result.http_status.is_some_and(is_retryable_http_status) && the_status_is_what_failed(result)
}

pub(crate) fn should_retry_result(result: &crate::execution::TestExecutionResult) -> bool {
    match &result.status {
        crate::execution::TestExecutionStatus::Pass => false,
        crate::execution::TestExecutionStatus::Fail(message) => {
            if result.failure_kind == Some(crate::execution::FailureKind::Transport) {
                return should_retry_message(message)
                    || extract_transport_grpc_code(message).is_none();
            }
            http_answer_is_worth_dialling_again(result)
        }
    }
}

pub(crate) async fn run_template_row(
    runner: &crate::execution::TestRunner,
    document: &crate::parser::ast::GctfDocument,
    variables: HashMap<String, serde_json::Value>,
    retry: u32,
    retry_delay: f64,
    no_retry: bool,
) -> Result<crate::execution::TestExecutionResult> {
    let test_meta = extract_test_meta(document);
    let config_summary = apif_state::ConfigSummary::from_document(document);

    if let Err(error) = crate::parser::validate_document_chain(document) {
        return Ok(crate::execution::TestExecutionResult::fail(
            format!("Validation error: {error}"),
            None,
        )
        .with_meta(test_meta)
        .with_config_summary(config_summary));
    }

    let effective_runtime =
        match crate::execution::runner_helpers::resolve_effective_runtime_options(
            document,
            crate::execution::runner_helpers::CliRuntimeDefaults {
                timeout_seconds: 30,
                retry,
                retry_delay_seconds: retry_delay,
                no_retry,
            },
        ) {
            Ok(options) => options,
            Err(error) => {
                return Ok(crate::execution::TestExecutionResult::fail(
                    format!("Validation error: {error}"),
                    None,
                )
                .with_meta(test_meta)
                .with_config_summary(config_summary));
            }
        };
    let max_retries = if effective_runtime.no_retry.value {
        0
    } else {
        effective_runtime.retry.value
    };
    let result = crate::execution::retry::with_retries(
        max_retries,
        effective_runtime.retry_delay_seconds.value,
        || runner.run_test_with_variables(document, variables.clone()),
        should_retry_result,
    )
    .await?;
    Ok(result
        .with_meta(test_meta)
        .with_config_summary(config_summary))
}

pub(crate) async fn execute_single_test(
    runner: &crate::execution::TestRunner,
    file: &Path,
    initial_variables: HashMap<String, serde_json::Value>,
    retry: u32,
    retry_delay: f64,
    no_retry: bool,
) -> Result<crate::execution::TestExecutionResult> {
    let document = match crate::parser::parse_gctf(file) {
        Ok(document) => document,
        Err(error) => {
            return Ok(crate::execution::TestExecutionResult::fail(
                format!("Parse error: {error}"),
                None,
            ));
        }
    };
    let test_meta = extract_test_meta(&document);
    let config_summary = apif_state::ConfigSummary::from_document(&document);

    if let Err(error) = crate::parser::validate_document_chain(&document) {
        return Ok(crate::execution::TestExecutionResult::fail(
            format!("Validation error: {error}"),
            None,
        )
        .with_meta(test_meta)
        .with_config_summary(config_summary));
    }

    let effective_runtime =
        match crate::execution::runner_helpers::resolve_effective_runtime_options(
            &document,
            crate::execution::runner_helpers::CliRuntimeDefaults {
                timeout_seconds: 30,
                retry,
                retry_delay_seconds: retry_delay,
                no_retry,
            },
        ) {
            Ok(options) => options,
            Err(error) => {
                return Ok(crate::execution::TestExecutionResult::fail(
                    format!("Validation error: {error}"),
                    None,
                )
                .with_meta(test_meta)
                .with_config_summary(config_summary));
            }
        };
    let max_retries = if effective_runtime.no_retry.value {
        0
    } else {
        effective_runtime.retry.value
    };
    let result = crate::execution::retry::with_retries(
        max_retries,
        effective_runtime.retry_delay_seconds.value,
        || runner.run_test_with_variables(&document, initial_variables.clone()),
        should_retry_result,
    )
    .await?;
    if runner.is_write_mode()
        && let Some(response) = &result.captured_response
        && let Err(error) = crate::utils::file::update_test_file(file, &document, response)
    {
        return Ok(crate::execution::TestExecutionResult::fail(
            format!("Failed to update test file: {error}"),
            result.call_duration_ms,
        )
        .with_meta(test_meta)
        .with_config_summary(config_summary));
    }
    Ok(result
        .with_meta(test_meta)
        .with_config_summary(config_summary))
}

pub(crate) type DescriptorCapture = Vec<(String, Vec<u8>)>;

pub(crate) struct WorkItemExecution {
    pub(crate) results: Vec<crate::state::TestResult>,
    pub(crate) descriptor_capture: Option<(String, DescriptorCapture)>,
}

pub(crate) enum WorkItemRun {
    RequestFile {
        file: PathBuf,
        source: String,
        requests: Vec<apif_request_file::Request>,
        file_variables: Vec<apif_request_file::FileVariable>,
        initial_variables: HashMap<String, serde_json::Value>,
    },
    Executed(WorkItemExecution),
}

pub(crate) async fn execute_work_item(
    runner: &crate::execution::TestRunner,
    item: WorkItem,
    initial_variables: HashMap<String, serde_json::Value>,
    retry: u32,
    retry_delay: f64,
    no_retry: bool,
) -> WorkItemRun {
    match item {
        WorkItem::RequestFile {
            file,
            source,
            requests,
            file_variables,
        } => WorkItemRun::RequestFile {
            file,
            source,
            requests,
            file_variables,
            initial_variables,
        },
        WorkItem::File(file) => {
            let name = file.to_string_lossy().to_string();
            let (result, descriptor_capture) = match execute_single_test(
                runner,
                &file,
                initial_variables,
                retry,
                retry_delay,
                no_retry,
            )
            .await
            {
                Ok(result) => {
                    let capture = (!result.descriptor_sets.is_empty())
                        .then(|| (name.clone(), result.descriptor_sets.clone()));
                    (execution_result_to_test_result(name, result), capture)
                }
                Err(error) => (
                    crate::state::TestResult::fail(
                        name,
                        format!("Execution error: {error}"),
                        0,
                        None,
                    ),
                    None,
                ),
            };
            WorkItemRun::Executed(WorkItemExecution {
                results: vec![result],
                descriptor_capture,
            })
        }
        WorkItem::Row {
            doc, vars, name, ..
        } => {
            let mut merged = initial_variables;
            merged.extend(vars.clone());
            let params = row_params(&vars);
            let (result, descriptor_capture) =
                match run_template_row(runner, &doc, merged, retry, retry_delay, no_retry).await {
                    Ok(result) => {
                        let capture = (!result.descriptor_sets.is_empty())
                            .then(|| (name.clone(), result.descriptor_sets.clone()));
                        (
                            execution_result_to_test_result(name, result).with_row_params(params),
                            capture,
                        )
                    }
                    Err(error) => (
                        crate::state::TestResult::fail(
                            name,
                            format!("Execution error: {error}"),
                            0,
                            None,
                        )
                        .with_row_params(params),
                        None,
                    ),
                };
            WorkItemRun::Executed(WorkItemExecution {
                results: vec![result],
                descriptor_capture,
            })
        }
        WorkItem::Error { name, message } => WorkItemRun::Executed(WorkItemExecution {
            results: vec![crate::state::TestResult::fail(name, message, 0, None)],
            descriptor_capture: None,
        }),
    }
}

fn row_params(vars: &HashMap<String, serde_json::Value>) -> Vec<(String, String)> {
    let mut keys: Vec<&String> = vars.keys().collect();
    keys.sort();
    keys.into_iter()
        .map(|key| (key.clone(), stringify_row_value(&vars[key])))
        .collect()
}

fn execution_result_to_test_result(
    name: String,
    result: crate::execution::TestExecutionResult,
) -> crate::state::TestResult {
    let call_duration = result.call_duration_ms;
    let meta = result.meta;
    let config_summary = result.config_summary;
    let assertions = result.assertions;
    let retried = result.retried;
    let document_durations_ms = result.document_durations_ms;
    let steps = result.steps;
    let exchange = result.captured_response.map(|response| {
        crate::state::CapturedExchange::capture(
            response.headers,
            response.trailers,
            response.messages,
        )
    });
    match result.status {
        crate::execution::TestExecutionStatus::Pass => {
            crate::state::TestResult::pass_with_meta(name, 0, call_duration, meta)
                .with_assertions(assertions)
                .with_exchange(exchange)
                .with_retried(retried)
                .with_document_durations(document_durations_ms)
                .with_steps(steps)
                .with_config_summary(config_summary)
        }
        crate::execution::TestExecutionStatus::Fail(message) => {
            crate::state::TestResult::fail_with_meta(name, message, 0, call_duration, meta)
                .with_assertions(assertions)
                .with_exchange(exchange)
                .with_retried(retried)
                .with_document_durations(document_durations_ms)
                .with_steps(steps)
                .with_config_summary(config_summary)
        }
    }
}

pub(crate) fn index_lifecycle_items(
    items: Vec<WorkItem>,
) -> (Vec<(WorkItem, Option<usize>)>, usize) {
    let mut index = 0;
    let items = items
        .into_iter()
        .map(|item| {
            let item_index = if matches!(
                &item,
                WorkItem::File(_) | WorkItem::RequestFile { .. } | WorkItem::Row { .. }
            ) {
                let first_index = index + 1;
                index += item.test_count();
                Some(first_index)
            } else {
                None
            };
            (item, item_index)
        })
        .collect();
    (items, index)
}

pub(crate) fn lifecycle_identity(item: &WorkItem) -> (String, String, String) {
    let (path, row) = match item {
        WorkItem::File(path) | WorkItem::RequestFile { file: path, .. } => (path.clone(), None),
        WorkItem::Error { name, .. } => (PathBuf::from(name), None),
        WorkItem::Row { doc, row_index, .. } => (PathBuf::from(&doc.file_path), Some(*row_index)),
    };
    let source_uri = url::Url::from_file_path(&path)
        .map(|uri| uri.to_string())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned());
    match row {
        Some(row_index) => (
            format!("{source_uri}#row={row_index}"),
            source_uri,
            format!("row {}", row_index + 1),
        ),
        None => {
            let label = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            (source_uri.clone(), source_uri, label)
        }
    }
}

pub(crate) fn request_lifecycle_identity(
    file: &Path,
    request: &apif_request_file::Request,
    request_index: usize,
) -> (String, String, String) {
    let source_uri = url::Url::from_file_path(file)
        .map(|uri| uri.to_string())
        .unwrap_or_else(|_| file.to_string_lossy().into_owned());
    let label = request
        .name
        .as_deref()
        .map(str::to_string)
        .unwrap_or_else(|| format!("request {request_index}"));
    (
        format!("{source_uri}#request={request_index}"),
        source_uri,
        label,
    )
}

pub(crate) struct LifecycleGuard {
    sender: TestRunEventSender,
    test_id: String,
    source_uri: String,
    label: String,
    started: std::time::Instant,
    completed: bool,
}

impl LifecycleGuard {
    pub(crate) fn new(
        sender: TestRunEventSender,
        (test_id, source_uri, label): (String, String, String),
    ) -> Self {
        Self {
            sender,
            test_id,
            source_uri,
            label,
            started: std::time::Instant::now(),
            completed: false,
        }
    }

    pub(crate) async fn finish(mut self, status: TestRunStatus) {
        let _ = self
            .sender
            .send(TestRunEvent::Finished {
                test_id: self.test_id.clone(),
                source_uri: self.source_uri.clone(),
                label: self.label.clone(),
                status,
                duration_ms: self.started.elapsed().as_millis() as u64,
            })
            .await;
        self.completed = true;
    }
}

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        if !self.completed {
            let event = TestRunEvent::Finished {
                test_id: self.test_id.clone(),
                source_uri: self.source_uri.clone(),
                label: self.label.clone(),
                status: TestRunStatus::Cancelled,
                duration_ms: self.started.elapsed().as_millis() as u64,
            };
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let sender = self.sender.clone();
                runtime.spawn(async move {
                    let _ = sender.send(event).await;
                });
            } else {
                let _ = self.sender.try_send(event);
            }
        }
    }
}

pub(crate) async fn run_batch_with_events(
    cli: &Cli,
    args: &RunArgs,
    event_tx: Option<TestRunEventSender>,
    batch_event_tx: Option<crate::application::test_workflow::BatchTestRunEventSender>,
) -> Result<(
    TestResults,
    Option<crate::report::coverage::CoverageReport>,
    Option<Arc<report::CoverageCollector>>,
)> {
    if args.failure_bundle_dir.is_some() {
        crate::failure_bundle::validate_redaction_rules(&args.failure_bundle_redact)?;
    }

    crate::parser::register_extra_inline_option_keys(
        crate::plugins::rhai_plugin::configured_plugin_metadata().inline_option_keys,
    );

    let parallel_jobs = cli.parallel_jobs().max(1);
    info!("Parallel jobs: {}", parallel_jobs);

    if args.dry_run {
        info!("Dry-run mode enabled");
    }

    if args.no_assert {
        info!("No-assert mode enabled (skipping assertions)");
    }

    let plan = plan_batch(
        &args.test_paths,
        &crate::application::test_workflow::BatchTestRunOptions {
            exclude: args.exclude.clone(),
            tags: args.tags.clone(),
            skip_tags: args.skip_tags.clone(),
            sort: Some(args.sort.clone()),
            data: args.data.clone(),
            data_format: args.data_format.clone(),
            only_changed: args.only_changed,
            since: Some(args.since.clone()),
            write: args.write,
            ..Default::default()
        },
    )?;
    if plan.nothing_changed {
        println!(
            "Nothing to run — no test file changed since '{}'.",
            args.since
        );
        return Ok((TestResults::new(), None, None));
    }
    let crate::application::test_workflow::batch::BatchTestRunPlan {
        work_items,
        fixtures,
        active_dirs,
        fixture_count,
        notices,
        ..
    } = plan;
    let total_work: usize = work_items.iter().map(WorkItem::test_count).sum();
    let total_reported = total_work + fixture_count;
    let cli_output = event_tx.is_none();

    let target_address = std::env::var(config::ENV_GRPCTESTIFY_ADDRESS)
        .ok()
        .filter(|a| !a.trim().is_empty())
        .unwrap_or_else(config::default_address);
    let address_shown = match std::env::var(config::ENV_GRPCTESTIFY_ADDRESS) {
        Ok(from_env) if !from_env.trim().is_empty() => {
            format!("{from_env} (from $GRPCTESTIFY_ADDRESS; a file's own ADDRESS wins)")
        }
        _ if !work_items.is_empty()
            && work_items.iter().all(|item| match item {
                WorkItem::File(path) => {
                    crate::parser::ast::Family::of(&path.to_string_lossy())
                        == crate::parser::ast::Family::Httf
                }
                WorkItem::RequestFile { .. } => true,
                WorkItem::Row { doc, .. } => {
                    crate::parser::ast::Family::of(&doc.file_path)
                        == crate::parser::ast::Family::Httf
                }
                WorkItem::Error { .. } => true,
            }) =>
        {
            "named by each file (an HTTP call has no default target)".to_string()
        }
        _ => format!(
            "{} (the gRPC default, where a file names none)",
            config::default_address()
        ),
    };

    let env_info = report::console::EnvironmentInfo {
        address: address_shown,
        parallel_jobs,
        sort_mode: args.sort.clone(),
        dry_run: args.dry_run,
        warnings: notices.clone(),
    };

    if let Some(batch_sender) = &batch_event_tx {
        let _ = batch_sender
            .send(
                crate::application::test_workflow::BatchTestRunEvent::Planned {
                    total: total_reported,
                    test_total: total_work,
                    environment: env_info.clone(),
                    target_address: target_address.clone(),
                },
            )
            .await;
    }

    let mut test_results = TestResults::new();

    let coverage_collector = if args.coverage {
        Some(Arc::new(report::CoverageCollector::new()))
    } else {
        None
    };

    let verbose_console = matches!(cli.progress_mode(), crate::cli::args::ProgressMode::Verbose);
    let format_uses_exchange = cli.log_format_modes().iter().any(|f| {
        matches!(
            f,
            crate::cli::LogFormat::Allure
                | crate::cli::LogFormat::Json
                | crate::cli::LogFormat::Yaml
                | crate::cli::LogFormat::Html
                | crate::cli::LogFormat::JUnit
        )
    });
    let capture_exchange = should_capture_exchange(
        args.capture_exchange,
        verbose_console,
        format_uses_exchange,
        args.log_output.is_some(),
    );

    let start_time = std::time::Instant::now();
    let runner = Arc::new({
        let runner = execution::TestRunner::new(
            args.dry_run,
            args.timeout,
            args.no_assert,
            args.write,
            cli.verbose,
            coverage_collector.clone(),
        )
        .with_protocol(args.protocol.parse().unwrap_or_default())
        .with_capture_exchange(capture_exchange);
        let runner = if cli_output {
            runner
        } else {
            runner.with_quiet_output()
        };
        match environment_address(&std::env::current_dir().unwrap_or_default()) {
            Some(address) => runner.with_env_address(address),
            None => runner,
        }
    });

    let project_env: HashMap<String, serde_json::Value> =
        crate::serve::project::project_variables(&std::env::current_dir().unwrap_or_default())
            .into_iter()
            .map(|(k, v)| (k, serde_json::Value::String(v)))
            .collect();

    let mut dir_setup_vars: HashMap<PathBuf, HashMap<String, serde_json::Value>> = HashMap::new();
    let mut dirs_setup_failed: HashMap<PathBuf, String> = HashMap::new();
    let mut fixture_results: Vec<TestResult> = Vec::new();
    let mut setup_descriptor_sets: HashMap<PathBuf, Vec<(String, Vec<u8>)>> = HashMap::new();

    for dir in &active_dirs {
        let Some(setup) = fixtures.get(dir).and_then(|fx| fx.setup.as_ref()) else {
            continue;
        };
        let (passed, vars, result, descriptors) =
            run_batch_fixture(&runner, setup, batch_event_tx.as_ref()).await;
        fixture_results.push(result);
        if !descriptors.is_empty() {
            setup_descriptor_sets.insert(dir.clone(), descriptors);
        }
        if passed {
            dir_setup_vars.insert(dir.clone(), vars);
        } else {
            let named = setup
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "_setup".to_string());
            dirs_setup_failed.insert(dir.clone(), named);
        }
    }

    let dir_setup_vars = Arc::new(dir_setup_vars);
    let dirs_setup_failed = Arc::new(dirs_setup_failed);
    let dataset_rows: HashMap<String, HashMap<String, serde_json::Value>> = work_items
        .iter()
        .filter_map(|item| match item {
            WorkItem::Row { vars, name, .. } => Some((name.clone(), vars.clone())),
            _ => None,
        })
        .collect();
    let effective_runtime_options: HashMap<String, serde_json::Value> = work_items
        .iter()
        .filter_map(|item| {
            let (name, document) = match item {
                WorkItem::File(path) => {
                    let document = parser::parse_gctf(path).ok()?;
                    (path.to_string_lossy().to_string(), document)
                }
                WorkItem::RequestFile { .. } => return None,
                WorkItem::Row { name, doc, .. } => (name.clone(), doc.as_ref().clone()),
                WorkItem::Error { .. } => return None,
            };
            let resolved = execution::runner_helpers::resolve_effective_runtime_options(
                &document,
                execution::runner_helpers::CliRuntimeDefaults {
                    timeout_seconds: args.timeout,
                    retry: args.retry,
                    retry_delay_seconds: args.retry_delay,
                    no_retry: args.no_retry,
                },
            )
            .ok()?;
            Some((name, serde_json::to_value(resolved).ok()?))
        })
        .collect();
    let replay_descriptors = Arc::new(std::sync::Mutex::new(HashMap::<
        String,
        Vec<(String, Vec<u8>)>,
    >::new()));

    let (work_items, lifecycle_total) = index_lifecycle_items(work_items);
    let stream = futures::stream::iter(work_items)
        .map(|(item, index)| {
            let runner = runner.clone();
            let dir_setup_vars = dir_setup_vars.clone();
            let dirs_setup_failed = dirs_setup_failed.clone();
            let project_env = project_env.clone();
            let replay_descriptors = replay_descriptors.clone();
            let event_tx = event_tx.clone();
            let batch_event_tx = batch_event_tx.clone();
            let name = item.display_name();
            async move {
                let item_dir = work_item_dir(&item);
                let request_file_item = matches!(&item, WorkItem::RequestFile { .. });
                let setup_failure = item_skipped_by_setup(item_dir.as_deref(), &dirs_setup_failed);
                let lifecycle = index
                    .filter(|_| !request_file_item || setup_failure.is_some())
                    .map(|index| (lifecycle_identity(&item), index));
                let lifecycle_started =
                    lifecycle
                        .as_ref()
                        .map(
                            |((test_id, source_uri, label), index)| TestRunEvent::Started {
                                test_id: test_id.clone(),
                                source_uri: source_uri.clone(),
                                label: label.clone(),
                                index: *index,
                                total: lifecycle_total,
                            },
                        );
                if let (Some(sender), Some(event)) = (&event_tx, lifecycle_started.as_ref()) {
                    let _ = sender.send(event.clone()).await;
                }
                if !request_file_item || setup_failure.is_some() {
                    let report_event =
                        crate::application::test_workflow::BatchTestRunEvent::Started {
                            test_name: name.clone(),
                            lifecycle: lifecycle_started,
                        };
                    if let Some(batch_sender) = &batch_event_tx {
                        let _ = batch_sender.send(report_event).await;
                    }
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

                let test_start = std::time::Instant::now();
                let request_results_reported = request_file_item && setup_failure.is_none();

                let mut test_results = if let Some(fixture) = setup_failure {
                    let mut result = TestResult::pass(name.clone(), 0, None);
                    result.status = crate::state::TestStatus::Skip;
                    result.error_message = Some(format!(
                        "Skipped: directory setup fixture ({fixture}) failed"
                    ));
                    vec![result]
                } else {
                    let mut initial_vars = project_env.clone();
                    if let Some(vars) = item_dir.as_ref().and_then(|d| dir_setup_vars.get(d)) {
                        initial_vars.extend(vars.clone());
                    }
                    match execute_work_item(
                        &runner,
                        item,
                        initial_vars,
                        args.retry,
                        args.retry_delay,
                        args.no_retry,
                    )
                    .await
                    {
                        WorkItemRun::RequestFile {
                            file,
                            source,
                            requests,
                            file_variables,
                            initial_variables,
                        } => {
                            run_request_file(
                                &file,
                                &source,
                                &requests,
                                &file_variables,
                                &initial_variables,
                                args,
                                &[],
                                event_tx.clone(),
                                batch_event_tx.clone(),
                                index,
                                lifecycle_total,
                            )
                            .await
                        }
                        WorkItemRun::Executed(execution) => {
                            if let Some((name, capture)) = execution.descriptor_capture {
                                replay_descriptors
                                    .lock()
                                    .unwrap_or_else(|poison| poison.into_inner())
                                    .insert(name, capture);
                            }
                            execution.results
                        }
                    }
                };

                if !request_results_reported {
                    for test_result in &mut test_results {
                        test_result.duration_ms = test_start.elapsed().as_millis() as u64;
                        let report_event =
                            crate::application::test_workflow::BatchTestRunEvent::Finished {
                                test_name: test_result.name.clone(),
                                result: Box::new(test_result.clone()),
                            };
                        if let Some(batch_sender) = &batch_event_tx {
                            let _ = batch_sender.send(report_event).await;
                        }
                    }
                }

                if let Some(guard) = lifecycle_guard.take() {
                    let status = if test_results
                        .iter()
                        .any(|result| result.status == crate::state::TestStatus::Fail)
                    {
                        TestRunStatus::Failed
                    } else if test_results
                        .iter()
                        .any(|result| result.status == crate::state::TestStatus::Skip)
                    {
                        TestRunStatus::Skipped
                    } else {
                        TestRunStatus::Passed
                    };
                    guard.finish(status).await;
                }

                test_results
            }
        })
        .buffer_unordered(parallel_jobs);

    let results: Vec<TestResult> = stream
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .flatten()
        .collect();

    if let Some(output) = &args.failure_bundle_dir {
        for result in results
            .iter()
            .filter(|result| result.status == crate::state::TestStatus::Fail)
        {
            let test_path = result
                .name
                .split_once("#[")
                .map_or(result.name.as_str(), |(path, _)| path);
            let setup_fixtures = Path::new(test_path)
                .parent()
                .and_then(|dir| fixtures.get(dir))
                .and_then(|fixture| fixture.setup.as_ref())
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            match crate::failure_bundle::write_failed(crate::failure_bundle::FailureBundleInput {
                output,
                result,
                dataset_row: dataset_rows.get(&result.name),
                effective_runtime: effective_runtime_options.get(&result.name),
                descriptor_capture: replay_descriptors
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .get(&result.name),
                setup_fixtures: &setup_fixtures,
                setup_descriptor_capture: Path::new(test_path)
                    .parent()
                    .and_then(|dir| setup_descriptor_sets.get(dir)),
                project_environment: &project_env,
                args,
                workers: parallel_jobs,
            }) {
                Ok(path) => info!("Wrote failure bundle to {}", path.display()),
                Err(e) => warn!("Failed to write failure bundle: {e}"),
            }
        }
    }

    for dir in &active_dirs {
        let Some(teardown) = fixtures.get(dir).and_then(|fx| fx.teardown.as_ref()) else {
            continue;
        };
        let (_passed, _vars, result, _descriptors) =
            run_batch_fixture(&runner, teardown, batch_event_tx.as_ref()).await;
        fixture_results.push(result);
    }

    for result in results {
        test_results.add(result);
    }

    for result in fixture_results {
        test_results.add(result);
    }

    let total_duration = start_time.elapsed().as_millis() as u64;
    test_results.metrics.total_duration_ms = total_duration;
    test_results.metrics.parallel_jobs = parallel_jobs;

    let coverage_report = coverage_collector
        .as_ref()
        .map(|collector| collector.generate_json_report());
    Ok((test_results, coverage_report, coverage_collector))
}

async fn run_batch_fixture(
    runner: &execution::TestRunner,
    file: &Path,
    events: Option<&crate::application::test_workflow::BatchTestRunEventSender>,
) -> (
    bool,
    HashMap<String, serde_json::Value>,
    TestResult,
    Vec<(String, Vec<u8>)>,
) {
    let name = file.to_string_lossy().into_owned();
    if let Some(events) = events {
        let _ = events
            .send(
                crate::application::test_workflow::BatchTestRunEvent::Started {
                    test_name: name.clone(),
                    lifecycle: None,
                },
            )
            .await;
    }
    let outcome = run_fixture(runner, file, &[]).await;
    if let Some(events) = events {
        let _ = events
            .send(
                crate::application::test_workflow::BatchTestRunEvent::Finished {
                    test_name: name,
                    result: Box::new(outcome.2.clone()),
                },
            )
            .await;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::{WorkItem, WorkItemRun, execute_work_item};
    #[cfg(not(miri))]
    use super::{execute_fixture, execute_single_test, plan_batch};
    #[cfg(not(miri))]
    use crate::application::test_workflow::BatchTestRunOptions;
    use crate::execution::TestRunner;

    #[cfg(not(miri))]
    #[tokio::test]
    async fn fixture_execution_returns_parse_failures_without_cli_reporting() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("_setup.gctf");

        let (passed, variables, result, descriptors) = execute_fixture(
            &TestRunner::new(false, 30, false, false, false, None),
            &missing,
        )
        .await;

        assert!(!passed);
        assert!(variables.is_empty());
        assert_eq!(result.name, missing.to_string_lossy());
        assert!(result.error_message.unwrap().starts_with("Parse error:"));
        assert!(descriptors.is_empty());
    }

    #[cfg(not(miri))]
    #[tokio::test]
    async fn single_test_execution_returns_parse_failures_without_cli_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.gctf");

        let result = execute_single_test(
            &TestRunner::new(false, 30, false, false, false, None),
            &missing,
            std::collections::HashMap::new(),
            0,
            1.0,
            false,
        )
        .await
        .unwrap();

        assert!(matches!(
            result.status,
            crate::execution::TestExecutionStatus::Fail(ref message)
                if message.starts_with("Parse error:")
        ));
    }

    #[tokio::test]
    #[cfg_attr(
        all(miri, target_os = "macos"),
        ignore = "Miri does not support Tokio's kqueue I/O driver on macOS"
    )]
    async fn batch_work_item_execution_keeps_item_errors_as_results() {
        let WorkItemRun::Executed(execution) = execute_work_item(
            &TestRunner::new(false, 30, false, false, false, None),
            WorkItem::Error {
                name: "case.gctf".to_string(),
                message: "invalid data".to_string(),
            },
            std::collections::HashMap::new(),
            0,
            1.0,
            false,
        )
        .await
        else {
            panic!("error work items must be executed");
        };

        assert_eq!(execution.results.len(), 1);
        assert_eq!(execution.results[0].name, "case.gctf");
        assert_eq!(execution.results[0].status, crate::state::TestStatus::Fail);
        assert!(execution.descriptor_capture.is_none());
    }

    #[cfg(not(miri))]
    #[test]
    fn planning_expands_only_selected_dataset_files_and_counts_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let selected = dir.path().join("selected");
        let other = dir.path().join("other");
        std::fs::create_dir_all(&selected).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            selected.join("_setup.gctf"),
            "--- ENDPOINT ---\ntest.Service/Setup\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();
        std::fs::write(
            selected.join("rows.gctf"),
            "--- ENDPOINT ---\ntest.Service/Rows\n\n--- DATASET ---\n- id: a\n- id: b\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();
        std::fs::write(
            other.join("ignored.gctf"),
            "--- ENDPOINT ---\ntest.Service/Ignored\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
        )
        .unwrap();

        let plan = plan_batch(
            std::slice::from_ref(&selected),
            &BatchTestRunOptions::default(),
        )
        .unwrap();

        assert_eq!(plan.work_items.len(), 2);
        assert!(
            plan.work_items
                .iter()
                .all(|item| matches!(item, WorkItem::Row { .. }))
        );
        assert_eq!(plan.fixture_count, 1);
        assert_eq!(plan.active_dirs, [selected].into_iter().collect());
    }
}
