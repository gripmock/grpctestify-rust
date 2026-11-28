use crate::diagnostics::{Diagnostic, DiagnosticSeverity};
use crate::grpc::TlsConfig;
use anyhow::Result;

pub mod bench;
pub mod bench_aggregate;
pub mod bench_compare;
pub mod call;
pub mod call_line;
pub mod check;
pub mod docs;
pub mod explain;
pub mod fmt;
pub mod gen_grpcurl;
pub mod graph;
pub mod grpcurl;
pub mod health;
pub mod index_cmd;
pub mod inspect;
pub mod list;
pub mod lsp;
pub mod mcp;
pub mod plugins;
pub mod query_cmd;
pub mod reflect;
pub mod replay;
pub mod run;
pub mod scaffold;
pub mod serve;

pub use bench::handle_bench;
pub use call::handle_call;
pub use check::handle_check;
pub use docs::handle_docs;
pub use explain::handle_explain;
pub use fmt::handle_fmt;
pub use gen_grpcurl::handle_gen;
pub use graph::handle_graph;
pub use grpcurl::{GrpcurlOutput, build_grpcurl_command, handle_grpcurl};
pub use health::handle_health;
pub use index_cmd::handle_index;
pub use inspect::handle_inspect;
pub use list::handle_list;
pub use lsp::handle_lsp;
pub use mcp::handle_mcp;
pub use plugins::{
    handle_plugins_info, handle_plugins_install, handle_plugins_list, handle_plugins_remove,
    handle_plugins_search, handle_plugins_update, handle_plugins_upgrade,
};
pub use query_cmd::handle_query;
pub use reflect::handle_reflect;
pub use replay::run as replay_bundle;
pub use run::run_tests;
pub use scaffold::handle_scaffold;
pub use serve::handle_play;

pub fn tls_config_from_flags(
    ca_cert_path: Option<String>,
    client_cert_path: Option<String>,
    client_key_path: Option<String>,
    insecure_skip_verify: bool,
) -> TlsConfig {
    TlsConfig {
        ca_cert_path,
        client_cert_path,
        client_key_path,
        server_name: None,
        insecure_skip_verify,
    }
}

pub fn print_diagnostic(diagnostic: &Diagnostic) {
    let severity_str = match diagnostic.severity {
        DiagnosticSeverity::Error => "ERROR",
        DiagnosticSeverity::Warning => "WARNING",
        DiagnosticSeverity::Information => "INFO",
        DiagnosticSeverity::Hint => "HINT",
    };

    eprintln!(
        "[{}] {}: {}",
        severity_str,
        diagnostic.code.as_str(),
        diagnostic.message
    );

    if let Some(context) = &diagnostic.context {
        eprintln!("  {}", context);
    }

    if !diagnostic.suggestions.is_empty() {
        eprintln!();
        eprintln!("Suggestions:");
        for suggestion in &diagnostic.suggestions {
            eprintln!("  - {}", suggestion);
        }
    }
}

pub fn handle_completion(shell_type: &str) -> Result<()> {
    use clap::CommandFactory;
    use clap_complete::{Shell, generate};

    let shell = match shell_type.to_lowercase().as_str() {
        "bash" => Shell::Bash,
        "zsh" => Shell::Zsh,
        "fish" => Shell::Fish,
        "elvish" => Shell::Elvish,
        "powershell" => Shell::PowerShell,
        _ => {
            anyhow::bail!(
                "Unsupported shell: {}. Supported: bash, zsh, fish, elvish, powershell",
                shell_type
            );
        }
    };

    let mut cmd = crate::cli::Cli::command();
    let name = cmd.get_name().to_string();
    let mut stdout = std::io::stdout();

    generate(shell, &mut cmd, name, &mut stdout);

    Ok(())
}

pub fn truncate_str(s: &str, max_len: usize) -> String {
    if max_len < 3 || s.len() <= max_len {
        s.to_string()
    } else {
        format!("{}...", &s[..max_len - 3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_str_short_string_unchanged() {
        assert_eq!(truncate_str("hi", 10), "hi");
    }

    #[test]
    fn truncate_str_exact_length_unchanged() {
        assert_eq!(truncate_str("hello", 5), "hello");
    }

    #[test]
    fn truncate_str_long_string_truncated() {
        assert_eq!(truncate_str("hello world", 8), "hello...");
    }

    #[test]
    fn truncate_str_max_len_less_than_3_returns_original() {
        assert_eq!(truncate_str("hello", 2), "hello");
        assert_eq!(truncate_str("hello", 0), "hello");
    }
}
