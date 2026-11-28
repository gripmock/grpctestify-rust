use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

pub fn write_test_file(
    workspace: &Path,
    relative_path: &Path,
    content: &str,
    overwrite: bool,
) -> Result<PathBuf> {
    let root = workspace
        .canonicalize()
        .context("failed to resolve workspace root")?;
    if !root.is_dir() {
        bail!("workspace root is not a directory");
    }

    let components: Vec<_> = relative_path.components().collect();
    let Some((name, parents)) = components.split_last() else {
        bail!("test path must be workspace-relative and contain no traversal components");
    };
    if components
        .iter()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        bail!("test path must be workspace-relative and contain no traversal components");
    }

    let mut parent = root.clone();
    for component in parents {
        let next = parent.join(component.as_os_str());
        match std::fs::symlink_metadata(&next) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                parent = next.canonicalize().context("failed to resolve test path")?;
                if !parent.starts_with(&root) || !parent.is_dir() {
                    bail!("test path escapes the workspace or is not a directory");
                }
            }
            Ok(metadata) if metadata.is_dir() => parent = next,
            Ok(_) => bail!("test path parent is not a directory"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&next).context("failed to create test directory")?;
                parent = next;
            }
            Err(error) => return Err(error).context("failed to inspect test path"),
        }
    }

    let parent = parent
        .canonicalize()
        .context("failed to resolve test directory")?;
    if !parent.starts_with(&root) {
        bail!("test path escapes the workspace");
    }

    let target = parent.join(name.as_os_str());
    let target = match std::fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let resolved = target
                .canonicalize()
                .context("test path is a dangling symbolic link")?;
            if !resolved.starts_with(&root) {
                bail!("test path escapes the workspace");
            }
            if !overwrite {
                bail!("test file already exists");
            }
            if !resolved.is_file() {
                bail!("test path is not a file");
            }
            resolved
        }
        Ok(metadata) => {
            if !overwrite {
                bail!("test file already exists");
            }
            if !metadata.is_file() {
                bail!("test path is not a file");
            }
            target
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => target,
        Err(error) => return Err(error).context("failed to inspect test path"),
    };

    if overwrite && target.exists() {
        std::fs::write(&target, content).context("failed to write test file")?;
    } else {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .context("failed to create test file")?;
        std::io::Write::write_all(&mut file, content.as_bytes())
            .context("failed to write test file")?;
    }

    Ok(relative_path.to_path_buf())
}
