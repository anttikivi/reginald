mod error;
mod manifest;

#[cfg(test)]
mod tests;

pub use error::Error;
pub use manifest::ProtocolVersion;

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Component, Path, PathBuf},
    result,
};

use error::Result;
use manifest::MANIFEST_FILE_NAME;
use manifest::Resource;

use crate::{
    config,
    host::{Host, Os},
};

/// The extensions that Windows runs without help, matched without regard to
/// case.
const WINDOWS_EXECUTABLE_EXTENSIONS: [&str; 4] = ["exe", "com", "bat", "cmd"];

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
            program: Program::new(manifest.command(), manifest.requires(), path, host.os())
                .map_err(|e| Error::Manifest {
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
    fn new(
        command: &[String],
        requires: &[String],
        path: &Path,
        os: Os,
    ) -> result::Result<Self, String> {
        let s = command.first().ok_or("no command")?;

        if Path::new(s).is_absolute() {
            return Ok(Self::Absolute(PathBuf::from(s)));
        }

        if let Some(cap) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            if !manifest::is_valid_name(cap) {
                return Err(format!("invalid command \"{s}\""));
            }

            if !requires.iter().any(|r| r == cap) {
                return Err(format!(
                    "command capability \"{cap}\" is not listed in `requires`"
                ));
            }

            return Ok(Self::Capability(cap.to_owned()));
        }

        if let Some(rel) = s.strip_prefix("./") {
            return Self::resolve_local(rel, path, os).map(Self::Local);
        }

        Err(format!("invalid command \"{s}\""))
    }

    fn resolve_local(rel: &str, plugin_dir: &Path, os: Os) -> result::Result<PathBuf, String> {
        // `Path::components` drops a trailing `.`, so `./bin/.` would quietly
        // turn into `./bin`. Reject it here like `./bin/`.
        let last = if cfg!(windows) {
            rel.rsplit(['/', '\\']).next()
        } else {
            rel.rsplit('/').next()
        };
        if matches!(last, None | Some("" | ".")) {
            return Err(format!("invalid command \"./{rel}\""));
        }

        let mut parts = Vec::new();
        for component in Path::new(rel).components() {
            match component {
                Component::Normal(part) => parts.push(part),
                Component::CurDir => {}
                Component::ParentDir if parts.is_empty() => {
                    return Err(format!("command \"./{rel}\" leaves the plugin directory"));
                }
                Component::ParentDir => {
                    parts.pop();
                }
                Component::Prefix(_) | Component::RootDir => {
                    return Err(format!("invalid command \"./{rel}\""));
                }
            }
        }

        if parts.is_empty() {
            return Err(format!("invalid command \"./{rel}\""));
        }

        let mut full = plugin_dir.to_path_buf();
        for part in parts {
            full.push(part);
        }

        if os == Os::Windows && !has_windows_executable_extension(&full) {
            // Append instead of using `set_extension` so that a name with a
            // dot, like `tool-1.2`, keeps its whole name.
            let mut s = full.into_os_string();
            s.push(".exe");
            full = PathBuf::from(s);
        }

        check_inside(&full, plugin_dir)
            .map_err(|reason| format!("command \"./{rel}\" {reason}"))?;

        Ok(full)
    }
}

fn has_windows_executable_extension(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        WINDOWS_EXECUTABLE_EXTENSIONS
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

/// Checks that `full`, a path in `plugin_dir`, does not resolve to a place
/// outside of `plugin_dir` through symbolic links.
///
/// The check resolves the longest part of `full` that exists, so it catches a
/// linked directory even if the program in it does not exist yet. If
/// `plugin_dir` does not exist, there is nothing to resolve and the check
/// passes. Whether the program exists is checked when the plugin is started.
fn check_inside(full: &Path, plugin_dir: &Path) -> result::Result<(), String> {
    let Ok(root) = plugin_dir.canonicalize() else {
        return Ok(());
    };

    for path in full.ancestors() {
        if path.symlink_metadata().is_err() {
            continue;
        }

        let real = path
            .canonicalize()
            .map_err(|e| format!("cannot be resolved: {e}"))?;

        if !real.starts_with(&root) {
            return Err(format!(
                "resolves to \"{}\", outside of the plugin directory",
                real.display()
            ));
        }

        return Ok(());
    }

    Ok(())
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
