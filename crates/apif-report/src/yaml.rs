use super::Reporter;
use crate::{ReportView, tool_name, tool_version};
use anyhow::{Context, Result};
use apif_state::TestResults;
use serde::Serialize;
use std::fs::File;
use std::path::PathBuf;

pub struct YamlReporter {
    output_path: PathBuf,
}

impl YamlReporter {
    pub fn new(output_path: PathBuf) -> Self {
        Self { output_path }
    }
}

#[derive(Serialize)]
struct YamlReportContext {
    tool: String,
    version: String,
    generated_at: i64,
}

#[derive(Serialize)]
struct YamlReport<'a> {
    #[serde(flatten)]
    report: ReportView<'a>,
    report_context: YamlReportContext,
}

impl Reporter for YamlReporter {
    fn on_suite_end(&self, results: &TestResults) -> Result<()> {
        let mut file = File::create(&self.output_path).with_context(|| {
            format!(
                "Failed to create YAML report file: {}",
                self.output_path.display()
            )
        })?;

        let report = YamlReport {
            report: ReportView::from_results(results),
            report_context: YamlReportContext {
                tool: tool_name().to_string(),
                version: tool_version().to_string(),
                generated_at: apif_cfg_runtime::now_timestamp(),
            },
        };

        yaml_serde::to_writer(&mut file, &report)
            .context("Failed to serialize test results to YAML")?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_reporter_new() {
        let reporter = YamlReporter::new(PathBuf::from("test.yaml"));
        assert_eq!(reporter.output_path.to_str(), Some("test.yaml"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn yaml_reporter_lifecycle() {
        use crate::Reporter;
        use apif_state::TestResult;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test_output.yaml");
        let reporter = YamlReporter::new(path.clone());
        reporter.on_test_start("test1");
        let pass = TestResult::pass("test1.gctf", 100, Some(50));
        reporter.on_test_end("test1", &pass);
        let results = apif_state::TestResults::new();
        assert!(reporter.on_suite_end(&results).is_ok());
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn yaml_report_declares_its_schema_and_serializes_shared_details() {
        use apif_state::{TestMeta, TestResult};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.yaml");
        let reporter = YamlReporter::new(path.clone());
        let mut results = TestResults::new();
        results.add(TestResult::pass_with_meta(
            "sample.gctf",
            10,
            None,
            TestMeta {
                name: Some("sample".into()),
                ..Default::default()
            },
        ));
        reporter.on_suite_end(&results).unwrap();

        let content = std::fs::read_to_string(path).unwrap();
        let report: serde_json::Value = yaml_serde::from_str(&content).unwrap();
        assert_eq!(report["format"].as_str(), Some(crate::REPORT_FORMAT));
        assert_eq!(
            report["schema_version"].as_u64(),
            Some(crate::REPORT_SCHEMA_VERSION.into())
        );
        assert_eq!(report["summary"]["total"].as_u64(), Some(1));
        assert_eq!(
            report["tests"][0]["metadata"]["name"].as_str(),
            Some("sample")
        );
    }
}
