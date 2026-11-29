use std::path::{Path, PathBuf};

use grpctestify::application::workspace::write_test_file;

#[test]
fn writes_new_test_content_inside_the_workspace() {
    let workspace = tempfile::tempdir().expect("workspace");
    let written = write_test_file(
        workspace.path(),
        Path::new("tests/new.gctf"),
        "test content",
        false,
    )
    .expect("write test");

    assert_eq!(written, PathBuf::from("tests/new.gctf"));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join(&written)).expect("written content"),
        "test content"
    );
}

#[test]
fn rejects_path_traversal_without_writing_outside_the_workspace() {
    let workspace = tempfile::tempdir().expect("workspace");
    let outside = workspace
        .path()
        .parent()
        .expect("parent")
        .join("escape.gctf");

    let result = write_test_file(
        workspace.path(),
        Path::new("../escape.gctf"),
        "outside",
        false,
    );

    assert!(result.is_err());
    assert!(!outside.exists());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_escape_without_changing_the_target() {
    use std::os::unix::fs::symlink;

    let workspace = tempfile::tempdir().expect("workspace");
    let outside = tempfile::tempdir().expect("outside");
    let target = outside.path().join("existing.gctf");
    std::fs::write(&target, "original").expect("target");
    symlink(&target, workspace.path().join("linked.gctf")).expect("symlink");

    let result = write_test_file(
        workspace.path(),
        Path::new("linked.gctf"),
        "replacement",
        true,
    );

    assert!(result.is_err());
    assert_eq!(
        std::fs::read_to_string(target).expect("target content"),
        "original"
    );
}

#[test]
fn refuses_existing_files_without_changing_them() {
    let workspace = tempfile::tempdir().expect("workspace");
    let target = workspace.path().join("existing.gctf");
    std::fs::write(&target, "original").expect("target");

    let result = write_test_file(
        workspace.path(),
        Path::new("existing.gctf"),
        "replacement",
        false,
    );

    assert!(result.is_err());
    assert_eq!(
        std::fs::read_to_string(target).expect("target content"),
        "original"
    );
}

#[test]
fn replaces_existing_test_content_only_when_overwrite_is_allowed() {
    let workspace = tempfile::tempdir().expect("workspace");
    let target = workspace.path().join("existing.gctf");
    std::fs::write(&target, "original").expect("target");

    write_test_file(
        workspace.path(),
        Path::new("existing.gctf"),
        "replacement",
        true,
    )
    .expect("overwrite test");

    assert_eq!(
        std::fs::read_to_string(target).expect("target content"),
        "replacement"
    );
}
