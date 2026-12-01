use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    result,
};

use log::{info, trace};
use serde::Deserialize;
use thiserror::Error;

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

#[derive(Debug)]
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

        trace!("looking for plugin \"{key}\"");
        let plugin = search_plugin(key, value, search_paths)?;
        info!(
            "found plugin \"{}\" from {}",
            plugin.manifest.name(),
            plugin.path.display()
        );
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
        trace!("looking for plugin \"{name}\" at {}", path.display());

        let manifest_candidate = path.join(MANIFEST_FILE_NAME);
        if manifest_candidate.is_file() {
            manifest = Some((path.to_path_buf(), Manifest::new(&manifest_candidate)?));
        }

        searched.push(path.to_path_buf());
    } else {
        for path in search_paths {
            let candidate = path.join(name);
            trace!("looking for plugin \"{name}\" at {}", candidate.display());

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

    trace!("found manifest for \"{name}\" in {}", path.display());
    trace!("parsed manifest {manifest:?}");

    Plugin::new(&path, &manifest)
}
