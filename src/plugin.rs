mod error;
mod manifest;

#[cfg(test)]
mod tests;

pub use error::Error;
pub use manifest::ProtocolVersion;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    result,
};

use thiserror::Error;

use error::Result;
use manifest::MANIFEST_FILE_NAME;
use manifest::Resource;

use crate::{config, host::Host};

#[derive(Debug)]
pub struct Plugin {
    #[expect(dead_code, reason = "will be used")]
    command: Vec<String>,
    description: Option<String>,
    name: String,
    path: PathBuf,
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    program: Program,
    #[expect(dead_code, reason = "will be used")]
    requires: Vec<String>,
    #[expect(dead_code, reason = "will be used")]
    resources: BTreeMap<String, Resource>,
    #[expect(dead_code, reason = "will be used")]
    version: String,
}

impl Plugin {
    fn new(path: &Path, manifest: &manifest::Manifest, host: Host) -> Result<Self> {
        if !manifest.os().contains(host.os()) {
            return Err(Error::UnsupportedOs {
                name: manifest.name().to_owned(),
                os: host.os(),
            });
        }

        Ok(Self {
            command: manifest.command().to_owned(),
            description: manifest.description().map(str::to_owned),
            name: manifest.name().to_owned(),
            path: path.to_path_buf(),
            program: Program::new(manifest.command(), path).map_err(|e| Error::Manifest {
                path: path.join(MANIFEST_FILE_NAME),
                reason: e,
            })?,
            requires: manifest.requires().to_owned(),
            resources: manifest.resources().to_owned(),
            version: manifest.version().to_owned(),
        })
    }

    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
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

// TODO: Do more actual plugin work here after the base collection of plugins
// work.
/// Finds the enabled plugins and resolves their executables.
///
/// # Errors
///
/// Returns an error if a plugin name is invalid, a plugin cannot be found in
/// `search_path`, or its manifest is missing, invalid, or has an invalid
/// command.
pub fn collect(
    plugins: &BTreeMap<String, config::Plugin>,
    search_path: &[PathBuf],
    host: Host,
) -> Result<Vec<Plugin>> {
    let mut result = Vec::new();

    for (path, manifest) in manifest::collect(plugins, search_path)? {
        result.push(Plugin::new(&path, &manifest, host)?);
    }

    Ok(result)
}
