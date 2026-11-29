use std::{
    fs,
    path::{Path, PathBuf},
    result,
};

use log::{info, trace};
use serde::Deserialize;
use thiserror::Error;

use crate::{
    config::{self, PluginMap},
    error, version,
};

const MANIFEST_FILE_NAME: &str = "plugin.toml";

pub type ProtocolVersion = u32;
type ManifestVersion = u32;
type Result<T> = result::Result<T, Error>;

#[derive(Debug, Default)]
pub struct Plugin {
    pub path: PathBuf,
    #[expect(dead_code, reason = "will be used")]
    manifest: Manifest,
    name: String,
}

impl Plugin {
    fn new(path: &Path, manifest: &Manifest) -> Self {
        Self {
            path: path.to_path_buf(),
            manifest: manifest.clone(),
            name: manifest.name().to_owned(),
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid plugin name: {0}")]
    Name(String),
    #[error("invalid manifest at {}: {reason}", .path.display())]
    Manifest { path: PathBuf, reason: String },
    #[error("plugin {name} not found, searched:{}", error::path_list(.searched))]
    PluginNotFound {
        name: String,
        searched: Vec<PathBuf>,
    },
}

#[derive(Deserialize)]
struct ManifestHeader {
    manifest: ManifestVersion,
}

/// A parsed plugin manifest. Each of the variants represents a manifest version
/// as they require their own handling.
#[derive(Clone, Debug)]
enum Manifest {
    V0(ManifestFile),
}

impl Manifest {
    fn new(path: &Path) -> Result<Self> {
        let data = fs::read_to_string(path).map_err(|e| Error::Manifest {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        let header: ManifestHeader = toml::from_str(&data).map_err(|e| Error::Manifest {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;

        let manifest = match header.manifest {
            0 => Self::V0(toml::from_str(&data).map_err(|e| Error::Manifest {
                path: path.to_path_buf(),
                reason: e.to_string(),
            })?),
            v => {
                return Err(Error::Manifest {
                    path: path.to_path_buf(),
                    reason: format!("invalid manifest version: {v}"),
                });
            }
        };

        if !manifest.protocols().contains(&version::PLUGIN_PROTOCOL) {
            return Err(Error::Manifest {
                path: path.to_path_buf(),
                reason: format!(
                    "plugin supports protocol versions {:?}, wanted {}",
                    manifest.protocols(),
                    version::PLUGIN_PROTOCOL
                ),
            });
        }

        Ok(manifest)
    }

    fn name(&self) -> &str {
        match self {
            Self::V0(f) => &f.name,
        }
    }

    fn protocols(&self) -> &[ProtocolVersion] {
        match self {
            Self::V0(f) => &f.protocols,
        }
    }
}

impl Default for Manifest {
    fn default() -> Self {
        Self::V0(ManifestFile::default())
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct ManifestFile {
    #[expect(dead_code, reason = "will be used")]
    description: Option<String>,
    name: String,
    protocols: Vec<ProtocolVersion>,
    #[serde(rename = "manifest")]
    _manifest_version: ManifestVersion,
}

pub fn collect(plugins: &PluginMap, search_paths: &[PathBuf]) -> Result<Vec<Plugin>> {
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
            plugin.name,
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

    if let Some(path) = &plugin_config.path {
        trace!("looking for plugin \"{name}\" at {}", path.display());

        let manifest_candidate = path.join(MANIFEST_FILE_NAME);
        if manifest_candidate.is_file() {
            manifest = Some((path.clone(), Manifest::new(&manifest_candidate)?));
        }

        searched.push(path.clone());
    } else {
        for path in search_paths {
            let candidate = path.join(name);
            trace!("looking for plugin \"{name}\" at {}", candidate.display());

            searched.push(candidate.clone());

            let manifest_candidate = candidate.join(MANIFEST_FILE_NAME);
            if manifest_candidate.is_file() {
                manifest = Some((candidate, Manifest::new(&manifest_candidate)?));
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

    Ok(Plugin::new(&path, &manifest))
}
