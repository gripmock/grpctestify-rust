use std::process::Command;

#[test]
fn hook_logs_leave_stdout_reports_valid() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hook-logs.http");
    std::fs::write(
        &file,
        "< {% client.log('hook-marker'); client.global.set('path', '/health'); %}\n\
         GET http://127.0.0.1:1{{path}}\n\
         > {% throw new Error('dry-run must skip this hook'); %}\n",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .args([
            "run",
            "--parallel",
            "1",
            "--progress",
            "none",
            "--stream",
            "--dry-run",
        ])
        .arg(&file)
        .output()
        .expect("run CLI");

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().filter(|line| !line.is_empty()).collect();
    assert!(!lines.is_empty());
    for line in lines {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("hook-marker"),
        "hook log is written to stderr"
    );
}
