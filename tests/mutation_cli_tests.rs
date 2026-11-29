use clap::Parser;
use grpctestify::cli::args::Cli;

#[test]
fn mutation_mode_is_explicitly_opted_in() {
    let ordinary = Cli::try_parse_from(["grpctestify", "run", "tests/example.gctf"])
        .unwrap()
        .get_run_args()
        .mutation;
    assert!(!ordinary);

    let parsed = Cli::try_parse_from(["grpctestify", "run", "--mutation", "tests/example.gctf"]);

    assert!(
        parsed.unwrap().get_run_args().mutation,
        "run should accept the opt-in mutation flag"
    );
}
