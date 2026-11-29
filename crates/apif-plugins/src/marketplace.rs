use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum VersionSpec {
    Latest,
    Exact(String),
    Range(semver::VersionReq),
}

const RANGE_OPERATOR_PREFIXES: [&str; 6] = ["^", "~", ">", "<", "=", ","];

fn parse_version_spec(spec: Option<&str>) -> Result<VersionSpec, String> {
    let Some(spec) = spec else {
        return Ok(VersionSpec::Latest);
    };
    if RANGE_OPERATOR_PREFIXES.iter().any(|p| spec.starts_with(p)) {
        return semver::VersionReq::parse(spec)
            .map(VersionSpec::Range)
            .map_err(|e| format!("invalid semver range {spec:?}: {e}"));
    }
    Ok(VersionSpec::Exact(spec.to_string()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallSource {
    pub host: String,
    pub owner: String,
    pub repo: String,
    pub subpath: Option<String>,
    pub version: VersionSpec,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PluginCatalog {
    pub schema_version: u32,
    pub plugins: Vec<CatalogPlugin>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CatalogPlugin {
    pub name: String,
    pub description: String,
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    pub version: String,
    pub commit: String,
    pub files: Vec<CatalogFile>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CatalogFile {
    pub path: String,
    pub sha256: String,
}

pub fn parse_catalog(yaml: &str) -> Result<PluginCatalog, String> {
    let catalog: PluginCatalog =
        yaml_serde::from_str(yaml).map_err(|e| format!("invalid plugin catalog: {e}"))?;
    if catalog.schema_version != 1 {
        return Err(format!(
            "unsupported plugin catalog schema version {}",
            catalog.schema_version
        ));
    }

    let mut names = std::collections::HashSet::new();
    let mut sources = std::collections::HashSet::new();
    for plugin in &catalog.plugins {
        if plugin.name.is_empty()
            || !plugin
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || plugin.name.starts_with('-')
            || plugin.name.ends_with('-')
        {
            return Err(format!("invalid plugin name {:?}", plugin.name));
        }
        if !names.insert(&plugin.name) {
            return Err(format!("duplicate plugin name {:?}", plugin.name));
        }
        if plugin.description.trim().is_empty() || plugin.version.trim().is_empty() {
            return Err(format!(
                "{}: description and version must be non-empty",
                plugin.name
            ));
        }
        if plugin.commit.len() != 40 || !plugin.commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "{}: commit must be a full 40-character Git SHA-1",
                plugin.name
            ));
        }

        let source = parse_source(&plugin.repository)?;
        if source.host != "github.com" || source.owner != "gripmock" || source.subpath.is_some() {
            return Err(format!(
                "{}: official sources must be github.com/gripmock/<repo> with subpath in its own field",
                plugin.name
            ));
        }
        if let Some(subpath) = &plugin.subpath {
            let path = Path::new(subpath);
            if subpath.contains('\\')
                || path.is_absolute()
                || path
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err(format!("{}: invalid subpath {subpath:?}", plugin.name));
            }
        }
        if !sources.insert((source.key(), plugin.subpath.clone().unwrap_or_default())) {
            return Err(format!("duplicate plugin source {:?}", plugin.repository));
        }

        if plugin.files.is_empty() {
            return Err(format!("{}: files must not be empty", plugin.name));
        }
        let mut paths = std::collections::HashSet::new();
        for file in &plugin.files {
            let path = Path::new(&file.path);
            if !file.path.ends_with(".rhai")
                || file.path.contains('\\')
                || path.is_absolute()
                || path
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err(format!(
                    "{}: invalid file path {:?}",
                    plugin.name, file.path
                ));
            }
            if !paths.insert(&file.path) {
                return Err(format!(
                    "{}: duplicate file path {:?}",
                    plugin.name, file.path
                ));
            }
            if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "{}: {} must have a 64-character SHA-256 checksum",
                    plugin.name, file.path
                ));
            }
        }
    }
    Ok(catalog)
}

impl InstallSource {
    pub fn clone_url(&self) -> String {
        format!("https://{}/{}/{}.git", self.host, self.owner, self.repo)
    }

    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.repo)
    }
}

pub fn parse_source(input: &str) -> Result<InstallSource, String> {
    let s = input
        .trim()
        .strip_prefix("https://")
        .unwrap_or(input.trim());
    if s.is_empty() {
        return Err("empty plugin source".to_string());
    }

    let (path, spec) = match s.rsplit_once('@') {
        Some((p, r)) if !p.is_empty() && !r.is_empty() => (p, Some(r)),
        _ => (s, None),
    };
    let version = parse_version_spec(spec)?;

    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let host = parts.next().ok_or("expected host/owner/repo")?;
    let owner = parts.next().ok_or("expected host/owner/repo")?;
    let repo = parts
        .next()
        .ok_or("expected host/owner/repo")?
        .trim_end_matches(".git");
    let rest: Vec<&str> = parts.collect();
    let subpath = (!rest.is_empty()).then(|| rest.join("/"));

    if host.is_empty() || owner.is_empty() || repo.is_empty() {
        return Err("expected host/owner/repo".to_string());
    }

    for segment in [host, owner, repo].into_iter().chain(rest.iter().copied()) {
        if segment == ".." || segment == "." || segment.contains('\\') {
            return Err(format!("invalid path segment {segment:?} in plugin source"));
        }
    }

    Ok(InstallSource {
        host: host.to_string(),
        owner: owner.to_string(),
        repo: repo.to_string(),
        subpath,
        version,
    })
}

pub fn parse_semver_tag(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()
}

pub fn pick_highest_tag<'a>(
    tags: impl IntoIterator<Item = &'a str>,
    req: Option<&semver::VersionReq>,
) -> Option<&'a str> {
    tags.into_iter()
        .filter_map(|tag| parse_semver_tag(tag).map(|v| (tag, v)))
        .filter(|(_, v)| req.is_none_or(|r| r.matches(v)))
        .max_by(|(_, a), (_, b)| a.cmp(b))
        .map(|(tag, _)| tag)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn install_dir(plugins_dir: &Path, source: &InstallSource) -> PathBuf {
    plugins_dir
        .join("installed")
        .join(&source.host)
        .join(&source.owner)
        .join(&source.repo)
}

pub fn lockfile_path(plugins_dir: &Path) -> PathBuf {
    plugins_dir
        .parent()
        .map(|p| p.join("plugins.lock.yaml"))
        .unwrap_or_else(|| plugins_dir.join("plugins.lock.yaml"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedFile {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginOrigin {
    Official,
    ThirdParty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedPlugin {
    pub key: String,
    pub host: String,
    pub owner: String,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<PluginOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_version: Option<String>,
    pub resolved_commit: String,
    pub installed_at: String,
    pub files: Vec<LockedFile>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
pub struct PluginManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grpctestify: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
}

pub const MANIFEST_FILE_NAME: &str = "grpctestify-plugin.yaml";

pub fn read_manifest(source_dir: &Path) -> Result<Option<PluginManifest>, String> {
    let path = source_dir.join(MANIFEST_FILE_NAME);
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    yaml_serde::from_str(&content)
        .map(Some)
        .map_err(|e| format!("{MANIFEST_FILE_NAME} is present but malformed, ignoring it: {e}"))
}

pub fn manifest_compat_warning(manifest: &PluginManifest, running_version: &str) -> Option<String> {
    let range = manifest.grpctestify.as_deref()?;
    let req = semver::VersionReq::parse(range).ok()?;
    let version = semver::Version::parse(running_version).ok()?;
    if req.matches(&version) {
        None
    } else {
        Some(format!(
            "declares grpctestify compat range {range:?}, this is {running_version} — it may not work as expected"
        ))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Lockfile {
    #[serde(default)]
    pub plugins: Vec<LockedPlugin>,
}

impl Lockfile {
    pub fn read(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| yaml_serde::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let yaml = yaml_serde::to_string(self).map_err(std::io::Error::other)?;
        std::fs::write(path, yaml)
    }

    pub fn upsert(&mut self, entry: LockedPlugin) {
        self.plugins.retain(|p| p.key != entry.key);
        self.plugins.push(entry);
        self.plugins.sort_by(|a, b| a.key.cmp(&b.key));
    }

    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.plugins.len();
        self.plugins
            .retain(|p| p.key != key && p.catalog_name.as_deref() != Some(key));
        self.plugins.len() != before
    }

    pub fn get(&self, key: &str) -> Option<&LockedPlugin> {
        self.plugins
            .iter()
            .find(|p| p.key == key || p.catalog_name.as_deref() == Some(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CATALOG: &str = r#"
schema_version: 1
plugins:
  - name: json-key
    description: Extract a JSON key
    repository: github.com/gripmock/json-key
    subpath: plugins
    version: v1.2.3
    commit: 0123456789abcdef0123456789abcdef01234567
    files:
      - path: json_key.rhai
        sha256: e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
"#;

    #[test]
    fn catalog_parses_a_valid_official_entry() {
        let catalog = parse_catalog(VALID_CATALOG).unwrap();
        assert_eq!(catalog.plugins.len(), 1);
        assert_eq!(catalog.plugins[0].name, "json-key");
        assert_eq!(
            catalog.plugins[0].repository,
            "github.com/gripmock/json-key"
        );
        assert_eq!(catalog.plugins[0].files[0].path, "json_key.rhai");
    }

    #[test]
    fn catalog_fixture_matches_the_supported_schema() {
        let catalog = parse_catalog(include_str!("../tests/fixtures/catalog.yaml")).unwrap();
        assert_eq!(catalog.plugins[0].version, "v1.2.3");
    }

    #[test]
    fn catalog_rejects_duplicate_names() {
        let duplicate = VALID_CATALOG.replace(
            "  - name: json-key",
            "  - name: json-key\n    description: Duplicate\n    repository: github.com/gripmock/other\n    version: v1.0.0\n    commit: 1123456789abcdef0123456789abcdef01234567\n    files:\n      - path: other.rhai\n        sha256: e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n  - name: json-key",
        );
        assert!(
            parse_catalog(&duplicate)
                .unwrap_err()
                .contains("duplicate plugin name")
        );
    }

    #[test]
    fn catalog_rejects_duplicate_sources_and_non_official_sources() {
        let duplicate = format!(
            "{}{}",
            VALID_CATALOG.replace("  - name: json-key", "  - name: other-plugin"),
            VALID_CATALOG.lines().skip(2).collect::<Vec<_>>().join("\n")
        );
        assert!(parse_catalog(&duplicate).is_err());

        let non_official = VALID_CATALOG.replace(
            "github.com/gripmock/json-key",
            "github.com/someone/json-key",
        );
        assert!(parse_catalog(&non_official).is_err());
    }

    #[test]
    fn catalog_rejects_unsafe_file_paths() {
        let unsafe_path = VALID_CATALOG.replace("json_key.rhai", "../json_key.rhai");
        assert!(
            parse_catalog(&unsafe_path)
                .unwrap_err()
                .contains("invalid file path")
        );
    }

    #[test]
    fn catalog_rejects_malformed_sha256() {
        let invalid_hash = VALID_CATALOG.replace(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "deadbeef",
        );
        assert!(
            parse_catalog(&invalid_hash)
                .unwrap_err()
                .contains("SHA-256")
        );
    }

    #[test]
    fn parses_bare_host_owner_repo() {
        let s = parse_source("github.com/owner/repo").unwrap();
        assert_eq!(s.host, "github.com");
        assert_eq!(s.owner, "owner");
        assert_eq!(s.repo, "repo");
        assert_eq!(s.subpath, None);
        assert_eq!(s.version, VersionSpec::Latest);
        assert_eq!(s.clone_url(), "https://github.com/owner/repo.git");
        assert_eq!(s.key(), "github.com/owner/repo");
    }

    #[test]
    fn parses_https_prefix_and_dot_git_suffix() {
        let s = parse_source("https://gitlab.com/owner/repo.git").unwrap();
        assert_eq!(s.host, "gitlab.com");
        assert_eq!(s.repo, "repo");
    }

    #[test]
    fn bare_version_pin_is_exact_not_a_caret_range() {
        let s = parse_source("github.com/owner/repo@v1.2.3").unwrap();
        assert_eq!(s.repo, "repo");
        assert_eq!(s.version, VersionSpec::Exact("v1.2.3".to_string()));
    }

    #[test]
    fn branch_name_pin_is_exact() {
        let s = parse_source("github.com/owner/repo@main").unwrap();
        assert_eq!(s.version, VersionSpec::Exact("main".to_string()));
    }

    #[test]
    fn caret_prefixed_spec_is_a_semver_range() {
        let s = parse_source("github.com/owner/repo@^1.2.0").unwrap();
        assert_eq!(
            s.version,
            VersionSpec::Range(semver::VersionReq::parse("^1.2.0").unwrap())
        );
    }

    #[test]
    fn invalid_range_spec_is_a_clear_error() {
        let err = parse_source("github.com/owner/repo@^not-a-version").unwrap_err();
        assert!(err.contains("invalid semver range"), "{err}");
    }

    #[test]
    fn parses_subpath_and_ref_together() {
        let s = parse_source("github.com/owner/repo/plugins/dir@main").unwrap();
        assert_eq!(s.subpath, Some("plugins/dir".to_string()));
        assert_eq!(s.version, VersionSpec::Exact("main".to_string()));
    }

    #[test]
    fn rejects_missing_repo() {
        assert!(parse_source("github.com/owner").is_err());
    }

    #[test]
    fn rejects_path_traversal_segments() {
        assert!(parse_source("github.com/owner/repo/../../etc/passwd").is_err());
        assert!(parse_source("github.com/../repo/x").is_err());
        assert!(parse_source("github.com/owner/repo/sub/..@v1").is_err());
        assert!(parse_source("github.com/owner/repo/a\\b").is_err());
        assert!(parse_source("github.com/owner/repo/plugins/dir").is_ok());
    }

    #[test]
    fn rejects_empty_source() {
        assert!(parse_source("").is_err());
        assert!(parse_source("   ").is_err());
    }

    #[test]
    fn pick_highest_tag_respects_a_range() {
        let tags = ["v1.0.0", "v1.2.0", "v2.0.0", "not-a-version"];
        let req = semver::VersionReq::parse("^1.0.0").unwrap();
        assert_eq!(pick_highest_tag(tags, Some(&req)), Some("v1.2.0"));
    }

    #[test]
    fn pick_highest_tag_with_no_range_picks_the_overall_highest() {
        let tags = ["v1.0.0", "2.0.0", "v1.5.0"];
        assert_eq!(pick_highest_tag(tags, None), Some("2.0.0"));
    }

    #[test]
    fn pick_highest_tag_ignores_non_semver_tags() {
        let tags = ["latest", "release-candidate"];
        assert_eq!(pick_highest_tag(tags, None), None);
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn install_dir_nests_host_owner_repo() {
        let source = parse_source("github.com/owner/repo").unwrap();
        let dir = install_dir(Path::new("/x/.grpctestify/plugins"), &source);
        assert_eq!(
            dir,
            Path::new("/x/.grpctestify/plugins/installed/github.com/owner/repo")
        );
    }

    #[test]
    fn lockfile_path_is_sibling_of_plugins_dir() {
        let path = lockfile_path(Path::new("/x/.grpctestify/plugins"));
        assert_eq!(path, Path::new("/x/.grpctestify/plugins.lock.yaml"));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn lockfile_roundtrips_through_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.lock.yaml");
        let mut lock = Lockfile::default();
        lock.upsert(LockedPlugin {
            key: "github.com/owner/repo".to_string(),
            host: "github.com".to_string(),
            owner: "owner".to_string(),
            repo: "repo".to_string(),
            catalog_name: None,
            origin: None,
            subpath: None,
            requested: Some("main".to_string()),
            resolved_version: None,
            resolved_commit: "abc123".to_string(),
            installed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![LockedFile {
                path: "is_even.rhai".to_string(),
                sha256: "deadbeef".to_string(),
            }],
        });
        lock.write(&path).unwrap();

        let read_back = Lockfile::read(&path);
        assert_eq!(read_back.plugins.len(), 1);
        assert_eq!(read_back.plugins[0].resolved_commit, "abc123");
    }

    #[test]
    fn lockfile_origin_metadata_roundtrips_and_legacy_entries_remain_readable() {
        let yaml = "\
plugins:
  - key: github.com/gripmock/json-key
    host: github.com
    owner: gripmock
    repo: json-key
    catalog_name: json-key
    origin: official
    resolved_commit: 0123456789abcdef0123456789abcdef01234567
    installed_at: 2026-01-01T00:00:00Z
    files: []
";
        let lock: Lockfile = yaml_serde::from_str(yaml).unwrap();
        assert_eq!(lock.plugins[0].catalog_name.as_deref(), Some("json-key"));
        assert_eq!(lock.plugins[0].origin, Some(PluginOrigin::Official));

        let legacy = "\
plugins:
  - key: github.com/owner/repo
    host: github.com
    owner: owner
    repo: repo
    resolved_commit: abc123
    installed_at: 2026-01-01T00:00:00Z
    files: []
";
        let lock: Lockfile = yaml_serde::from_str(legacy).unwrap();
        assert_eq!(lock.plugins[0].catalog_name, None);
        assert_eq!(lock.plugins[0].origin, None);
    }

    #[test]
    fn lockfile_read_on_missing_file_is_empty() {
        let lock = Lockfile::read(Path::new("/nonexistent/plugins.lock.yaml"));
        assert!(lock.plugins.is_empty());
    }

    #[test]
    fn upsert_replaces_existing_entry_by_key() {
        let mut lock = Lockfile::default();
        let make = |commit: &str| LockedPlugin {
            key: "github.com/owner/repo".to_string(),
            host: "github.com".to_string(),
            owner: "owner".to_string(),
            repo: "repo".to_string(),
            catalog_name: None,
            origin: None,
            subpath: None,
            requested: None,
            resolved_version: None,
            resolved_commit: commit.to_string(),
            installed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![],
        };
        lock.upsert(make("first"));
        lock.upsert(make("second"));
        assert_eq!(lock.plugins.len(), 1);
        assert_eq!(lock.plugins[0].resolved_commit, "second");
    }

    #[test]
    fn remove_reports_whether_an_entry_existed() {
        let mut lock = Lockfile::default();
        lock.upsert(LockedPlugin {
            key: "github.com/owner/repo".to_string(),
            host: "github.com".to_string(),
            owner: "owner".to_string(),
            repo: "repo".to_string(),
            catalog_name: None,
            origin: None,
            subpath: None,
            requested: None,
            resolved_version: None,
            resolved_commit: "abc".to_string(),
            installed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![],
        });
        assert!(lock.remove("github.com/owner/repo"));
        assert!(!lock.remove("github.com/owner/repo"));
    }

    #[test]
    fn lockfile_lookup_and_remove_accept_the_official_catalogue_name() {
        let yaml = "\
plugins:
  - key: github.com/gripmock/json-key
    host: github.com
    owner: gripmock
    repo: json-key
    catalog_name: json-key
    origin: official
    resolved_commit: abc123
    installed_at: 2026-01-01T00:00:00Z
    files: []
";
        let mut lock: Lockfile = yaml_serde::from_str(yaml).unwrap();
        assert!(lock.get("json-key").is_some());
        assert!(lock.remove("json-key"));
        assert!(lock.plugins.is_empty());
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn read_manifest_returns_none_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_manifest(dir.path()), Ok(None));
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn read_manifest_parses_a_real_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(MANIFEST_FILE_NAME),
            "description: A test plugin\ngrpctestify: \">=1.8\"\nfiles:\n  - is_even.rhai\n  - nested/util.rhai\n",
        )
        .unwrap();
        let manifest = read_manifest(dir.path()).unwrap().unwrap();
        assert_eq!(manifest.description.as_deref(), Some("A test plugin"));
        assert_eq!(manifest.grpctestify.as_deref(), Some(">=1.8"));
        assert_eq!(
            manifest.files,
            Some(vec![
                "is_even.rhai".to_string(),
                "nested/util.rhai".to_string()
            ])
        );
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn read_manifest_all_fields_optional() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST_FILE_NAME), "{}").unwrap();
        let manifest = read_manifest(dir.path()).unwrap().unwrap();
        assert_eq!(manifest.description, None);
        assert_eq!(manifest.grpctestify, None);
        assert_eq!(manifest.files, None);
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn read_manifest_malformed_yaml_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST_FILE_NAME), "not: [valid: yaml").unwrap();
        let err = read_manifest(dir.path()).unwrap_err();
        assert!(err.contains("malformed"), "{err}");
    }

    #[test]
    fn compat_warning_none_when_no_constraint_declared() {
        let manifest = PluginManifest::default();
        assert_eq!(manifest_compat_warning(&manifest, "1.9.0"), None);
    }

    #[test]
    fn compat_warning_none_when_version_satisfies_range() {
        let manifest = PluginManifest {
            grpctestify: Some(">=1.8".to_string()),
            ..Default::default()
        };
        assert_eq!(manifest_compat_warning(&manifest, "1.9.0"), None);
    }

    #[test]
    fn compat_warning_present_when_version_violates_range() {
        let manifest = PluginManifest {
            grpctestify: Some(">=2.0".to_string()),
            ..Default::default()
        };
        let warning = manifest_compat_warning(&manifest, "1.9.0").unwrap();
        assert!(warning.contains(">=2.0"));
        assert!(warning.contains("1.9.0"));
    }

    #[test]
    fn compat_warning_none_when_constraint_is_unparseable() {
        let manifest = PluginManifest {
            grpctestify: Some("not-a-range".to_string()),
            ..Default::default()
        };
        assert_eq!(manifest_compat_warning(&manifest, "1.9.0"), None);
    }
}
