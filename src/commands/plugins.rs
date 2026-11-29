#![allow(clippy::unwrap_used, clippy::expect_used)]

use anyhow::{Context, Result, bail};
use apif_plugins::marketplace::{
    self, InstallSource, LockedFile, LockedPlugin, Lockfile, VersionSpec,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::cli::args::{
    PluginsInfoArgs, PluginsInstallArgs, PluginsListArgs, PluginsRemoveArgs, PluginsSearchArgs,
    PluginsUpgradeArgs,
};
use std::io::Write;

fn target_plugins_dir(global: bool) -> Result<PathBuf> {
    if global {
        apif_plugins::rhai_plugin::user_plugin_dir()
            .context("cannot resolve a user-global plugin directory ($HOME/%USERPROFILE% not set)")
    } else {
        Ok(apif_plugins::rhai_plugin::project_plugin_dir())
    }
}

fn catalog_cache_path() -> Result<PathBuf> {
    apif_plugins::rhai_plugin::user_plugin_dir()
        .map(|dir| dir.join("catalog.yaml"))
        .context("cannot resolve the official plugin catalogue cache ($HOME/%USERPROFILE% not set)")
}

fn write_catalog_cache(path: &Path, yaml: &str) -> Result<marketplace::PluginCatalog> {
    let catalog = marketplace::parse_catalog(yaml).map_err(anyhow::Error::msg)?;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("catalog cache path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(yaml.as_bytes())?;
    staged.persist(path).map_err(|e| e.error)?;
    Ok(catalog)
}

fn read_catalog_cache() -> Result<marketplace::PluginCatalog> {
    let path = catalog_cache_path()?;
    let yaml = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "official catalogue cache is missing at {}; run `grpctestify plugins update`",
            path.display()
        )
    })?;
    marketplace::parse_catalog(&yaml).map_err(anyhow::Error::msg)
}

fn matching_catalog_plugins<'a>(
    catalog: &'a marketplace::PluginCatalog,
    query: &str,
) -> Vec<&'a marketplace::CatalogPlugin> {
    let query = query.to_lowercase();
    catalog
        .plugins
        .iter()
        .filter(|plugin| {
            plugin.name.to_lowercase().contains(&query)
                || plugin.description.to_lowercase().contains(&query)
        })
        .collect()
}

fn find_catalog_plugin(name: &str) -> Result<marketplace::CatalogPlugin> {
    let path = catalog_cache_path()?;
    if !path.exists() {
        handle_plugins_update()?;
    }
    let catalog = read_catalog_cache()?;
    catalog
        .plugins
        .into_iter()
        .find(|plugin| plugin.name == name)
        .ok_or_else(|| anyhow::anyhow!("{name:?} is not in the official plugin catalogue"))
}

pub fn handle_plugins_update() -> Result<()> {
    const CATALOG_URL: &str = "https://github.com/gripmock/grpctestify-plugins.git";
    let temp = tempfile::tempdir()?;
    let repo = clone_shallow(CATALOG_URL, temp.path(), None)?;
    let work_dir = repo
        .workdir()
        .ok_or_else(|| anyhow::anyhow!("clone of official plugin catalogue has no working tree"))?;
    let yaml = std::fs::read_to_string(work_dir.join("catalog.yaml"))
        .context("official catalogue is missing catalog.yaml")?;
    let path = catalog_cache_path()?;
    let catalog = write_catalog_cache(&path, &yaml)?;
    println!(
        "updated official plugin catalogue ({} plugins)",
        catalog.plugins.len()
    );
    Ok(())
}

pub fn handle_plugins_search(args: &PluginsSearchArgs) -> Result<()> {
    let catalog = read_catalog_cache()?;
    let matches = matching_catalog_plugins(&catalog, &args.query);
    if matches.is_empty() {
        println!("No official plugins found for {:?}.", args.query);
    } else {
        for plugin in matches {
            println!("{} — {}", plugin.name, plugin.description);
        }
    }
    Ok(())
}

pub fn handle_plugins_info(args: &PluginsInfoArgs) -> Result<()> {
    let catalog = read_catalog_cache()?;
    let plugin = catalog
        .plugins
        .iter()
        .find(|plugin| plugin.name == args.name)
        .ok_or_else(|| {
            anyhow::anyhow!("{:?} is not in the official plugin catalogue", args.name)
        })?;
    println!("{} — {}", plugin.name, plugin.description);
    println!("  source: {} @{}", plugin.repository, plugin.version);
    println!("  commit: {}", plugin.commit);
    println!("  files:");
    for file in &plugin.files {
        println!("    {} ({})", file.path, file.sha256);
    }
    println!("  origin: official catalogue (unsigned)");
    Ok(())
}

fn list_remote_tags(url: &str) -> Result<Vec<String>> {
    let tmp = tempfile::tempdir()?;
    let (repo, _outcome) = gix::prepare_clone(url, tmp.path())?
        .fetch_only(gix::progress::Discard, &AtomicBool::new(false))
        .map_err(|e| anyhow::anyhow!("failed to list tags on {url}: {e}"))?;
    let tags = repo
        .references()?
        .tags()?
        .filter_map(|r| r.ok())
        .filter_map(|r| {
            r.name()
                .as_bstr()
                .to_string()
                .strip_prefix("refs/tags/")
                .map(str::to_string)
        })
        .collect();
    Ok(tags)
}

fn clone_shallow(url: &str, dest: &Path, ref_name: Option<&str>) -> Result<gix::Repository> {
    let mut prep = gix::prepare_clone(url, dest)?
        .with_ref_name(ref_name)
        .map_err(|e| anyhow::anyhow!("invalid ref {ref_name:?}: {e}"))?
        .with_shallow(gix::remote::fetch::Shallow::DepthAtRemote(
            1.try_into().expect("1 is nonzero"),
        ));
    let (mut checkout, _fetch_outcome) = prep
        .fetch_then_checkout(gix::progress::Discard, &AtomicBool::new(false))
        .map_err(|e| anyhow::anyhow!("failed to fetch {url} ({ref_name:?}): {e}"))?;
    let (repo, _checkout_outcome) =
        checkout.main_worktree(gix::progress::Discard, &AtomicBool::new(false))?;
    Ok(repo)
}

fn resolve_ref(source: &InstallSource) -> Result<(Option<String>, Option<String>)> {
    match &source.version {
        VersionSpec::Exact(r) => Ok((Some(r.clone()), None)),
        VersionSpec::Latest => {
            let tags = list_remote_tags(&source.clone_url())?;
            match marketplace::pick_highest_tag(tags.iter().map(String::as_str), None) {
                Some(tag) => Ok((Some(tag.to_string()), Some(tag.to_string()))),
                None => Ok((None, None)),
            }
        }
        VersionSpec::Range(req) => {
            let tags = list_remote_tags(&source.clone_url())?;
            let tag = marketplace::pick_highest_tag(tags.iter().map(String::as_str), Some(req))
                .ok_or_else(|| anyhow::anyhow!("no tag on {} satisfies {req}", source.key()))?;
            Ok((Some(tag.to_string()), Some(tag.to_string())))
        }
    }
}

struct Installed {
    resolved_commit: String,
    resolved_version: Option<String>,
    files: Vec<LockedFile>,
    description: Option<String>,
    _staging: tempfile::TempDir,
    staged_plugin: PathBuf,
    destination: PathBuf,
}

fn install_source(
    source: &InstallSource,
    plugins_dir: &Path,
    official: Option<&marketplace::CatalogPlugin>,
) -> Result<Installed> {
    let (ref_name, resolved_version) = resolve_ref(source)?;
    let tmp = tempfile::tempdir()?;
    let repo = clone_shallow(&source.clone_url(), tmp.path(), ref_name.as_deref())?;
    let resolved_commit = repo.head_id()?.to_string();

    let work_dir = repo
        .workdir()
        .ok_or_else(|| anyhow::anyhow!("clone of {} has no working tree", source.key()))?;
    let source_dir = match &source.subpath {
        Some(sub) => work_dir.join(sub),
        None => work_dir.to_path_buf(),
    };
    if !source_dir.is_dir() {
        bail!(
            "subpath {:?} not found in {}",
            source.subpath.as_deref().unwrap_or(""),
            source.key()
        );
    }

    let (rhai_files, manifest) = resolve_install_files(&source_dir, &source.key())?;
    if let Some(plugin) = official {
        validate_catalog_files(plugin, &resolved_commit, &source_dir, &rhai_files)?;
    }

    let dest = marketplace::install_dir(plugins_dir, source);
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("plugin install path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    let staged_plugin = staging.path().join("plugin");
    std::fs::create_dir(&staged_plugin)?;

    let mut files = Vec::new();
    let mut seen_names = std::collections::HashSet::new();
    for path in &rhai_files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !seen_names.insert(name.clone()) {
            bail!(
                "{}: two listed files both install as {name:?} — installed plugins land in one flat directory, rename one",
                source.key()
            );
        }
        let bytes = std::fs::read(path)?;
        let sha256 = marketplace::sha256_hex(&bytes);
        std::fs::write(staged_plugin.join(&name), &bytes)?;
        files.push(LockedFile { path: name, sha256 });
    }

    if manifest.is_some() {
        let manifest_src = source_dir.join(marketplace::MANIFEST_FILE_NAME);
        if let Ok(bytes) = std::fs::read(&manifest_src) {
            let _ = std::fs::write(staged_plugin.join(marketplace::MANIFEST_FILE_NAME), bytes);
        }
    }

    Ok(Installed {
        resolved_commit,
        resolved_version,
        files,
        description: manifest.and_then(|m| m.description),
        _staging: staging,
        staged_plugin,
        destination: dest,
    })
}

fn commit_staged_plugin(
    staged_plugin: &Path,
    destination: &Path,
    lock_path: &Path,
    lock: &Lockfile,
) -> Result<()> {
    let lock_yaml = yaml_serde::to_string(lock)?;
    let lock_parent = lock_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("plugin lockfile path has no parent"))?;
    std::fs::create_dir_all(lock_parent)?;
    let mut staged_lock = tempfile::NamedTempFile::new_in(lock_parent)?;
    staged_lock.write_all(lock_yaml.as_bytes())?;

    let parent = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!("plugin install path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let backup = tempfile::tempdir_in(parent)?;
    let backup_plugin = backup.path().join("previous");
    let had_previous = destination.exists();
    if had_previous {
        std::fs::rename(destination, &backup_plugin)?;
    }

    if let Err(error) = std::fs::rename(staged_plugin, destination) {
        if had_previous && let Err(restore_error) = std::fs::rename(&backup_plugin, destination) {
            let backup_path = backup_plugin.display().to_string();
            std::mem::forget(backup);
            bail!(
                "replacing plugin failed ({error}) and restoring the previous plugin failed ({restore_error}); previous files remain at {backup_path}"
            );
        }
        return Err(error).context("replacing staged plugin");
    }

    if let Err(error) = staged_lock.persist(lock_path) {
        if let Err(rollback_error) = std::fs::remove_dir_all(destination) {
            let backup_path = backup_plugin.display().to_string();
            std::mem::forget(backup);
            bail!(
                "committing plugin lockfile failed ({}), and removing the new plugin failed ({rollback_error}); previous files remain at {backup_path}",
                error.error
            );
        }
        if had_previous && let Err(restore_error) = std::fs::rename(&backup_plugin, destination) {
            let backup_path = backup_plugin.display().to_string();
            std::mem::forget(backup);
            bail!(
                "committing plugin lockfile failed ({}), and restoring the previous plugin failed ({restore_error}); previous files remain at {backup_path}",
                error.error
            );
        }
        return Err(error.error).context("committing plugin lockfile");
    }
    Ok(())
}

fn commit_upgrade(
    lock: &mut Lockfile,
    entry: LockedPlugin,
    staged_plugin: &Path,
    destination: &Path,
    lock_path: &Path,
) -> Result<()> {
    let mut updated_lock = lock.clone();
    updated_lock.upsert(entry);
    commit_staged_plugin(staged_plugin, destination, lock_path, &updated_lock)?;
    *lock = updated_lock;
    Ok(())
}

fn upgrade_each(
    entries: &[LockedPlugin],
    mut upgrade: impl FnMut(&LockedPlugin) -> Result<()>,
) -> Vec<(String, anyhow::Error)> {
    entries
        .iter()
        .filter_map(|entry| upgrade(entry).err().map(|error| (entry.key.clone(), error)))
        .collect()
}

fn validate_catalog_files(
    plugin: &marketplace::CatalogPlugin,
    resolved_commit: &str,
    source_dir: &Path,
    files: &[PathBuf],
) -> Result<()> {
    if !resolved_commit.eq_ignore_ascii_case(&plugin.commit) {
        bail!(
            "{}: commit mismatch (catalogue {}, fetched {})",
            plugin.name,
            plugin.commit,
            resolved_commit
        );
    }

    let expected: std::collections::HashMap<_, _> = plugin
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.sha256.as_str()))
        .collect();
    let mut actual = std::collections::HashMap::new();
    for path in files {
        let relative = path.strip_prefix(source_dir)?;
        let relative = relative.to_string_lossy().replace('\\', "/");
        let bytes = std::fs::read(path)?;
        let sha256 = marketplace::sha256_hex(&bytes);
        if !expected.contains_key(relative.as_str()) {
            bail!("{}: unexpected Rhai file {relative:?}", plugin.name);
        }
        if actual.insert(relative.clone(), sha256.clone()).is_some() {
            bail!("{}: duplicate Rhai file {relative:?}", plugin.name);
        }
        if expected[relative.as_str()] != sha256 {
            bail!(
                "{}: SHA-256 mismatch for {relative:?} (expected {}, found {sha256})",
                plugin.name,
                expected[relative.as_str()]
            );
        }
    }
    for file in &plugin.files {
        if !actual.contains_key(&file.path) {
            bail!("{}: missing catalogue file {:?}", plugin.name, file.path);
        }
    }
    Ok(())
}

fn escapes_source(path: &Path, root: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
        || !path
            .canonicalize()
            .is_ok_and(|resolved| resolved.starts_with(root))
}

fn resolve_install_files(
    source_dir: &Path,
    source_key: &str,
) -> Result<(Vec<PathBuf>, Option<marketplace::PluginManifest>)> {
    let root = source_dir
        .canonicalize()
        .with_context(|| format!("resolving {}", source_dir.display()))?;

    let manifest_path = source_dir.join(marketplace::MANIFEST_FILE_NAME);
    if manifest_path.exists() && escapes_source(&manifest_path, &root) {
        bail!(
            "{source_key}: {} escapes the source directory",
            marketplace::MANIFEST_FILE_NAME
        );
    }

    let manifest = match marketplace::read_manifest(source_dir) {
        Ok(m) => m,
        Err(warning) => {
            eprintln!("warning: {source_key}: {warning}");
            None
        }
    };
    if let Some(m) = &manifest
        && let Some(warning) = marketplace::manifest_compat_warning(m, env!("CARGO_PKG_VERSION"))
    {
        eprintln!("warning: {source_key}: {warning}");
    }

    let rhai_files: Vec<PathBuf> = match manifest.as_ref().and_then(|m| m.files.as_ref()) {
        Some(explicit) => {
            let mut paths = Vec::with_capacity(explicit.len());
            for rel in explicit {
                if !rel.ends_with(".rhai") {
                    bail!(
                        "{source_key}: {} lists non-.rhai file {rel:?} in its files:",
                        marketplace::MANIFEST_FILE_NAME
                    );
                }
                let rel_path = Path::new(rel);
                if rel_path.is_absolute()
                    || rel_path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    bail!(
                        "{source_key}: {} lists {rel:?}, which escapes the source directory",
                        marketplace::MANIFEST_FILE_NAME
                    );
                }
                let path = source_dir.join(rel);
                if !path.is_file() {
                    bail!(
                        "{source_key}: {} lists {rel:?}, but it doesn't exist under {}",
                        marketplace::MANIFEST_FILE_NAME,
                        source_dir.display()
                    );
                }
                paths.push(path);
            }
            paths
        }
        None => {
            let mut found: Vec<PathBuf> = std::fs::read_dir(source_dir)
                .with_context(|| format!("reading {}", source_dir.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rhai"))
                .collect();
            found.sort();
            found
        }
    };

    for path in &rhai_files {
        if escapes_source(path, &root) {
            bail!(
                "{source_key}: {:?} escapes the source directory",
                path.strip_prefix(source_dir).unwrap_or(path).display()
            );
        }
    }
    if rhai_files.is_empty() {
        bail!(
            "no .rhai files found in {source_key} ({})",
            source_dir.display()
        );
    }

    Ok((rhai_files, manifest))
}

fn print_summary(action: &str, source: &InstallSource, installed: &Installed) {
    println!("{action} {}", source.key());
    if let Some(d) = &installed.description {
        println!("  {d}");
    }
    println!("  commit:  {}", installed.resolved_commit);
    if let Some(v) = &installed.resolved_version {
        println!("  version: {v}");
    }
    println!("  files:");
    for f in &installed.files {
        println!("    {} ({})", f.path, &f.sha256[..12]);
    }
}

pub fn handle_plugins_install(args: &PluginsInstallArgs) -> Result<()> {
    let (source, official) = match marketplace::parse_source(&args.source) {
        Ok(source) => (source, None),
        Err(_) if !args.source.contains('/') => {
            let plugin = find_catalog_plugin(&args.source)?;
            let mut source = plugin.repository.clone();
            if let Some(subpath) = &plugin.subpath {
                source.push('/');
                source.push_str(subpath);
            }
            source.push('@');
            source.push_str(&plugin.version);
            (
                marketplace::parse_source(&source).map_err(anyhow::Error::msg)?,
                Some(plugin),
            )
        }
        Err(error) => return Err(anyhow::Error::msg(error)),
    };
    let plugins_dir = target_plugins_dir(args.global)?;
    let installed = install_source(&source, &plugins_dir, official.as_ref())?;

    let lock_path = marketplace::lockfile_path(&plugins_dir);
    let mut lock = Lockfile::read(&lock_path);
    lock.upsert(LockedPlugin {
        key: source.key(),
        host: source.host.clone(),
        owner: source.owner.clone(),
        repo: source.repo.clone(),
        catalog_name: official.as_ref().map(|plugin| plugin.name.clone()),
        origin: Some(if official.is_some() {
            marketplace::PluginOrigin::Official
        } else {
            marketplace::PluginOrigin::ThirdParty
        }),
        subpath: source.subpath.clone(),
        requested: official
            .as_ref()
            .map(|plugin| plugin.version.clone())
            .or_else(|| raw_spec(&args.source)),
        resolved_version: installed.resolved_version.clone(),
        resolved_commit: installed.resolved_commit.clone(),
        installed_at: apif_cfg_runtime::now_rfc3339(),
        files: installed.files.clone(),
    });
    commit_staged_plugin(
        &installed.staged_plugin,
        &installed.destination,
        &lock_path,
        &lock,
    )?;

    print_summary("installed", &source, &installed);
    Ok(())
}

fn raw_spec(source: &str) -> Option<String> {
    source.rsplit_once('@').map(|(_, r)| r.to_string())
}

pub fn handle_plugins_list(args: &PluginsListArgs) -> Result<()> {
    let tiers: Vec<(&str, Result<PathBuf>)> = if args.all {
        vec![
            ("project", target_plugins_dir(false)),
            ("global", target_plugins_dir(true)),
        ]
    } else {
        vec![(
            if args.global { "global" } else { "project" },
            target_plugins_dir(args.global),
        )]
    };

    let mut printed_any = false;
    for (label, dir) in tiers {
        let Ok(dir) = dir else { continue };
        let lock = Lockfile::read(&marketplace::lockfile_path(&dir));
        if lock.plugins.is_empty() {
            continue;
        }
        printed_any = true;
        println!("{label} ({}):", dir.display());
        for p in &lock.plugins {
            let version = p.resolved_version.as_deref().unwrap_or("-");
            let name = p.catalog_name.as_deref().unwrap_or(&p.key);
            let origin = match p.origin.unwrap_or(marketplace::PluginOrigin::ThirdParty) {
                marketplace::PluginOrigin::Official => "official",
                marketplace::PluginOrigin::ThirdParty => "third-party",
            };
            println!(
                "  {}  {}  {}  {}  ({} files)",
                name,
                origin,
                version,
                &p.resolved_commit[..12.min(p.resolved_commit.len())],
                p.files.len()
            );
            let install_dir = dir
                .join("installed")
                .join(&p.host)
                .join(&p.owner)
                .join(&p.repo);
            if let Ok(Some(m)) = marketplace::read_manifest(&install_dir)
                && let Some(d) = m.description
            {
                println!("      {d}");
            }
        }
    }
    if !printed_any {
        println!("No installed plugins.");
    }
    Ok(())
}

pub fn handle_plugins_remove(args: &PluginsRemoveArgs) -> Result<()> {
    let plugins_dir = target_plugins_dir(args.global)?;
    let lock_path = marketplace::lockfile_path(&plugins_dir);
    let mut lock = Lockfile::read(&lock_path);
    let Some(entry) = lock.get(&args.name).cloned() else {
        bail!("{} is not installed", args.name);
    };
    let installed_root = plugins_dir.join("installed");
    let source =
        marketplace::parse_source(&format!("{}/{}/{}", entry.host, entry.owner, entry.repo))
            .map_err(|e| anyhow::anyhow!("refusing to remove {}: {e}", args.name))?;
    let dir = installed_root
        .join(&source.host)
        .join(&source.owner)
        .join(&source.repo);
    if dir.exists() {
        let (Ok(dir_canon), Ok(root_canon)) = (dir.canonicalize(), installed_root.canonicalize())
        else {
            bail!("refusing to remove {}: unresolvable plugin path", args.name);
        };
        if !dir_canon.starts_with(&root_canon) {
            bail!(
                "refusing to remove {}: path escapes the plugin dir",
                args.name
            );
        }
        std::fs::remove_dir_all(&dir)?;
    }
    lock.remove(&args.name);
    lock.write(&lock_path)?;
    println!("removed {}", args.name);
    Ok(())
}

pub fn handle_plugins_upgrade(args: &PluginsUpgradeArgs) -> Result<()> {
    let plugins_dir = target_plugins_dir(args.global)?;
    let lock_path = marketplace::lockfile_path(&plugins_dir);
    let mut lock = Lockfile::read(&lock_path);

    let entries = match &args.name {
        Some(name) => vec![
            lock.get(name)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("{name} is not installed"))?,
        ],
        None => lock.plugins.clone(),
    };
    if entries.is_empty() {
        println!("No installed plugins.");
        return Ok(());
    }

    let failures = upgrade_each(&entries, |entry| {
        let key = entry.key.clone();
        let (source, official) = if entry.origin == Some(marketplace::PluginOrigin::Official) {
            let catalog = read_catalog_cache()?;
            let name = entry
                .catalog_name
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("{key} is official but has no catalogue name"))?;
            let (source, plugin) = source_for_installed_official(entry, &catalog, name)?;
            (source, Some(plugin))
        } else {
            let mut source_str = format!("{}/{}/{}", entry.host, entry.owner, entry.repo);
            if let Some(sub) = &entry.subpath {
                source_str.push('/');
                source_str.push_str(sub);
            }
            if let Some(spec) = &entry.requested {
                source_str.push('@');
                source_str.push_str(spec);
            }
            (
                marketplace::parse_source(&source_str).map_err(anyhow::Error::msg)?,
                None,
            )
        };
        let installed = install_source(&source, &plugins_dir, official.as_ref())?;

        if installed.resolved_commit == entry.resolved_commit {
            println!(
                "{key} already up to date ({})",
                &entry.resolved_commit[..12.min(entry.resolved_commit.len())]
            );
            return Ok(());
        }

        let updated_entry = LockedPlugin {
            key: entry.key.clone(),
            host: source.host.clone(),
            owner: source.owner.clone(),
            repo: source.repo.clone(),
            catalog_name: entry.catalog_name.clone(),
            origin: entry.origin,
            subpath: source.subpath.clone(),
            requested: official
                .as_ref()
                .map(|plugin| plugin.version.clone())
                .or_else(|| entry.requested.clone()),
            resolved_version: official
                .as_ref()
                .map(|plugin| plugin.version.clone())
                .or_else(|| installed.resolved_version.clone()),
            resolved_commit: installed.resolved_commit.clone(),
            installed_at: apif_cfg_runtime::now_rfc3339(),
            files: installed.files.clone(),
        };
        commit_upgrade(
            &mut lock,
            updated_entry,
            &installed.staged_plugin,
            &installed.destination,
            &lock_path,
        )?;
        print_summary("updated", &source, &installed);
        Ok(())
    });

    if failures.is_empty() {
        return Ok(());
    }
    for (key, error) in &failures {
        eprintln!("failed to upgrade {key}: {error:#}");
    }
    bail!("{} plugin upgrade(s) failed", failures.len())
}

fn source_for_catalog_plugin(plugin: &marketplace::CatalogPlugin) -> Result<InstallSource> {
    let mut source = plugin.repository.clone();
    if let Some(subpath) = &plugin.subpath {
        source.push('/');
        source.push_str(subpath);
    }
    source.push('@');
    source.push_str(&plugin.version);
    marketplace::parse_source(&source).map_err(anyhow::Error::msg)
}

fn source_for_installed_official(
    installed: &LockedPlugin,
    catalog: &marketplace::PluginCatalog,
    name: &str,
) -> Result<(InstallSource, marketplace::CatalogPlugin)> {
    let plugin = catalog
        .plugins
        .iter()
        .find(|plugin| plugin.name == name)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("official plugin {name:?} is no longer in the catalogue"))?;
    let source = source_for_catalog_plugin(&plugin)?;
    if source.key() != installed.key || source.subpath != installed.subpath {
        bail!(
            "{name}: official source identity changed; install the renamed source as a new plugin"
        );
    }
    Ok((source, plugin))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(miri))]
    fn test_catalog_plugin(commit: &str, path: &str, sha256: String) -> marketplace::CatalogPlugin {
        marketplace::CatalogPlugin {
            name: "example".to_string(),
            description: "Example plugin".to_string(),
            repository: "github.com/gripmock/example".to_string(),
            subpath: None,
            version: "v1.0.0".to_string(),
            commit: commit.to_string(),
            files: vec![marketplace::CatalogFile {
                path: path.to_string(),
                sha256,
            }],
        }
    }

    #[cfg(not(miri))]
    #[test]
    fn invalid_catalog_refresh_keeps_the_last_valid_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.yaml");
        let previous = "schema_version: 1\nplugins: []\n";
        std::fs::write(&path, previous).unwrap();

        assert!(write_catalog_cache(&path, "not valid yaml: [").is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), previous);
    }

    #[test]
    fn catalog_search_matches_names_and_descriptions_without_case_sensitivity() {
        let catalog = marketplace::parse_catalog(include_str!(
            "../../crates/apif-plugins/tests/fixtures/catalog.yaml"
        ))
        .unwrap();
        assert_eq!(matching_catalog_plugins(&catalog, "JSON").len(), 1);
        assert_eq!(matching_catalog_plugins(&catalog, "value").len(), 1);
        assert!(matching_catalog_plugins(&catalog, "missing").is_empty());
    }

    #[cfg(not(miri))]
    #[test]
    fn official_release_requires_the_catalogued_commit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("check.rhai");
        std::fs::write(&file, "true").unwrap();
        let entry = test_catalog_plugin(
            "0123456789abcdef0123456789abcdef01234567",
            "check.rhai",
            marketplace::sha256_hex(b"true"),
        );
        let err = validate_catalog_files(
            &entry,
            "1123456789abcdef0123456789abcdef01234567",
            dir.path(),
            &[file],
        )
        .unwrap_err();
        assert!(err.to_string().contains("commit mismatch"));
    }

    #[cfg(not(miri))]
    #[test]
    fn official_release_requires_exact_files_and_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("check.rhai");
        std::fs::write(&file, "false").unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let entry = test_catalog_plugin(commit, "check.rhai", marketplace::sha256_hex(b"true"));
        let err = validate_catalog_files(&entry, commit, dir.path(), &[file]).unwrap_err();
        assert!(err.to_string().contains("SHA-256 mismatch"));
    }

    #[test]
    fn official_upgrade_uses_catalogue_release_for_the_locked_name() {
        let catalog = marketplace::parse_catalog(include_str!(
            "../../crates/apif-plugins/tests/fixtures/catalog.yaml"
        ))
        .unwrap();
        let installed = LockedPlugin {
            key: "github.com/gripmock/json-key".to_string(),
            host: "github.com".to_string(),
            owner: "gripmock".to_string(),
            repo: "json-key".to_string(),
            catalog_name: Some("json-key".to_string()),
            origin: Some(marketplace::PluginOrigin::Official),
            subpath: Some("plugins".to_string()),
            requested: Some("v1.0.0".to_string()),
            resolved_version: Some("v1.0.0".to_string()),
            resolved_commit: "1123456789abcdef0123456789abcdef01234567".to_string(),
            installed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![],
        };

        let (source, release) =
            source_for_installed_official(&installed, &catalog, "json-key").unwrap();
        assert_eq!(release.commit, catalog.plugins[0].commit);
        assert_eq!(source.version, VersionSpec::Exact("v1.2.3".to_string()));
    }

    #[test]
    fn upgrading_all_plugins_continues_after_an_entry_fails() {
        let entries = vec![
            LockedPlugin {
                key: "first".to_string(),
                host: "github.com".to_string(),
                owner: "owner".to_string(),
                repo: "first".to_string(),
                catalog_name: None,
                origin: None,
                subpath: None,
                requested: None,
                resolved_version: None,
                resolved_commit: "one".to_string(),
                installed_at: String::new(),
                files: vec![],
            },
            LockedPlugin {
                key: "second".to_string(),
                host: "github.com".to_string(),
                owner: "owner".to_string(),
                repo: "second".to_string(),
                catalog_name: None,
                origin: None,
                subpath: None,
                requested: None,
                resolved_version: None,
                resolved_commit: "two".to_string(),
                installed_at: String::new(),
                files: vec![],
            },
        ];
        let mut attempted = Vec::new();

        let failures = upgrade_each(&entries, |entry| {
            attempted.push(entry.key.clone());
            if entry.key == "first" {
                bail!("fetch failed");
            }
            Ok(())
        });

        assert_eq!(attempted, ["first", "second"]);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, "first");
    }

    #[cfg(not(miri))]
    #[test]
    fn failed_upgrade_commit_does_not_change_the_in_memory_lock() {
        let dir = tempfile::tempdir().unwrap();
        let mut lock = Lockfile::default();
        let mut entry = LockedPlugin {
            key: "github.com/owner/repo".to_string(),
            host: "github.com".to_string(),
            owner: "owner".to_string(),
            repo: "repo".to_string(),
            catalog_name: None,
            origin: None,
            subpath: None,
            requested: Some("main".to_string()),
            resolved_version: None,
            resolved_commit: "old".to_string(),
            installed_at: String::new(),
            files: vec![],
        };
        lock.upsert(entry.clone());
        entry.resolved_commit = "new".to_string();

        assert!(
            commit_upgrade(
                &mut lock,
                entry,
                &dir.path().join("missing-stage"),
                &dir.path().join("installed/plugin"),
                &dir.path().join("plugins.lock.yaml"),
            )
            .is_err()
        );
        assert_eq!(
            lock.get("github.com/owner/repo").unwrap().resolved_commit,
            "old"
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn failed_staged_replacement_preserves_plugin_and_lockfile() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("installed/plugin");
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("check.rhai"), "old").unwrap();
        let lock_path = dir.path().join("plugins.lock.yaml");
        std::fs::write(&lock_path, "old-lock-state").unwrap();

        assert!(
            commit_staged_plugin(
                &dir.path().join("missing-stage"),
                &destination,
                &lock_path,
                &Lockfile::default(),
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(destination.join("check.rhai")).unwrap(),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(lock_path).unwrap(),
            "old-lock-state"
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn staged_replacement_commits_plugin_and_lockfile_together() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("installed/plugin");
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("check.rhai"), "old").unwrap();
        let staged = dir.path().join("staging/plugin");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("check.rhai"), "new").unwrap();
        let lock_path = dir.path().join("plugins.lock.yaml");

        commit_staged_plugin(&staged, &destination, &lock_path, &Lockfile::default()).unwrap();

        assert_eq!(
            std::fs::read_to_string(destination.join("check.rhai")).unwrap(),
            "new"
        );
        assert!(!std::fs::read_to_string(lock_path).unwrap().is_empty());
    }

    #[cfg_attr(miri, ignore)]
    #[cfg(unix)]
    #[test]
    fn resolve_install_files_rejects_a_symlink_out_of_the_source_dir() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("id_rsa");
        std::fs::write(&secret, "PRIVATE KEY").unwrap();
        let source = dir.path().join("repo");
        std::fs::create_dir_all(&source).unwrap();
        std::os::unix::fs::symlink(&secret, source.join("checks.rhai")).unwrap();

        let err = resolve_install_files(&source, "test/repo").unwrap_err();
        assert!(
            err.to_string().contains("escapes the source directory"),
            "unexpected error: {err}"
        );

        std::fs::write(
            source.join(marketplace::MANIFEST_FILE_NAME),
            "name: t\nfiles:\n  - checks.rhai\n",
        )
        .unwrap();
        let err = resolve_install_files(&source, "test/repo").unwrap_err();
        assert!(
            err.to_string().contains("escapes the source directory"),
            "unexpected error: {err}"
        );
    }

    #[cfg_attr(miri, ignore)]
    #[cfg(unix)]
    #[test]
    fn resolve_install_files_rejects_a_symlinked_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.yaml");
        std::fs::write(&secret, "name: leaked\n").unwrap();
        let source = dir.path().join("repo");
        std::fs::create_dir_all(&source).unwrap();
        std::os::unix::fs::symlink(&secret, source.join(marketplace::MANIFEST_FILE_NAME)).unwrap();

        let err = resolve_install_files(&source, "test/repo").unwrap_err();
        assert!(
            err.to_string().contains("escapes the source directory"),
            "unexpected error: {err}"
        );
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_default_scan_finds_rhai_files_sorted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.rhai"), "").unwrap();
        std::fs::write(dir.path().join("a.rhai"), "").unwrap();
        std::fs::write(dir.path().join("README.md"), "").unwrap();

        let (files, manifest) = resolve_install_files(dir.path(), "test/repo").unwrap();
        assert!(manifest.is_none());
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.rhai", "b.rhai"]);
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_errors_when_none_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = resolve_install_files(dir.path(), "test/repo").unwrap_err();
        assert!(err.to_string().contains("no .rhai files found"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_manifest_explicit_list_overrides_scan() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ignored.rhai"), "").unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested/util.rhai"), "").unwrap();
        std::fs::write(
            dir.path().join(marketplace::MANIFEST_FILE_NAME),
            "description: A test plugin\nfiles:\n  - nested/util.rhai\n",
        )
        .unwrap();

        let (files, manifest) = resolve_install_files(dir.path(), "test/repo").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name().unwrap().to_string_lossy(), "util.rhai");
        assert_eq!(
            manifest.unwrap().description.as_deref(),
            Some("A test plugin")
        );
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_manifest_missing_listed_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(marketplace::MANIFEST_FILE_NAME),
            "files:\n  - does_not_exist.rhai\n",
        )
        .unwrap();

        let err = resolve_install_files(dir.path(), "test/repo").unwrap_err();
        assert!(err.to_string().contains("does_not_exist.rhai"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_manifest_non_rhai_listed_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("script.txt"), "").unwrap();
        std::fs::write(
            dir.path().join(marketplace::MANIFEST_FILE_NAME),
            "files:\n  - script.txt\n",
        )
        .unwrap();

        let err = resolve_install_files(dir.path(), "test/repo").unwrap_err();
        assert!(err.to_string().contains("non-.rhai"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_manifest_escaping_path_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("pkg");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(dir.path().join("outside.rhai"), "").unwrap();
        std::fs::write(
            sub.join(marketplace::MANIFEST_FILE_NAME),
            "files:\n  - ../outside.rhai\n",
        )
        .unwrap();

        let err = resolve_install_files(&sub, "test/repo").unwrap_err();
        assert!(
            err.to_string().contains("escapes the source directory"),
            "expected traversal rejection, got: {err}"
        );
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn resolve_install_files_malformed_manifest_warns_and_falls_back_to_scan() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rhai"), "").unwrap();
        std::fs::write(
            dir.path().join(marketplace::MANIFEST_FILE_NAME),
            "not: [valid: yaml",
        )
        .unwrap();

        let (files, manifest) = resolve_install_files(dir.path(), "test/repo").unwrap();
        assert!(manifest.is_none());
        assert_eq!(files.len(), 1);
    }
}
