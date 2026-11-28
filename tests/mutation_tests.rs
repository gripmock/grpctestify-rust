use grpctestify::mutation::{MutationOutcome, MutationReport, MutationResult, generate_mutants};

#[test]
fn comparison_mutants_are_deterministic_and_leave_source_unchanged_for_all_families() {
    let fixtures = [
        ("test.gctf", include_str!("fixtures/mutation/basic.gctf")),
        ("test.httf", include_str!("fixtures/mutation/basic.httf")),
        ("test.apif", include_str!("fixtures/mutation/basic.apif")),
    ];
    for (path, source) in fixtures {
        let extension = path.rsplit('.').next().unwrap();

        let mutants = generate_mutants(source, path).unwrap();
        let repeated = generate_mutants(source, path).unwrap();

        assert_eq!(mutants.len(), 1, "{extension} should support comparisons");
        assert_eq!(mutants[0].id, repeated[0].id);
        assert_eq!(
            mutants[0].line,
            source
                .lines()
                .position(|line| line == ".status == 200")
                .unwrap()
                + 1
        );
        assert_eq!(mutants[0].column, 9);
        assert_eq!(mutants[0].operator, "==");
        assert_eq!(mutants[0].replacement, "!=");
        assert_eq!(
            mutants[0].source,
            source.replacen(".status == 200", ".status != 200", 1)
        );
        assert_eq!(source, include_fixture(extension));
    }
}

fn include_fixture(extension: &str) -> &'static str {
    match extension {
        "gctf" => include_str!("fixtures/mutation/basic.gctf"),
        "httf" => include_str!("fixtures/mutation/basic.httf"),
        "apif" => include_str!("fixtures/mutation/basic.apif"),
        _ => unreachable!(),
    }
}

#[test]
fn unsupported_assertion_operators_do_not_generate_mutants() {
    let mutants = generate_mutants("--- ASSERTS ---\n.status matches /ok/\n", "test.gctf").unwrap();

    assert!(mutants.is_empty());
}

#[test]
fn each_comparison_in_multiple_assertions_gets_a_distinct_single_change() {
    let source = "--- ASSERTS ---\n.a > 1\n.b == 2\n";
    let mutants = generate_mutants(source, "test.gctf").unwrap();

    assert_eq!(mutants.len(), 2);
    assert_ne!(mutants[0].id, mutants[1].id);
    assert_eq!(mutants[0].source, source.replace(".a > 1", ".a >= 1"));
    assert_eq!(mutants[1].source, source.replace(".b == 2", ".b != 2"));
    assert_eq!((mutants[0].line, mutants[0].column), (2, 4));
    assert_eq!((mutants[1].line, mutants[1].column), (3, 4));
}

#[test]
fn every_supported_comparison_has_its_boundary_mutation() {
    let source = concat!(
        "--- ASSERTS ---\n",
        ".a == 1\n",
        ".b != 1\n",
        ".c > 1\n",
        ".d >= 1\n",
        ".e < 1\n",
        ".f <= 1\n",
    );
    let mutants = generate_mutants(source, "test.gctf").unwrap();
    let operators: Vec<_> = mutants
        .iter()
        .map(|mutant| (mutant.operator.as_str(), mutant.replacement.as_str()))
        .collect();

    assert_eq!(
        operators,
        [
            ("==", "!="),
            ("!=", "=="),
            (">", ">="),
            (">=", ">"),
            ("<", "<="),
            ("<=", "<"),
        ]
    );
    let other_path = generate_mutants(source, "other.gctf").unwrap();
    assert_ne!(mutants[0].id, other_path[0].id);
}

#[test]
fn mutation_score_counts_only_killed_and_survived_mutants() {
    let mutant = generate_mutants("--- ASSERTS ---\n.x == 1\n", "test.gctf")
        .unwrap()
        .remove(0);
    let report = MutationReport::new(vec![
        MutationResult {
            mutant: mutant.clone(),
            outcome: MutationOutcome::Killed("assertion failed".into()),
        },
        MutationResult {
            mutant: mutant.clone(),
            outcome: MutationOutcome::Survived,
        },
        MutationResult {
            mutant: mutant.clone(),
            outcome: MutationOutcome::TimedOut,
        },
        MutationResult {
            mutant: mutant.clone(),
            outcome: MutationOutcome::Invalid("parse error".into()),
        },
        MutationResult {
            mutant,
            outcome: MutationOutcome::NotRun,
        },
    ]);

    assert_eq!(report.score_inputs(), (1, 2));
    assert_eq!(report.score(), Some(0.5));
    assert_eq!(report.counts(), (1, 1, 1, 1, 1));
}

#[test]
fn mutation_score_is_unavailable_without_scoreable_mutants() {
    let report = MutationReport::new(vec![MutationResult {
        mutant: generate_mutants("--- ASSERTS ---\n.x == 1\n", "test.gctf")
            .unwrap()
            .remove(0),
        outcome: MutationOutcome::Invalid("invalid".into()),
    }]);

    assert_eq!(report.score_inputs(), (0, 0));
    assert_eq!(report.score(), None);
}
