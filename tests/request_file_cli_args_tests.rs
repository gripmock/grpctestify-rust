use clap::Parser;
use grpctestify::cli::args::Cli;

#[test]
fn request_file_environment_options_accept_repeated_cli_variables() {
    let cli = Cli::try_parse_from([
        "grpctestify",
        "run",
        "--env-file",
        "http-client.env.json",
        "--private-env-file",
        "http-client.private.env.json",
        "--env",
        "dev",
        "--variable",
        "host=example.test",
        "--variable",
        "region=eu",
        "-P",
        "token=secret",
        "requests.http",
    ]);

    assert!(cli.is_ok(), "{cli:?}");
}
