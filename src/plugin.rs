use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    result,
};

use serde::Deserialize;
use thiserror::Error;
use tracing::{info, info_span, trace};

use crate::{config, error, version};

const MANIFEST_FILE_NAME: &str = "plugin.toml";

pub type ProtocolVersion = u32;
type ManifestVersion = u32;
type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid plugin name: {0}")]
    Name(String),
    #[error("invalid manifest at {}: {reason}", .path.display())]
    Manifest { path: PathBuf, reason: String },
    #[error("plugin \"{name}\" not found, searched:{}", error::path_list(.searched))]
    PluginNotFound {
        name: String,
        searched: Vec<PathBuf>,
    },
}

#[derive(Debug)]
pub struct Plugin {
    pub manifest: Manifest,
    pub path: PathBuf,
    pub program: Program,
}

impl Plugin {
    fn new(path: &Path, manifest: &Manifest) -> Result<Self> {
        Ok(Self {
            manifest: manifest.clone(),
            path: path.to_path_buf(),
            program: Program::new(manifest.command(), path).map_err(|e| Error::Manifest {
                path: path.join(MANIFEST_FILE_NAME),
                reason: e,
            })?,
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Program {
    Absolute(PathBuf),
    Capability(String),
    Local(PathBuf),
}

impl Program {
    fn new(command: &[String], path: &Path) -> result::Result<Self, String> {
        let s = command.first().ok_or("no command")?;

        if PathBuf::from(s).is_absolute() {
            return Ok(Self::Absolute(PathBuf::from(s)));
        }

        if let Some(s) = s.strip_prefix("{")
            && let Some(s) = s.strip_suffix("}")
        {
            return Ok(Self::Capability(s.to_owned()));
        }

        if let Some(s) = s.strip_prefix("./") {
            return Ok(Self::Local(path.join(s)));
        }

        Err(format!("invalid command \"{s}\""))
    }
}

/// A parsed plugin manifest. Each of the variants represents a manifest version
/// as they require their own handling.
#[derive(Clone, Debug)]
pub enum Manifest {
    V0(ManifestFile),
}

impl Manifest {
    fn new(manifest_path: &Path) -> Result<Self> {
        let data = fs::read_to_string(manifest_path).map_err(|e| Error::Manifest {
            path: manifest_path.to_path_buf(),
            reason: e.to_string(),
        })?;
        let header: ManifestHeader = toml::from_str(&data).map_err(|e| Error::Manifest {
            path: manifest_path.to_path_buf(),
            reason: e.to_string(),
        })?;

        let manifest = match header.manifest {
            0 => Self::V0(toml::from_str(&data).map_err(|e| Error::Manifest {
                path: manifest_path.to_path_buf(),
                reason: e.to_string(),
            })?),
            v => {
                return Err(Error::Manifest {
                    path: manifest_path.to_path_buf(),
                    reason: format!("invalid manifest version: {v}"),
                });
            }
        };

        if !manifest.protocols().contains(&version::PLUGIN_PROTOCOL) {
            return Err(Error::Manifest {
                path: manifest_path.to_path_buf(),
                reason: format!(
                    "plugin supports protocol versions {:?}, wanted {}",
                    manifest.protocols(),
                    version::PLUGIN_PROTOCOL
                ),
            });
        }

        Ok(manifest)
    }

    #[must_use]
    pub fn description(&self) -> Option<&str> {
        match self {
            Self::V0(f) => f.description.as_deref(),
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::V0(f) => &f.name,
        }
    }

    fn command(&self) -> &[String] {
        match self {
            Self::V0(f) => &f.command,
        }
    }

    fn protocols(&self) -> &[ProtocolVersion] {
        match self {
            Self::V0(f) => &f.protocols,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ManifestFile {
    command: Vec<String>,
    description: Option<String>,
    name: String,
    #[expect(dead_code, reason = "will be used")]
    os: Option<String>,
    protocols: Vec<ProtocolVersion>,
    #[expect(dead_code, reason = "will be used")]
    #[serde(default)]
    requires: Vec<String>,
    #[expect(dead_code, reason = "will be used")]
    resources: Vec<String>,
    #[expect(dead_code, reason = "will be used")]
    version: String,
    #[serde(rename = "manifest")]
    _manifest_version: ManifestVersion,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ManifestHeader {
    manifest: ManifestVersion,
}

/// Finds and loads the manifests for all configured plugins.
///
/// # Errors
///
/// Returns an error if a plugin name is invalid, a plugin cannot be found in
/// `search_paths`, or its manifest is missing or invalid.
pub fn collect(
    plugins: &BTreeMap<String, config::Plugin>,
    search_paths: &[PathBuf],
) -> Result<Vec<Plugin>> {
    let mut found = Vec::new();

    for (key, value) in plugins {
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(Error::Name(key.clone()));
        }

        let _span = info_span!("plugin", name = key).entered();
        trace!("looking for plugin");
        let plugin = search_plugin(key, value, search_paths)?;
        info!(path = %plugin.path.display(), "found plugin");
        found.push(plugin);
    }

    Ok(found)
}

fn search_plugin(
    name: &str,
    plugin_config: &config::Plugin,
    search_paths: &[PathBuf],
) -> Result<Plugin> {
    // Store the final full path and the parsed manifest.
    let mut manifest = None;
    let mut searched = Vec::with_capacity(search_paths.len());

    if let Some(path) = plugin_config.path() {
        trace!(path = %path.display(), "checking plugin path");

        let manifest_candidate = path.join(MANIFEST_FILE_NAME);
        if manifest_candidate.is_file() {
            manifest = Some((path.to_path_buf(), Manifest::new(&manifest_candidate)?));
        }

        searched.push(path.to_path_buf());
    } else {
        for path in search_paths {
            let candidate = path.join(name);
            trace!(path = %candidate.display(), "checking plugin path");

            searched.push(candidate.clone());

            let manifest_candidate = candidate.join(MANIFEST_FILE_NAME);
            if manifest_candidate.is_file() {
                manifest = Some((candidate.clone(), Manifest::new(&manifest_candidate)?));
                break;
            }
        }
    }

    let (path, manifest) = match manifest {
        Some(v) => (v.0, v.1),
        None => {
            return Err(Error::PluginNotFound {
                name: name.to_owned(),
                searched,
            });
        }
    };

    if manifest.name() != name {
        return Err(Error::Manifest {
            path: path.clone(),
            reason: format!(
                "manifest in {} advertises name \"{}\", expected \"{name}\"",
                path.display(),
                manifest.name()
            ),
        });
    }

    trace!(path = %path.display(), "found manifest");
    trace!(?manifest, "parsed manifest");

    Plugin::new(&path, &manifest)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use tempfile::TempDir;

    use super::*;

    fn write_manifest(dir: &Path, content: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(MANIFEST_FILE_NAME);
        fs::write(&path, content).unwrap();
        path
    }

    fn valid_manifest(name: &str, command: &str, description: Option<&str>) -> String {
        let mut s = format!(
            r#"
manifest = 0
name = "{name}"
version = "0.1.0"
protocols = [{proto}]
command = ["{command}"]
resources = ["{name}.item"]
"#,
            proto = version::PLUGIN_PROTOCOL
        );
        if let Some(desc) = description {
            let _ = writeln!(s, "description = \"{desc}\"");
        }
        s
    }

    fn plugin_cfg(path: Option<PathBuf>) -> config::Plugin {
        config::Plugin::new(path, BTreeMap::new())
    }

    #[test]
    fn program_resolves_absolute_capability_and_local_commands() {
        let dir = Path::new("plugins/file");
        let abs = if cfg!(windows) {
            r"C:\bin\tool.exe"
        } else {
            "/usr/bin/tool"
        };

        assert_eq!(
            Program::new(&[abs.to_owned()], dir),
            Ok(Program::Absolute(PathBuf::from(abs)))
        );
        assert_eq!(
            Program::new(&["{python}".to_owned(), "main.py".to_owned()], dir),
            Ok(Program::Capability("python".to_owned()))
        );
        assert_eq!(
            Program::new(&["./run".to_owned()], dir),
            Ok(Program::Local(dir.join("run")))
        );
    }

    #[test]
    fn program_rejects_empty_and_invalid_commands() {
        let dir = Path::new("plugins/file");
        assert_eq!(Program::new(&[], dir), Err("no command".to_owned()));

        for bad in ["tool", "../tool", "{unclosed", "unopened}"] {
            assert!(
                Program::new(&[bad.to_owned()], dir).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn manifest_parses_valid_v0_file() {
        let dir = TempDir::new().unwrap();
        let path = write_manifest(
            dir.path(),
            &format!(
                r#"
manifest = 0
name = "file"
version = "0.1.0"
description = "Manage files"
os = "linux"
protocols = [99, {}]
requires = ["python"]
command = ["./file"]
resources = ["file.link"]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );

        let manifest = Manifest::new(&path).unwrap();
        assert_eq!(manifest.name(), "file");
        assert_eq!(manifest.description(), Some("Manage files"));
        assert_eq!(manifest.command(), ["./file"]);
    }

    #[test]
    fn manifest_rejects_unsupported_version() {
        let dir = TempDir::new().unwrap();
        let path = write_manifest(dir.path(), "manifest = 99\n");

        match Manifest::new(&path) {
            Err(Error::Manifest { reason, .. }) => {
                assert!(
                    reason.contains("invalid manifest version: 99"),
                    "unexpected reason: {reason}"
                );
            }
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn manifest_rejects_incompatible_protocol_version() {
        let dir = TempDir::new().unwrap();
        let incompatible = version::PLUGIN_PROTOCOL + 1;
        let path = write_manifest(
            dir.path(),
            &format!(
                r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{incompatible}]
command = ["./file"]
resources = ["file.link"]
"#
            ),
        );

        assert!(
            matches!(Manifest::new(&path), Err(Error::Manifest { .. })),
            "incompatible protocol should be rejected"
        );
    }

    #[test]
    fn manifest_rejects_unknown_fields_and_missing_files() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("missing.toml");
        assert!(
            matches!(Manifest::new(&missing), Err(Error::Manifest { .. })),
            "missing manifest should fail"
        );

        let content = format!("{}extra = true\n", valid_manifest("file", "./file", None));
        let path = write_manifest(dir.path(), &content);
        assert!(
            matches!(Manifest::new(&path), Err(Error::Manifest { .. })),
            "unknown field in manifest should fail"
        );
    }

    #[test]
    fn collect_rejects_invalid_plugin_names() {
        for bad in ["", "a/b", "a.b", "a b", "café"] {
            let plugins = BTreeMap::from([(bad.to_owned(), plugin_cfg(None))]);
            match collect(&plugins, &[]) {
                Err(Error::Name(name)) => assert_eq!(name, bad),
                r => panic!("unexpected result for {bad:?}: {r:?}"),
            }
        }
    }

    #[test]
    fn collect_searches_paths_in_order_of_precedence() {
        let dir = TempDir::new().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");

        write_manifest(
            &first.join("my_plugin-1"),
            &valid_manifest("my_plugin-1", "./first-bin", Some("from first")),
        );
        write_manifest(
            &second.join("my_plugin-1"),
            &valid_manifest("my_plugin-1", "./second-bin", Some("from second")),
        );

        let plugins = BTreeMap::from([("my_plugin-1".to_owned(), plugin_cfg(None))]);
        let found = collect(&plugins, &[first.clone(), second]).unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, first.join("my_plugin-1"));
        assert_eq!(found[0].manifest.description(), Some("from first"));
        assert_eq!(
            found[0].program,
            Program::Local(first.join("my_plugin-1").join("first-bin"))
        );
    }

    #[test]
    fn collect_uses_explicit_plugin_path_instead_of_search_paths() {
        let dir = TempDir::new().unwrap();
        let search_dir = dir.path().join("search");
        let explicit_dir = dir.path().join("custom");

        write_manifest(
            &search_dir.join("file"),
            &valid_manifest("file", "./search-bin", Some("from search")),
        );
        write_manifest(
            &explicit_dir,
            &valid_manifest("file", "{python}", Some("from explicit")),
        );

        let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(Some(explicit_dir.clone())))]);
        let found = collect(&plugins, &[search_dir]).unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, explicit_dir);
        assert_eq!(found[0].manifest.description(), Some("from explicit"));
        assert_eq!(found[0].program, Program::Capability("python".to_owned()));
    }

    #[test]
    fn collect_reports_all_searched_paths_when_not_found() {
        let dir = TempDir::new().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");

        let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
        match collect(&plugins, &[a.clone(), b.clone()]) {
            Err(Error::PluginNotFound { name, searched }) => {
                assert_eq!(name, "file");
                assert_eq!(searched, [a.join("file"), b.join("file")]);
            }
            r => panic!("unexpected result: {r:?}"),
        }

        let explicit = dir.path().join("explicit");
        let explicit_plugins =
            BTreeMap::from([("file".to_owned(), plugin_cfg(Some(explicit.clone())))]);
        match collect(&explicit_plugins, &[a]) {
            Err(Error::PluginNotFound { name, searched }) => {
                assert_eq!(name, "file");
                assert_eq!(searched, [explicit]);
            }
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn collect_rejects_manifest_with_mismatched_name() {
        let dir = TempDir::new().unwrap();
        let plugin_dir = dir.path().join("file");
        write_manifest(&plugin_dir, &valid_manifest("other", "./file", None));

        let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
        assert!(
            matches!(
                collect(&plugins, &[dir.path().to_path_buf()]),
                Err(Error::Manifest { .. })
            ),
            "mismatched manifest name should be rejected"
        );
    }

    #[test]
    fn collect_rejects_manifest_with_invalid_command() {
        let dir = TempDir::new().unwrap();
        let plugin_dir = dir.path().join("file");
        write_manifest(&plugin_dir, &valid_manifest("file", "bare-cmd", None));

        let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
        assert!(
            matches!(
                collect(&plugins, &[dir.path().to_path_buf()]),
                Err(Error::Manifest { .. })
            ),
            "invalid command in manifest should be rejected"
        );
    }
}
