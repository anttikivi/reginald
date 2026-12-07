use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use tracing::{debug, info, info_span, trace};

use crate::{
    config,
    host::{Os, Set},
    version,
};

use super::Error;
use super::Result;

pub(super) const MANIFEST_FILE_NAME: &str = "plugin.toml";

pub type ProtocolVersion = u32;
type Version = u32;

/// A parsed plugin manifest. Each of the variants represents a manifest version
/// as they require their own handling.
#[derive(Clone, Debug)]
pub(super) enum Manifest {
    V0(File),
}

impl Manifest {
    pub(super) fn new(manifest_path: &Path) -> Result<Self> {
        let data = fs::read_to_string(manifest_path).map_err(|e| Error::Manifest {
            path: manifest_path.to_path_buf(),
            reason: e.to_string(),
        })?;
        let header: Header = toml::from_str(&data).map_err(|e| Error::Manifest {
            path: manifest_path.to_path_buf(),
            reason: e.to_string(),
        })?;

        let manifest = match header.manifest_version {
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
    pub(super) fn command(&self) -> &[String] {
        match self {
            Self::V0(f) => &f.command,
        }
    }

    #[must_use]
    pub(super) fn description(&self) -> Option<&str> {
        match self {
            Self::V0(f) => f.description.as_deref(),
        }
    }

    #[must_use]
    pub(super) fn name(&self) -> &str {
        match self {
            Self::V0(f) => &f.name,
        }
    }

    pub(super) fn os(&self) -> &Set<Os> {
        match self {
            Self::V0(f) => &f.os,
        }
    }

    pub(super) fn protocols(&self) -> &[ProtocolVersion] {
        match self {
            Self::V0(f) => &f.protocols,
        }
    }

    pub(super) fn requires(&self) -> &[String] {
        match self {
            Self::V0(f) => &f.requires,
        }
    }

    pub(super) fn resources(&self) -> &BTreeMap<String, Resource> {
        match self {
            Self::V0(f) => &f.resources,
        }
    }

    pub(super) fn version(&self) -> &String {
        match self {
            Self::V0(f) => &f.version,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct File {
    command: Vec<String>,
    description: Option<String>,
    name: String,
    #[serde(default)]
    os: Set<Os>,
    protocols: Vec<ProtocolVersion>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    resources: BTreeMap<String, Resource>,
    version: String,
    #[serde(rename = "manifest")]
    _manifest_version: Version,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct Resource {
    #[expect(dead_code, reason = "will be used")]
    description: Option<String>,
    #[expect(dead_code, reason = "will be used")]
    #[serde(default)]
    provides: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Header {
    #[serde(rename = "manifest")]
    manifest_version: Version,
}

/// Finds and loads the manifests for all enabled plugins.
///
/// # Errors
///
/// Returns an error if a plugin name is invalid, a plugin cannot be found in
/// `search_path`, or its manifest is missing or invalid.
pub(super) fn collect(
    plugins: &BTreeMap<String, config::Plugin>,
    search_path: &[PathBuf],
) -> Result<Vec<(PathBuf, Manifest)>> {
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

        if !value.enable() {
            debug!("plugin is disabled, skipping");
            continue;
        }

        trace!("looking for manifest");
        let manifest = search(key, value, search_path)?;
        info!(path = %manifest.0.display(), "found manifest");
        found.push(manifest);
    }

    Ok(found)
}

fn search(
    name: &str,
    plugin_config: &config::Plugin,
    search_path: &[PathBuf],
) -> Result<(PathBuf, Manifest)> {
    // Store the final full path and the parsed manifest.
    let mut found = None;
    let mut searched = Vec::with_capacity(search_path.len());

    if let Some(path) = plugin_config.path() {
        trace!(path = %path.display(), "checking plugin path");

        let candidate = path.join(MANIFEST_FILE_NAME);
        if candidate.is_file() {
            found = Some((path.to_path_buf(), Manifest::new(&candidate)?));
        }

        searched.push(path.to_path_buf());
    } else {
        for path in search_path {
            let candidate_dir = path.join(name);
            trace!(path = %candidate_dir.display(), "checking plugin path");

            searched.push(candidate_dir.clone());

            let candidate = candidate_dir.join(MANIFEST_FILE_NAME);
            if candidate.is_file() {
                found = Some((candidate_dir, Manifest::new(&candidate)?));
                break;
            }
        }
    }

    let (path, manifest) = match found {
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

    Ok((path, manifest))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::plugin::tests::{valid_manifest, write_manifest};

    #[test]
    fn parses_valid_v0_file() {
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

[resources.link]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );

        let manifest = Manifest::new(&path).unwrap();
        assert_eq!(manifest.name(), "file");
        assert_eq!(manifest.description(), Some("Manage files"));
        assert_eq!(manifest.command(), ["./file"]);
        assert!(manifest.os().contains(Os::Linux), "os should contain linux");
        assert!(
            !manifest.os().contains(Os::Macos),
            "os should not contain macos"
        );
        assert!(
            manifest.resources().contains_key("link"),
            "resources should contain link"
        );
    }

    #[test]
    fn os_and_resources_are_optional() {
        let dir = TempDir::new().unwrap();
        let path = write_manifest(
            dir.path(),
            &format!(
                r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{}]
command = ["./file"]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );

        let manifest = Manifest::new(&path).unwrap();
        assert_eq!(manifest.os(), &Set::default());
        assert!(
            manifest.resources().is_empty(),
            "resources should default to empty"
        );
    }

    #[test]
    fn parses_os_list_and_rejects_unknown_os() {
        let dir = TempDir::new().unwrap();
        let base = valid_manifest("file", "./file", None);

        let path = write_manifest(dir.path(), &format!("{base}os = [\"linux\", \"macos\"]\n"));
        let manifest = Manifest::new(&path).unwrap();
        assert!(manifest.os().contains(Os::Linux), "os should contain linux");
        assert!(manifest.os().contains(Os::Macos), "os should contain macos");
        assert!(
            !manifest.os().contains(Os::Windows),
            "os should not contain windows"
        );

        for bad in ["os = \"bsd\"\n", "os = []\n"] {
            let bad_path = write_manifest(dir.path(), &format!("{base}{bad}"));
            assert!(
                matches!(Manifest::new(&bad_path), Err(Error::Manifest { .. })),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_unsupported_version() {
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
    fn rejects_incompatible_protocol_version() {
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

[resources.link]
"#
            ),
        );

        assert!(
            matches!(Manifest::new(&path), Err(Error::Manifest { .. })),
            "incompatible protocol should be rejected"
        );
    }

    #[test]
    fn rejects_unknown_fields_and_missing_files() {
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
}
