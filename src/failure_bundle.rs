use crate::cli::args::RunArgs;
use anyhow::{Context, Result};
use prost::Message;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
struct Manifest<'a> {
    schema_version: u32,
    status: &'static str,
    failure: Failure<'a>,
    scenario: Option<String>,
    dataset: Option<Dataset>,
    seed: Option<u64>,
    descriptors: Vec<DescriptorRef>,
    fixtures: Vec<FixtureRef>,
    runtime: Runtime,
    parameters: Parameters<'a>,
    required_environment: Vec<String>,
    redaction_rules: Vec<String>,
    redactions: Vec<String>,
    missing_inputs: Vec<&'static str>,
    replay_argv: Vec<String>,
}

#[derive(Serialize)]
struct Failure<'a> {
    test: &'a str,
    reason: String,
}

#[derive(Serialize)]
struct Dataset {
    file: String,
    source_mode: &'static str,
    source_name: Option<String>,
    row: usize,
    values: Vec<(String, serde_json::Value)>,
}

#[derive(Serialize)]
struct DescriptorRef {
    file: String,
    sha256: String,
    source: String,
}

#[derive(Serialize)]
struct FixtureRef {
    file: String,
    order: usize,
    source: String,
}

#[derive(Serialize)]
struct Runtime {
    grpctestify_version: &'static str,
    executable_sha256: Option<String>,
    build_target_triple: &'static str,
    rust_compiler_version: &'static str,
    cargo_lock_sha256: String,
    host_os: &'static str,
    host_arch: &'static str,
}

#[derive(Serialize)]
struct Parameters<'a> {
    source: &'static str,
    effective_runtime: Option<serde_json::Value>,
    protocol: &'a str,
    timeout_seconds: u64,
    retry: u32,
    retry_delay_seconds: f64,
    no_retry: bool,
    workers: usize,
    sort: &'a str,
    dry_run: bool,
    no_assert: bool,
    snapshot: bool,
}

pub(crate) struct FailureBundleInput<'a> {
    pub(crate) output: &'a Path,
    pub(crate) result: &'a crate::state::TestResult,
    pub(crate) dataset_row: Option<&'a std::collections::HashMap<String, serde_json::Value>>,
    pub(crate) effective_runtime: Option<&'a serde_json::Value>,
    pub(crate) descriptor_capture: Option<&'a Vec<(String, Vec<u8>)>>,
    pub(crate) setup_fixtures: &'a [PathBuf],
    pub(crate) setup_descriptor_capture: Option<&'a Vec<(String, Vec<u8>)>>,
    pub(crate) project_environment: &'a std::collections::HashMap<String, serde_json::Value>,
    pub(crate) args: &'a RunArgs,
    pub(crate) workers: usize,
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn safe_name(name: &str) -> String {
    digest(name.as_bytes())[..16].to_string()
}

#[expect(
    clippy::expect_used,
    reason = "redaction regexes are fixed source literals, never user input"
)]
pub(crate) fn redact_text(input: &str, artifact: &str) -> (String, Vec<String>) {
    let re = regex::Regex::new(
        r#"(?i)(["']?[\w.-]*(?:password|passwd|secret|token|api[_-]?key|authorization|cookie|credential)[\w.-]*["']?[ \t]*:[ \t]*)(?:"(?:\\.|[^"\\])*"|'[^']*'|Bearer[ \t]+[A-Za-z0-9._~+/-]+=*|[^,\s}\]]+)"#,
    )
    .expect("constant redaction expression");
    let mut paths: Vec<String> = re
        .find_iter(input)
        .map(|matched| {
            let line = input[..matched.start()]
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count()
                + 1;
            format!("{artifact}:line:{line}")
        })
        .collect();
    let mut redacted = re.replace_all(input, "$1\"[REDACTED]\"").into_owned();
    let assignment = regex::Regex::new(
        r"(?i)\b(password|passwd|secret|token|api[_-]?key|authorization|cookie|credential)(\s*=\s*)[^&;,\s]+",
    )
    .expect("constant assignment redaction expression");
    if assignment.is_match(&redacted) {
        paths.push(format!("{artifact}:credential-assignment"));
        redacted = assignment
            .replace_all(&redacted, "$1$2[REDACTED]")
            .into_owned();
    }
    let bearer = regex::Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/-]+=*")
        .expect("constant bearer redaction expression");
    if bearer.is_match(&redacted) {
        paths.push(format!("{artifact}:bearer-token"));
        redacted = bearer
            .replace_all(&redacted, "Bearer [REDACTED]")
            .into_owned();
    }
    (redacted, paths)
}

fn source_path(test_name: &str) -> PathBuf {
    PathBuf::from(
        test_name
            .split_once("#[")
            .map_or(test_name, |(path, _)| path),
    )
}

fn reduce_dataset(
    document: &mut crate::parser::ast::GctfDocument,
    row: &serde_json::Value,
) -> bool {
    let mut current = document;
    loop {
        for section in &mut current.sections {
            if section.section_type == crate::parser::ast::SectionType::Dataset
                && let crate::parser::ast::SectionContent::Rows(rows) = &mut section.content
            {
                *rows = vec![row.clone()];
                return true;
            }
        }
        match current.next_document.as_deref_mut() {
            Some(next) => current = next,
            None => return false,
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "the placeholder regex is a fixed source literal"
)]
fn collect_required_environment(
    source: &str,
    project_environment: &std::collections::HashMap<String, serde_json::Value>,
    required: &mut std::collections::BTreeSet<String>,
) {
    let placeholders = regex::Regex::new(r"\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}")
        .expect("constant environment placeholder expression");
    for capture in placeholders.captures_iter(source) {
        if let Some(name) = capture.get(1).map(|value| value.as_str())
            && project_environment.contains_key(name)
        {
            required.insert(name.to_string());
        }
    }
}

fn document_address_missing(path: &Path) -> bool {
    crate::parser::parse_gctf(path)
        .ok()
        .is_some_and(|document| {
            document
                .first_section(crate::parser::ast::SectionType::Address)
                .is_none()
        })
}

pub(crate) fn write_failed(input: FailureBundleInput<'_>) -> Result<PathBuf> {
    let FailureBundleInput {
        output,
        result,
        dataset_row,
        effective_runtime,
        descriptor_capture,
        setup_fixtures,
        setup_descriptor_capture,
        project_environment,
        args,
        workers,
    } = input;
    let redaction_rules = parse_redaction_rules(&args.failure_bundle_redact)?;
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create bundle directory {}", output.display()))?;
    let base_name = safe_name(&result.name);
    let mut final_path = output.join(&base_name);
    let mut suffix = 1;
    while final_path.exists() {
        final_path = output.join(format!("{base_name}-{suffix}"));
        suffix += 1;
    }
    let staging = tempfile::Builder::new()
        .prefix(".failure-bundle-")
        .tempdir_in(output)
        .context("failed to create bundle staging directory")?;
    let root = staging.path();
    for dir in ["scenario", "data", "descriptors", "fixtures"] {
        std::fs::create_dir(root.join(dir))?;
    }

    let mut missing = Vec::new();
    let mut redactions = Vec::new();
    let mut required_environment = std::collections::BTreeSet::new();
    let (dataset_source_mode, dataset_source_name) = if args.data.is_some() {
        let name = args
            .data
            .as_ref()
            .and_then(|path| path.file_stem())
            .and_then(|name| name.to_str())
            .map(str::to_string);
        ("external", name)
    } else {
        ("scenario", None)
    };
    let source_prefix = if dataset_source_mode == "external" {
        dataset_source_name
            .as_deref()
            .map(|name| format!("{name}."))
            .unwrap_or_default()
    } else {
        "dataset.".to_string()
    };
    let mut row_value = dataset_row.map(|row| {
        let fields = row
            .iter()
            .map(|(key, value)| {
                (
                    key.strip_prefix(&source_prefix).unwrap_or(key).to_string(),
                    value.clone(),
                )
            })
            .collect();
        serde_json::Value::Object(fields)
    });
    if let Some(value) = row_value.as_mut() {
        *value = redact_value("row", value, "data/row.ndjson", &mut redactions);
        apply_data_rules(value, &redaction_rules, &mut redactions);
    }

    let path = source_path(&result.name);
    let (scenario_ref, scenario_redaction_unsupported) = {
        if path.is_file() {
            let source = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read scenario {}", path.display()))?;
            collect_required_environment(&source, project_environment, &mut required_environment);
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("test");
            let scenario_ref = format!("scenario/scenario.{extension}");
            if let Ok(mut document) = crate::parser::parse_gctf(&path) {
                if dataset_source_mode == "scenario"
                    && let Some(row_value) = row_value.as_ref()
                    && !reduce_dataset(&mut document, row_value)
                {
                    missing.push("selected dataset row could not be applied to the scenario");
                }
                sanitize_document(&mut document, &redaction_rules, "scenario", &mut redactions)?;
                std::fs::write(
                    root.join(&scenario_ref),
                    crate::parser::serialize_gctf(&document),
                )?;
                (Some(scenario_ref), false)
            } else {
                let unsupported = has_multiline_sensitive_value(&source)
                    || redaction_rules.iter().any(|rule| rule[0] == "scenario");
                let (sanitized, found) = redact_text(&source, &scenario_ref);
                redactions.extend(found);
                if unsupported {
                    (None, true)
                } else {
                    std::fs::write(root.join(&scenario_ref), sanitized)?;
                    (Some(scenario_ref), false)
                }
            }
        } else {
            (None, false)
        }
    };

    let mut fixture_refs = Vec::new();
    for (index, fixture_path) in setup_fixtures.iter().enumerate() {
        let source = std::fs::read_to_string(fixture_path)
            .with_context(|| format!("failed to read setup fixture {}", fixture_path.display()))?;
        collect_required_environment(&source, project_environment, &mut required_environment);
        let extension = fixture_path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("test");
        let file = format!("fixtures/setup-{:04}.{extension}", index + 1);
        let fixture_source = fixture_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let (fixture_source, source_redactions) =
            redact_text(&fixture_source, "manifest.fixtures.source");
        redactions.extend(source_redactions);
        if let Ok(mut document) = crate::parser::parse_gctf(fixture_path) {
            sanitize_document(
                &mut document,
                &redaction_rules,
                &format!("fixtures/{index}"),
                &mut redactions,
            )?;
            std::fs::write(root.join(&file), crate::parser::serialize_gctf(&document))?;
            fixture_refs.push(FixtureRef {
                file,
                order: index + 1,
                source: fixture_source,
            });
        } else if has_multiline_sensitive_value(&source)
            || redaction_rules
                .iter()
                .any(|rule| rule.first().is_some_and(|part| part == "fixtures"))
        {
            missing.push("setup fixture could not be safely sanitized");
        } else {
            let (sanitized, found) = redact_text(&source, &file);
            redactions.extend(found);
            std::fs::write(root.join(&file), sanitized)?;
            fixture_refs.push(FixtureRef {
                file,
                order: index + 1,
                source: fixture_source,
            });
        }
    }

    let row = if let Some(row_value) = row_value {
        let mut values: Vec<_> = row_value
            .as_object()
            .context("sanitized dataset row is not an object")?
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        values.sort_by(|left, right| left.0.cmp(&right.0));
        let row = result
            .name
            .split("#[row=")
            .nth(1)
            .and_then(|tail| tail.split_whitespace().next())
            .and_then(|n| n.parse::<usize>().ok())
            .map(|n| n + 1)
            .unwrap_or(1);
        let file = if dataset_source_mode == "external" {
            let safe_name = dataset_source_name.as_ref().filter(|name| {
                !name.is_empty()
                    && *name != "."
                    && *name != ".."
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
            });
            if let Some(name) = safe_name {
                format!("data/{name}.ndjson")
            } else {
                missing.push("external dataset source name cannot be replayed safely");
                "data/row.ndjson".to_string()
            }
        } else {
            "data/row.ndjson".to_string()
        };
        let row_json: serde_json::Map<_, _> = values.iter().cloned().collect();
        std::fs::write(
            root.join(&file),
            format!("{}\n", serde_json::to_string(&row_json)?),
        )?;
        Some(Dataset {
            file,
            source_mode: dataset_source_mode,
            source_name: dataset_source_name,
            row,
            values,
        })
    } else {
        None
    };

    let mut descriptors = Vec::new();
    let mut captures = descriptor_capture.cloned().unwrap_or_default();
    captures.extend(setup_descriptor_capture.cloned().unwrap_or_default());
    if !captures.is_empty() {
        let mut files = std::collections::BTreeMap::new();
        let mut sources = std::collections::BTreeSet::new();
        for (source, bytes) in captures {
            sources.insert(source);
            let set = prost_types::FileDescriptorSet::decode(bytes.as_slice());
            let Ok(set) = set else {
                missing.push("descriptor could not be decoded");
                continue;
            };
            if has_credential_markers(&set) {
                missing.push("descriptor contains credential-like markers");
                continue;
            }
            for descriptor in set.file {
                let Some(name) = descriptor.name.clone() else {
                    missing.push("descriptor file has no name");
                    continue;
                };
                if files
                    .get(&name)
                    .is_some_and(|current| current != &descriptor)
                {
                    missing.push("captured descriptor closures conflict");
                    continue;
                }
                files.insert(name, descriptor);
            }
        }
        if !files.is_empty() {
            let bytes = prost_types::FileDescriptorSet {
                file: files.into_values().collect(),
            }
            .encode_to_vec();
            let hash = digest(&bytes);
            let file = format!("descriptors/{hash}.bin");
            std::fs::write(root.join(&file), &bytes)?;
            let (source, source_redactions) = redact_text(
                &sources.into_iter().collect::<Vec<_>>().join("; "),
                "manifest.descriptors.source",
            );
            redactions.extend(source_redactions);
            descriptors.push(DescriptorRef {
                file,
                sha256: hash,
                source,
            });
        }
    } else if crate::parser::ast::Family::of(&path.to_string_lossy())
        != crate::parser::ast::Family::Httf
    {
        missing.push("resolved descriptor set");
    }
    if scenario_ref.is_none() {
        missing.push("scenario source file");
    }
    if scenario_redaction_unsupported {
        missing.push("scenario omitted because required redactions could not be applied safely");
    }
    if dataset_row.is_none() && result.name.contains("#[row=") {
        missing.push("selected dataset row");
    }
    if effective_runtime.is_none() {
        missing.push("effective runtime settings could not be resolved");
    }
    if let Ok(document) = crate::parser::parse_gctf(&path)
        && document
            .first_section(crate::parser::ast::SectionType::Tls)
            .is_some()
    {
        missing.push("TLS prerequisites are not captured");
    }
    let executable_sha256 = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read(p).ok())
        .map(|bytes| digest(&bytes));
    let identifier = path.to_string_lossy().to_string();
    let identifier = redact_text(&identifier, "manifest.failure.test").0;
    let (reason, reason_redactions) = redact_text(
        result.error_message.as_deref().unwrap_or("test failed"),
        "manifest.failure.reason",
    );
    redactions.extend(reason_redactions);
    if !redactions.is_empty() {
        missing.push("redacted values may be required to reproduce the failure");
    }
    if document_address_missing(&path)
        && (project_environment.contains_key("GRPCTESTIFY_ADDRESS")
            || project_environment.contains_key("GRPC_ADDRESS")
            || std::env::var_os("GRPCTESTIFY_ADDRESS").is_some())
    {
        if project_environment.contains_key("GRPCTESTIFY_ADDRESS") {
            required_environment.insert("GRPCTESTIFY_ADDRESS".to_string());
        }
        if project_environment.contains_key("GRPC_ADDRESS") {
            required_environment.insert("GRPC_ADDRESS".to_string());
        }
        if std::env::var_os("GRPCTESTIFY_ADDRESS").is_some() {
            required_environment.insert("GRPCTESTIFY_ADDRESS".to_string());
        }
    }
    let manifest = Manifest {
        schema_version: 1,
        status: if missing.is_empty() {
            "complete"
        } else {
            "incomplete"
        },
        failure: Failure {
            test: &identifier,
            reason,
        },
        scenario: scenario_ref,
        dataset: row,
        seed: None,
        descriptors,
        fixtures: fixture_refs,
        runtime: Runtime {
            grpctestify_version: env!("CARGO_PKG_VERSION"),
            executable_sha256,
            build_target_triple: env!("GRPCTESTIFY_BUILD_TARGET"),
            rust_compiler_version: env!("GRPCTESTIFY_RUSTC_VERSION"),
            cargo_lock_sha256: digest(include_bytes!("../Cargo.lock")),
            host_os: std::env::consts::OS,
            host_arch: std::env::consts::ARCH,
        },
        parameters: Parameters {
            source: "CLI values plus resolved runtime settings",
            effective_runtime: effective_runtime.map(|value| {
                redact_value(
                    "runtime",
                    value,
                    "manifest.parameters.effective_runtime",
                    &mut redactions,
                )
            }),
            protocol: &args.protocol,
            timeout_seconds: args.timeout,
            retry: args.retry,
            retry_delay_seconds: args.retry_delay,
            no_retry: args.no_retry,
            workers,
            sort: &args.sort,
            dry_run: args.dry_run,
            no_assert: args.no_assert,
            snapshot: args.write,
        },
        required_environment: required_environment.into_iter().collect(),
        redaction_rules: args.failure_bundle_redact.clone(),
        redactions,
        missing_inputs: missing,
        replay_argv: vec![
            "grpctestify".to_string(),
            "replay".to_string(),
            ".".to_string(),
        ],
    };
    std::fs::write(
        root.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    let summary = serde_json::json!({
        "test": identifier,
        "reason": manifest.failure.reason,
        "missing_inputs": manifest.missing_inputs,
    });
    std::fs::write(
        root.join("failure-summary.json"),
        serde_json::to_vec_pretty(&summary)?,
    )?;
    std::fs::rename(staging.path(), &final_path)
        .with_context(|| format!("failed to publish bundle {}", final_path.display()))?;
    Ok(final_path)
}

fn sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace(['_', '-'], "");
    [
        "password",
        "passwd",
        "secret",
        "token",
        "apikey",
        "authorization",
        "cookie",
        "credential",
    ]
    .iter()
    .any(|needle| key.contains(needle))
}

fn redact_value(
    key: &str,
    value: &serde_json::Value,
    path: &str,
    redactions: &mut Vec<String>,
) -> serde_json::Value {
    if sensitive_key(key) {
        redactions.push(path.to_string());
        return serde_json::Value::String("[REDACTED]".to_string());
    }
    match value {
        serde_json::Value::Object(object) => serde_json::Value::Object(
            object
                .iter()
                .map(|(child_key, child_value)| {
                    let child_path = format!("{path}.{child_key}");
                    (
                        child_key.clone(),
                        redact_value(child_key, child_value, &child_path, redactions),
                    )
                })
                .collect(),
        ),
        serde_json::Value::Array(array) => serde_json::Value::Array(
            array
                .iter()
                .enumerate()
                .map(|(index, child)| {
                    redact_value(key, child, &format!("{path}[{index}]"), redactions)
                })
                .collect(),
        ),
        serde_json::Value::String(string) => {
            let (sanitized, found) = redact_text(string, path);
            redactions.extend(found);
            serde_json::Value::String(sanitized)
        }
        _ => value.clone(),
    }
}

fn parse_redaction_rules(rules: &[String]) -> Result<Vec<Vec<String>>> {
    rules
        .iter()
        .map(|rule| {
            let parts: Vec<_> = rule
                .split('/')
                .skip(1)
                .map(|part| part.replace("~1", "/").replace("~0", "~"))
                .collect();
            let supported = parts.first().is_some_and(|root| root == "scenario")
                && parts.len() >= 2
                || parts.first().is_some_and(|root| root == "fixtures")
                    && parts.len() >= 4
                || parts.first().is_some_and(|root| root == "data")
                    && parts.get(1).is_some_and(|row| row == "row")
                    && parts.len() >= 3;
            let valid_escapes = rule.split('/').skip(1).all(|part| {
                let mut chars = part.chars();
                while let Some(ch) = chars.next() {
                    if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
                        return false;
                    }
                }
                true
            });
            if !rule.starts_with('/')
                || !supported
                || !valid_escapes
                || parts.iter().any(String::is_empty)
            {
                anyhow::bail!(
                    "invalid failure-bundle redaction path '{rule}'; expected /scenario/<section>/..., /fixtures/<index>/<section>/..., or /data/row/..."
                );
            }
            Ok(parts)
        })
        .collect()
}

pub fn validate_redaction_rules(rules: &[String]) -> Result<()> {
    parse_redaction_rules(rules).map(|_| ())
}

fn apply_data_rules(
    value: &mut serde_json::Value,
    rules: &[Vec<String>],
    redactions: &mut Vec<String>,
) {
    for rule in rules.iter().filter(|rule| rule[0] == "data") {
        apply_json_pointer(value, &rule[2..], "data/row", redactions);
    }
}

fn apply_json_pointer(
    value: &mut serde_json::Value,
    parts: &[String],
    path: &str,
    redactions: &mut Vec<String>,
) -> bool {
    if parts.is_empty() {
        *value = serde_json::Value::String("[REDACTED]".to_string());
        redactions.push(path.to_string());
        return true;
    }
    let part = &parts[0];
    match value {
        serde_json::Value::Object(object) => {
            let keys: Vec<_> = object
                .keys()
                .filter(|key| part == "*" || *key == part)
                .cloned()
                .collect();
            let mut matched = false;
            for key in keys {
                let child_path = format!("{path}/{key}");
                if parts.len() == 1 {
                    object.insert(key, serde_json::Value::String("[REDACTED]".to_string()));
                    redactions.push(child_path);
                    matched = true;
                } else if let Some(child) = object.get_mut(&key) {
                    matched |= apply_json_pointer(child, &parts[1..], &child_path, redactions);
                }
            }
            matched
        }
        serde_json::Value::Array(array) => {
            let indices: Vec<_> = if part == "*" {
                (0..array.len()).collect()
            } else {
                part.parse::<usize>()
                    .ok()
                    .filter(|index| *index < array.len())
                    .into_iter()
                    .collect()
            };
            let mut matched = false;
            for index in indices {
                let child_path = format!("{path}/{index}");
                if parts.len() == 1 {
                    array[index] = serde_json::Value::String("[REDACTED]".to_string());
                    redactions.push(child_path);
                    matched = true;
                } else {
                    matched |=
                        apply_json_pointer(&mut array[index], &parts[1..], &child_path, redactions);
                }
            }
            matched
        }
        _ => false,
    }
}

fn sanitize_document(
    document: &mut crate::parser::ast::GctfDocument,
    rules: &[Vec<String>],
    artifact_root: &str,
    redactions: &mut Vec<String>,
) -> Result<()> {
    let mut current = document;
    let mut index = 0;
    loop {
        for section in &mut current.sections {
            let section_name = section.section_type.as_str();
            let artifact = format!("{artifact_root}/{index}/{section_name}");
            let Some(mut value) = section_value(&section.content) else {
                continue;
            };
            value = redact_value(section_name, &value, &artifact, redactions);
            for rule in rules.iter().filter(|rule| {
                (artifact_root == "scenario"
                    && rule[0] == "scenario"
                    && (rule[1] == "*" || rule[1].eq_ignore_ascii_case(section_name)))
                    || (artifact_root.starts_with("fixtures/")
                        && rule[0] == "fixtures"
                        && (rule[1] == "*"
                            || rule[1] == artifact_root.trim_start_matches("fixtures/")
                            || rule[1]
                                == artifact_root
                                    .trim_start_matches("fixtures/")
                                    .parse::<usize>()
                                    .unwrap_or(usize::MAX)
                                    .to_string())
                        && (rule[2] == "*" || rule[2].eq_ignore_ascii_case(section_name)))
            }) {
                let offset = if artifact_root == "scenario" { 2 } else { 3 };
                apply_json_pointer(&mut value, &rule[offset..], &artifact, redactions);
            }
            restore_section_value(&mut section.content, value)?;
        }
        match current.next_document.as_deref_mut() {
            Some(next) => {
                current = next;
                index += 1;
            }
            None => break,
        }
    }
    Ok(())
}

fn section_value(content: &crate::parser::ast::SectionContent) -> Option<serde_json::Value> {
    use crate::parser::ast::SectionContent;
    match content {
        SectionContent::Single(value) => Some(serde_json::Value::String(value.clone())),
        SectionContent::Json(value) => Some(value.clone()),
        SectionContent::JsonLines(values) => Some(serde_json::Value::Array(values.clone())),
        SectionContent::KeyValues(values) | SectionContent::Extract(values) => {
            serde_json::to_value(values).ok()
        }
        SectionContent::Assertions(values) => serde_json::to_value(values).ok(),
        SectionContent::Meta(value) => serde_json::to_value(value).ok(),
        SectionContent::Rows(values) => Some(serde_json::Value::Array(values.clone())),
        SectionContent::Empty => None,
    }
}

fn restore_section_value(
    content: &mut crate::parser::ast::SectionContent,
    value: serde_json::Value,
) -> Result<()> {
    use crate::parser::ast::SectionContent;
    match content {
        SectionContent::Single(current) => {
            *current = value.as_str().unwrap_or("[REDACTED]").to_string();
        }
        SectionContent::Json(current) => *current = value,
        SectionContent::JsonLines(current) | SectionContent::Rows(current) => {
            *current = serde_json::from_value(value)?;
        }
        SectionContent::KeyValues(current) | SectionContent::Extract(current) => {
            *current = serde_json::from_value(value)?;
        }
        SectionContent::Assertions(current) => *current = serde_json::from_value(value)?,
        SectionContent::Meta(current) => *current = serde_json::from_value(value)?,
        SectionContent::Empty => {}
    }
    Ok(())
}

#[expect(
    clippy::expect_used,
    reason = "the redaction regex is a fixed source literal"
)]
fn has_multiline_sensitive_value(input: &str) -> bool {
    let re = regex::Regex::new(
        r#"(?im)^[ \t]*["']?[\w.-]*(?:password|passwd|secret|token|api[_-]?key|authorization|cookie|credential)[\w.-]*["']?[ \t]*:[ \t]*(?:\{|\[)?[ \t]*$"#,
    )
    .expect("constant redaction expression");
    re.is_match(input)
}

fn has_credential_markers(set: &prost_types::FileDescriptorSet) -> bool {
    let encoded = set.encode_to_vec();
    let searchable = String::from_utf8_lossy(&encoded).to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "bearer ",
    ]
    .iter()
    .any(|marker| searchable.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(miri))]
    use clap::Parser;
    use std::collections::HashMap;

    #[test]
    #[cfg_attr(
        miri,
        ignore = "regex-based secret redaction is prohibitively slow under Miri"
    )]
    fn redaction_preserves_json_shape_and_recurses_through_values() {
        let input = r#"{"api_token":"scenario-secret","keep":"value"}"#;
        let (sanitized, redactions) = redact_text(input, "scenario/test.gctf");
        assert!(sanitized.contains(r#""keep":"value""#));
        assert!(!sanitized.contains("scenario-secret"));
        assert_eq!(redactions, vec!["scenario/test.gctf:line:1"]);

        let value = serde_json::json!({"profile": {"password": "dataset-secret", "name": "Ada"}});
        let mut paths = Vec::new();
        let sanitized = redact_value("row", &value, "data/row.ndjson:row", &mut paths);
        assert_eq!(sanitized["profile"]["password"], "[REDACTED]");
        assert_eq!(sanitized["profile"]["name"], "Ada");
        assert_eq!(paths, vec!["data/row.ndjson:row.profile.password"]);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "descriptor redaction checks are prohibitively slow under Miri"
    )]
    fn nested_secret_blocks_are_omitted_and_descriptor_markers_are_rejected() {
        assert!(has_multiline_sensitive_value(
            "credentials:\n  token:\n    value: x"
        ));
        assert!(!has_multiline_sensitive_value("password: cleartext"));
        let clean = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some("service.proto".to_string()),
                ..Default::default()
            }],
        };
        assert!(!has_credential_markers(&clean));
        let sensitive = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some("token_service.proto".to_string()),
                ..Default::default()
            }],
        };
        assert!(has_credential_markers(&sensitive));
    }

    #[test]
    fn json_pointer_rules_support_wildcards_and_reject_unsupported_paths() {
        let rules = parse_redaction_rules(&[
            "/data/row/users/*/email".to_string(),
            "/scenario/REQUEST/records/0/id".to_string(),
        ])
        .unwrap();
        let mut value = serde_json::json!({
            "users": [{"email": "one@example.test"}, {"email": "two@example.test"}]
        });
        let mut records = Vec::new();
        apply_data_rules(&mut value, &rules, &mut records);
        assert_eq!(value["users"][0]["email"], "[REDACTED]");
        assert_eq!(value["users"][1]["email"], "[REDACTED]");
        assert!(parse_redaction_rules(&["/environment/SECRET".to_string()]).is_err());
        assert!(parse_redaction_rules(&["/data/row/a~2b".to_string()]).is_err());
    }

    #[test]
    fn environment_capture_records_names_without_values() {
        let environment =
            HashMap::from([("API_TOKEN".to_string(), serde_json::json!("private-value"))]);
        let mut required = std::collections::BTreeSet::new();
        collect_required_environment(
            "REQUEST\n{\"token\":\"{{API_TOKEN}}\"}\n",
            &environment,
            &mut required,
        );
        assert_eq!(required.into_iter().collect::<Vec<_>>(), ["API_TOKEN"]);
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn failure_bundle_keeps_typed_rows_and_hashes_descriptor_artifacts() {
        let temp = tempfile::tempdir().unwrap();
        let scenario_path = temp.path().join("case.gctf");
        let setup_path = temp.path().join("_setup.gctf");
        std::fs::write(
            &setup_path,
            "REQUEST\n{\"host\":\"internal\",\"api_token\":\"setup-secret\"}\n",
        )
        .unwrap();
        std::fs::write(
            &scenario_path,
            "REQUEST\n{\"api_token\":\"scenario-secret\",\"name\":\"Ada\"}\n\n--- DATASET ---\n- count: 7\n  record:\n    password: row-secret\n",
        )
        .unwrap();
        let test_name = format!("{}#[row=0]", scenario_path.display());
        let result = crate::state::TestResult::fail(
            test_name.clone(),
            "authorization: Bearer failure-secret".to_string(),
            3,
            None,
        );
        let row = HashMap::from([
            ("count".to_string(), serde_json::json!(7)),
            (
                "record".to_string(),
                serde_json::json!({"password": "row-secret"}),
            ),
        ]);
        let args = crate::cli::Cli::try_parse_from([
            "grpctestify",
            "--failure-bundle-dir",
            "bundles",
            "--failure-bundle-redact",
            "/data/row/count",
            "--failure-bundle-redact",
            "/scenario/REQUEST/name",
            "--failure-bundle-redact",
            "/fixtures/0/REQUEST/host",
        ])
        .unwrap()
        .run_args;
        let descriptor_bytes = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some("service.proto".to_string()),
                ..Default::default()
            }],
        }
        .encode_to_vec();
        let descriptor_capture = vec![("reflection".to_string(), descriptor_bytes)];

        let bundle = write_failed(FailureBundleInput {
            output: &temp.path().join("bundles"),
            result: &result,
            dataset_row: Some(&row),
            effective_runtime: Some(&serde_json::json!({
                "timeout_seconds": {"value": 30, "source": "cli_defaults"},
                "retry": {"value": 0, "source": "cli_defaults"}
            })),
            descriptor_capture: Some(&descriptor_capture),
            setup_fixtures: &[setup_path],
            setup_descriptor_capture: None,
            project_environment: &HashMap::new(),
            args: &args,
            workers: 1,
        })
        .unwrap();

        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["status"], "incomplete");
        assert!(manifest["seed"].is_null());
        assert_eq!(manifest["fixtures"][0]["order"], 1);
        let fixture_path = bundle.join(manifest["fixtures"][0]["file"].as_str().unwrap());
        let fixture = std::fs::read_to_string(fixture_path).unwrap();
        assert!(!fixture.contains("setup-secret"));
        assert!(!fixture.contains("internal"));
        assert_eq!(manifest["dataset"]["row"], 1);
        assert_eq!(manifest["dataset"]["source_mode"], "scenario");
        assert_eq!(
            manifest["parameters"]["effective_runtime"]["timeout_seconds"]["value"],
            30
        );
        let count = manifest["dataset"]["values"]
            .as_array()
            .unwrap()
            .iter()
            .find(|pair| pair[0] == "count")
            .unwrap();
        assert_eq!(count[1], "[REDACTED]");
        assert_eq!(manifest["scenario"], "scenario/scenario.gctf");
        assert_eq!(manifest["descriptors"][0]["source"], "reflection");
        let descriptor_file = manifest["descriptors"][0]["file"].as_str().unwrap();
        assert!(descriptor_file.contains(manifest["descriptors"][0]["sha256"].as_str().unwrap()));
        let contents = std::fs::read_to_string(bundle.join("scenario/scenario.gctf")).unwrap();
        assert!(!contents.contains("scenario-secret"));
        assert!(!contents.contains("Ada"));
        assert!(!manifest.to_string().contains("row-secret"));
        assert!(!manifest.to_string().contains("failure-secret"));
        assert_eq!(manifest["redaction_rules"].as_array().unwrap().len(), 3);

        let saved_scenario =
            crate::parser::parse_gctf(&bundle.join("scenario/scenario.gctf")).unwrap();
        let saved_rows = saved_scenario
            .first_section(crate::parser::ast::SectionType::Dataset)
            .and_then(|section| match &section.content {
                crate::parser::ast::SectionContent::Rows(rows) => Some(rows),
                _ => None,
            })
            .unwrap();
        assert_eq!(saved_rows.len(), 1);
        assert_eq!(saved_rows[0]["count"], "[REDACTED]");
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn external_dataset_bundle_keeps_source_name_and_one_typed_row() {
        let temp = tempfile::tempdir().unwrap();
        let scenario_path = temp.path().join("case.httf");
        std::fs::write(
            &scenario_path,
            "--- ADDRESS ---\nhttp://127.0.0.1:1\n\n--- ENDPOINT ---\nGET /users/{{users.id}}\n",
        )
        .unwrap();
        let name = format!("{}#[row=0 users.id=7]", scenario_path.display());
        let result = crate::state::TestResult::fail(name, "test failed".to_string(), 1, None);
        let args = crate::cli::Cli::try_parse_from([
            "grpctestify",
            "--data",
            "users.csv",
            "--failure-bundle-dir",
            "bundles",
        ])
        .unwrap()
        .run_args;
        let row = HashMap::from([
            ("users.id".to_string(), serde_json::json!(7)),
            ("users.active".to_string(), serde_json::json!(true)),
        ]);
        let bundle = write_failed(FailureBundleInput {
            output: &temp.path().join("bundles"),
            result: &result,
            dataset_row: Some(&row),
            effective_runtime: Some(&serde_json::json!({"timeout_seconds": {"value": 30}})),
            descriptor_capture: None,
            setup_fixtures: &[],
            setup_descriptor_capture: None,
            project_environment: &HashMap::new(),
            args: &args,
            workers: 1,
        })
        .unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(bundle.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["status"], "complete");
        assert_eq!(manifest["dataset"]["source_mode"], "external");
        assert_eq!(manifest["dataset"]["source_name"], "users");
        assert_eq!(manifest["dataset"]["file"], "data/users.ndjson");
        assert_eq!(manifest["dataset"]["values"][0][0], "active");
        assert_eq!(manifest["dataset"]["values"][1][0], "id");
        let rows = std::fs::read_to_string(bundle.join("data/users.ndjson")).unwrap();
        assert_eq!(rows, "{\"active\":true,\"id\":7}\n");
    }
}
