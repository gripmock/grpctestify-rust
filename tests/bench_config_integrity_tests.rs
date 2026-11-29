#![cfg(not(miri))]

#[path = "support/mod.rs"]
mod support;

use support::cli_command;

#[test]
fn bench_rejects_malformed_integer_and_float_options() {
    let dir = tempfile::tempdir().unwrap();
    for (key, value) in [("concurrency", "many"), ("max_rps", "fast")] {
        let file = dir.path().join(format!("{key}.gctf"));
        std::fs::write(
            &file,
            format!(
                "--- ADDRESS ---\nlocalhost:1\n\n--- ENDPOINT ---\ngrpc.health.v1.Health/Check\n\n--- BENCH ---\nmode: fixed\nrequests: 1\n{key}: {value}\n\n--- REQUEST ---\n{{}}\n\n--- RESPONSE partial ---\n{{}}\n"
            ),
        )
        .unwrap();

        let output = cli_command()
            .args(["bench", &file.to_string_lossy()])
            .output()
            .unwrap();

        assert!(!output.status.success(), "{key} unexpectedly passed");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("BENCH.{key}")),
            "expected an option-specific diagnostic for {key}: {stderr}"
        );
    }
}
