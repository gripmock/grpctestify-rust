use anyhow::{Context, Result, bail};
use prost::Message;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

pub fn run(args: &crate::cli::args::ReplayArgs) -> Result<()> {
    let root = args
        .bundle
        .canonicalize()
        .with_context(|| format!("cannot open replay bundle {}", args.bundle.display()))?;
    if !root.is_dir() {
        bail!("replay bundle must be a directory");
    }
    let manifest_path = root.join("manifest.json");
    let manifest: Value = serde_json::from_slice(
        &std::fs::read(&manifest_path).context("bundle is missing manifest.json")?,
    )
    .context("manifest.json is not valid JSON")?;
    if manifest["schema_version"].as_u64() != Some(1) {
        bail!("unsupported replay bundle schema version");
    }

    let recorded_version = manifest["runtime"]["grpctestify_version"]
        .as_str()
        .context("manifest is missing runtime.grpctestify_version")?;
    if recorded_version != env!("CARGO_PKG_VERSION") {
        if !args.allow_version_drift {
            bail!(
                "grpctestify version differs: bundle uses {recorded_version}, current version is {}; pass --allow-version-drift to continue",
                env!("CARGO_PKG_VERSION")
            );
        }
        eprintln!(
            "Warning: replaying bundle from grpctestify {recorded_version} with version {}",
            env!("CARGO_PKG_VERSION")
        );
    }

    let project_environment = crate::serve::project::project_variables(
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    );
    for name in manifest["required_environment"]
        .as_array()
        .context("manifest has no required_environment array")?
        .iter()
        .filter_map(Value::as_str)
    {
        if std::env::var_os(name).is_none() && !project_environment.contains_key(name) {
            bail!("required environment variable is missing: {name}");
        }
    }

    if let Some(scenario) = manifest["scenario"].as_str() {
        validate_file(&root, scenario)?;
    } else {
        bail!("bundle has no captured scenario");
    }
    for artifact in ["descriptors", "fixtures"] {
        if let Some(entries) = manifest[artifact].as_array() {
            for (index, entry) in entries.iter().enumerate() {
                let file = entry["file"]
                    .as_str()
                    .with_context(|| format!("{artifact} entry has no file"))?;
                let path = validate_file(&root, file)?;
                if artifact == "descriptors" {
                    let expected = entry["sha256"]
                        .as_str()
                        .context("descriptor entry has no SHA-256")?;
                    let bytes = std::fs::read(&path)?;
                    let actual = digest(&bytes);
                    if actual != expected {
                        bail!("descriptor digest mismatch for {file}");
                    }
                    prost_types::FileDescriptorSet::decode(bytes.as_slice())
                        .with_context(|| format!("descriptor set is invalid: {file}"))?;
                } else if entry["order"].as_u64() != Some(index as u64 + 1) {
                    bail!("fixture order is invalid for {file}");
                }
            }
        }
    }
    if let Some(dataset) = manifest["dataset"].as_object() {
        let file = dataset["file"].as_str().context("dataset has no file")?;
        let path = validate_file(&root, file)?;
        validate_dataset_row(&path, &manifest["dataset"])?;
        match manifest["dataset"]["source_mode"].as_str() {
            Some("external") => {
                let source_name = manifest["dataset"]["source_name"]
                    .as_str()
                    .context("external dataset has no source_name")?;
                if Path::new(file).file_stem().and_then(|stem| stem.to_str()) != Some(source_name) {
                    bail!("external dataset file does not match its source_name");
                }
            }
            Some("scenario") => {
                let scenario_file = manifest["scenario"]
                    .as_str()
                    .context("manifest has no scenario")?;
                let scenario_path = validate_file(&root, scenario_file)?;
                validate_inline_dataset(&scenario_path, &path)?;
            }
            _ => bail!("dataset has an unsupported source_mode"),
        }
    }

    let status = manifest["status"]
        .as_str()
        .context("manifest has no status")?;
    if status != "complete" {
        let missing = manifest["missing_inputs"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "unspecified inputs".to_string());
        bail!("bundle is incomplete; missing inputs: {missing}");
    }

    let argv = manifest["replay_argv"]
        .as_array()
        .context("complete bundle has no replay_argv array")?;
    if argv.is_empty() {
        bail!("complete bundle has an empty replay_argv");
    }
    let command = argv
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value
                .as_str()
                .context("replay_argv must contain only strings")
                .map(|argument| {
                    let argument = if index + 1 == argv.len() && argument == "." {
                        args.bundle.to_string_lossy().into_owned()
                    } else {
                        argument.to_string()
                    };
                    let sanitized = crate::failure_bundle::redact_text(&argument, "replay_argv").0;
                    shell_quote(&sanitized)
                })
        })
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    println!("{command}");
    execute_bundle(&root, &manifest)
}

fn execute_bundle(root: &Path, manifest: &Value) -> Result<()> {
    let temporary = tempfile::tempdir().context("cannot create replay workspace")?;
    let scenario_ref = manifest["scenario"]
        .as_str()
        .context("manifest has no scenario")?;
    let scenario_source = validate_file(root, scenario_ref)?;
    let scenario_dir = temporary.path().join("scenario");
    std::fs::create_dir_all(&scenario_dir)?;
    let scenario_name = Path::new(scenario_ref)
        .file_name()
        .context("scenario reference has no file name")?;
    let scenario_path = scenario_dir.join(scenario_name);
    std::fs::copy(scenario_source, &scenario_path)?;

    let mut descriptor_path = None;
    if let Some(descriptor) = manifest["descriptors"]
        .as_array()
        .and_then(|values| values.first())
    {
        let reference = descriptor["file"]
            .as_str()
            .context("descriptor has no file")?;
        let source = validate_file(root, reference)?;
        let directory = temporary.path().join("descriptors");
        std::fs::create_dir_all(&directory)?;
        let destination = directory.join(
            Path::new(reference)
                .file_name()
                .context("descriptor reference has no file name")?,
        );
        std::fs::copy(source, &destination)?;
        descriptor_path = Some(destination);
    }

    let fixtures = manifest["fixtures"]
        .as_array()
        .context("manifest has no fixtures array")?;
    for fixture in fixtures {
        let reference = fixture["file"].as_str().context("fixture has no file")?;
        let source = validate_file(root, reference)?;
        let extension = Path::new(reference)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("gctf");
        std::fs::copy(source, scenario_dir.join(format!("_setup.{extension}")))?;
    }

    rewrite_descriptor(&scenario_path, descriptor_path.as_deref())?;
    for fixture in fixtures {
        let reference = fixture["file"].as_str().context("fixture has no file")?;
        let extension = Path::new(reference)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("gctf");
        rewrite_descriptor(
            &scenario_dir.join(format!("_setup.{extension}")),
            descriptor_path.as_deref(),
        )?;
    }

    let parameters = &manifest["parameters"];
    let mut child = Command::new(std::env::current_exe()?);
    child
        .arg("run")
        .arg(&scenario_path)
        .arg("--protocol")
        .arg(parameters["protocol"].as_str().unwrap_or("grpc"))
        .arg("--timeout")
        .arg(
            parameters["timeout_seconds"]
                .as_u64()
                .unwrap_or(30)
                .to_string(),
        )
        .arg("--retry")
        .arg(parameters["retry"].as_u64().unwrap_or(0).to_string())
        .arg("--retry-delay")
        .arg(
            parameters["retry_delay_seconds"]
                .as_f64()
                .unwrap_or(1.0)
                .to_string(),
        )
        .arg("--parallel")
        .arg("1")
        .current_dir(std::env::current_dir()?);
    if manifest["dataset"]["source_mode"].as_str() == Some("external") {
        let file = manifest["dataset"]["file"]
            .as_str()
            .context("external dataset has no file")?;
        child.arg("--data").arg(validate_file(root, file)?);
    }
    if parameters["no_retry"].as_bool() == Some(true) {
        child.arg("--no-retry");
    }
    if parameters["no_assert"].as_bool() == Some(true) {
        child.arg("--no-assert");
    }
    if parameters["snapshot"].as_bool() == Some(true) {
        child.arg("--write");
    }
    let status = child.status().context("could not start replayed test")?;
    if !status.success() {
        bail!("replayed test exited with status {status}");
    }
    Ok(())
}

fn validate_dataset_row(path: &Path, dataset: &Value) -> Result<()> {
    let contents = std::fs::read_to_string(path).context("cannot read captured dataset row")?;
    let mut rows = contents.lines().filter(|line| !line.trim().is_empty());
    let row: Value = serde_json::from_str(rows.next().context("captured dataset contains no row")?)
        .context("captured dataset row is invalid JSON")?;
    if rows.next().is_some() {
        bail!("captured dataset must contain exactly one row");
    }
    let expected: serde_json::Map<String, Value> = dataset["values"]
        .as_array()
        .context("dataset has no values")?
        .iter()
        .map(|pair| {
            let key = pair[0]
                .as_str()
                .context("dataset value key is not a string")?
                .to_string();
            Ok((key, pair[1].clone()))
        })
        .collect::<Result<_>>()?;
    if row != Value::Object(expected) {
        bail!("captured dataset row does not match manifest values");
    }
    Ok(())
}

fn validate_inline_dataset(scenario: &Path, row_file: &Path) -> Result<()> {
    let mut document =
        crate::parser::parse_gctf(scenario).context("cannot parse captured scenario dataset")?;
    let row: Value = serde_json::from_str(
        std::fs::read_to_string(row_file)?
            .lines()
            .next()
            .context("captured dataset row is empty")?,
    )?;
    let mut current = &mut document;
    loop {
        for section in &mut current.sections {
            if section.section_type == crate::parser::ast::SectionType::Dataset {
                let crate::parser::ast::SectionContent::Rows(rows) = &section.content else {
                    bail!("captured DATASET section is not row-based");
                };
                if rows.as_slice() != [row] {
                    bail!("captured DATASET section does not contain the selected row");
                }
                return Ok(());
            }
        }
        match current.next_document.as_deref_mut() {
            Some(next) => current = next,
            None => bail!("captured scenario has no DATASET section"),
        }
    }
}

fn rewrite_descriptor(path: &Path, descriptor: Option<&Path>) -> Result<()> {
    let Some(descriptor) = descriptor else {
        return Ok(());
    };
    let mut document = crate::parser::parse_gctf(path)
        .with_context(|| format!("cannot parse replay scenario {}", path.display()))?;
    let mut current = &mut document;
    loop {
        let proto_index = current
            .sections
            .iter()
            .position(|section| section.section_type == crate::parser::ast::SectionType::Proto);
        let proto_index = if let Some(index) = proto_index {
            index
        } else {
            current.sections.push(crate::parser::ast::Section {
                section_type: crate::parser::ast::SectionType::Proto,
                content: crate::parser::ast::SectionContent::KeyValues(Default::default()),
                ..Default::default()
            });
            current.sections.len() - 1
        };
        let section = &mut current.sections[proto_index];
        let crate::parser::ast::SectionContent::KeyValues(values) = &mut section.content else {
            bail!("replay PROTO section is not a key-value map");
        };
        values.clear();
        values.insert(
            "descriptor".to_string(),
            descriptor.to_string_lossy().to_string(),
        );
        match current.next_document.as_deref_mut() {
            Some(next) => current = next,
            None => break,
        }
    }
    std::fs::write(path, crate::parser::serialize_gctf(&document))?;
    Ok(())
}

fn validate_file(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative_path = Path::new(relative);
    if relative_path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        bail!("bundle artifact path is not a safe relative path: {relative}");
    }
    let path = root
        .join(relative_path)
        .canonicalize()
        .with_context(|| format!("bundle artifact is missing: {relative}"))?;
    if !path.starts_with(root) || !path.is_file() {
        bail!("bundle artifact escapes the bundle or is not a file: {relative}");
    }
    Ok(path)
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn shell_quote(value: &str) -> String {
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_./:=+-".contains(&byte))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn rejects_manifest_paths_that_escape_bundle() {
        let root = tempfile::tempdir().unwrap();
        assert!(validate_file(root.path(), "../outside").is_err());
        assert!(validate_file(root.path(), "/etc/passwd").is_err());
    }

    #[test]
    fn shell_quotes_recorded_arguments() {
        assert_eq!(shell_quote("--address"), "--address");
        assert_eq!(shell_quote("token value"), "'token value'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "regex-based secret redaction is prohibitively slow under Miri"
    )]
    fn replay_redacts_recorded_secret() {
        let sanitized = crate::failure_bundle::redact_text(
            "authorization: Bearer replay-secret",
            "replay_argv",
        )
        .0;
        assert!(!sanitized.contains("replay-secret"));
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn incomplete_bundle_is_rejected_before_replay() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("scenario")).unwrap();
        std::fs::write(root.path().join("scenario/case.gctf"), "REQUEST\n{}\n").unwrap();
        std::fs::write(
            root.path().join("manifest.json"),
            serde_json::json!({
                "schema_version": 1,
                "status": "incomplete",
                "scenario": "scenario/case.gctf",
                "descriptors": [],
                "fixtures": [],
                "dataset": null,
                "runtime": {"grpctestify_version": env!("CARGO_PKG_VERSION")},
                "required_environment": [],
                "missing_inputs": ["replay command"]
            })
            .to_string(),
        )
        .unwrap();
        let error = run(&crate::cli::args::ReplayArgs {
            bundle: root.path().to_path_buf(),
            allow_version_drift: false,
        })
        .unwrap_err();
        assert!(error.to_string().contains("bundle is incomplete"));
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn validates_the_single_selected_inline_dataset_row() {
        let root = tempfile::tempdir().unwrap();
        let scenario = root.path().join("scenario.gctf");
        let row = root.path().join("row.ndjson");
        std::fs::write(
            &scenario,
            "--- REQUEST ---\n{}\n\n--- DATASET ---\n- id: 7\n  active: true\n",
        )
        .unwrap();
        std::fs::write(&row, "{\"id\":7,\"active\":true}\n").unwrap();
        validate_inline_dataset(&scenario, &row).unwrap();
        std::fs::write(
            &scenario,
            "--- REQUEST ---\n{}\n\n--- DATASET ---\n- id: 8\n",
        )
        .unwrap();
        assert!(validate_inline_dataset(&scenario, &row).is_err());
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn external_dataset_row_has_exactly_one_typed_record() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("users.ndjson");
        std::fs::write(&file, "{\"id\":7,\"active\":true}\n").unwrap();
        let manifest = serde_json::json!({
            "values": [["id", 7], ["active", true]]
        });
        validate_dataset_row(&file, &manifest).unwrap();
        std::fs::write(&file, "{\"id\":7,\"active\":true}\n{\"id\":8}\n").unwrap();
        assert!(validate_dataset_row(&file, &manifest).is_err());
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn rejects_unsupported_manifest_before_reading_artifacts() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("manifest.json"), r#"{"schema_version":2}"#).unwrap();
        let error = run(&crate::cli::args::ReplayArgs {
            bundle: root.path().to_path_buf(),
            allow_version_drift: true,
        })
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported replay bundle schema")
        );
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn version_drift_requires_explicit_override() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("manifest.json"),
            serde_json::json!({
                "schema_version": 1,
                "runtime": {"grpctestify_version": "0.0.0"},
                "required_environment": []
            })
            .to_string(),
        )
        .unwrap();
        let error = run(&crate::cli::args::ReplayArgs {
            bundle: root.path().to_path_buf(),
            allow_version_drift: false,
        })
        .unwrap_err();
        assert!(error.to_string().contains("version differs"));
        let error = run(&crate::cli::args::ReplayArgs {
            bundle: root.path().to_path_buf(),
            allow_version_drift: true,
        })
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("bundle has no captured scenario")
        );
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn replay_uses_the_captured_descriptor_file() {
        let root = tempfile::tempdir().unwrap();
        let scenario = root.path().join("case.gctf");
        let descriptor = root.path().join("schema.bin");
        std::fs::write(
            &scenario,
            "--- ADDRESS ---\n127.0.0.1:1\n\n--- ENDPOINT ---\npkg.Svc/Call\n\n--- REQUEST ---\n{}\n",
        )
        .unwrap();
        let bytes = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some("service.proto".to_string()),
                ..Default::default()
            }],
        }
        .encode_to_vec();
        std::fs::write(&descriptor, bytes).unwrap();
        rewrite_descriptor(&scenario, Some(&descriptor)).unwrap();
        let document = crate::parser::parse_gctf(&scenario).unwrap();
        let config = document.get_proto_config().unwrap();
        assert_eq!(config["descriptor"], descriptor.to_string_lossy());
        assert!(!config.contains_key("files"));
    }

    #[cfg(not(miri))]
    #[test]
    #[cfg_attr(miri, ignore)]
    fn rejects_tampered_descriptors_and_out_of_order_fixtures() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("scenario")).unwrap();
        std::fs::create_dir(root.path().join("descriptors")).unwrap();
        std::fs::create_dir(root.path().join("fixtures")).unwrap();
        std::fs::write(
            root.path().join("scenario/case.httf"),
            "--- ADDRESS ---\nhttp://localhost\n",
        )
        .unwrap();
        std::fs::write(root.path().join("descriptors/schema.bin"), "changed").unwrap();
        std::fs::write(
            root.path().join("fixtures/setup.gctf"),
            "--- REQUEST ---\n{}\n",
        )
        .unwrap();
        let manifest = serde_json::json!({
            "schema_version": 1,
            "status": "incomplete",
            "scenario": "scenario/case.httf",
            "descriptors": [{"file":"descriptors/schema.bin", "sha256":"00"}],
            "fixtures": [{"file":"fixtures/setup.gctf", "order":2}],
            "dataset": null,
            "runtime": {"grpctestify_version": env!("CARGO_PKG_VERSION")},
            "required_environment": [],
            "missing_inputs": ["external prerequisite"]
        });
        std::fs::write(root.path().join("manifest.json"), manifest.to_string()).unwrap();
        let error = run(&crate::cli::args::ReplayArgs {
            bundle: root.path().to_path_buf(),
            allow_version_drift: false,
        })
        .unwrap_err();
        assert!(error.to_string().contains("descriptor digest mismatch"));

        let mut manifest = manifest;
        manifest["descriptors"] = serde_json::json!([]);
        std::fs::write(root.path().join("manifest.json"), manifest.to_string()).unwrap();
        let error = run(&crate::cli::args::ReplayArgs {
            bundle: root.path().to_path_buf(),
            allow_version_drift: false,
        })
        .unwrap_err();
        assert!(error.to_string().contains("fixture order is invalid"));
    }
}
