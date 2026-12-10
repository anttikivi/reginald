mod error;
mod manifest;

#[cfg(test)]
mod tests;

pub use error::Error;
pub use manifest::ProtocolVersion;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    path::{Component, Path, PathBuf},
    result,
};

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
            program: Program::new(manifest.command(), manifest.requires(), path).map_err(|e| {
                Error::Manifest {
                    path: path.join(MANIFEST_FILE_NAME),
                    reason: e,
                }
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
    fn new(command: &[String], requires: &[String], path: &Path) -> result::Result<Self, String> {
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
            return Self::resolve_local(rel, path).map(Self::Local);
        }

        Err(format!("invalid command \"{s}\""))
    }

    fn resolve_local(rel: &str, plugin_dir: &Path) -> result::Result<PathBuf, String> {
        // `Path::components` drops a trailing `.`, so `./bin/.` would quietly
        // turn into `./bin`, and a trailing `..` such as `./a/b/..` names a
        // directory too. Reject them here like `./bin/`.
        let last = if cfg!(windows) {
            rel.rsplit(['/', '\\']).next()
        } else {
            rel.rsplit('/').next()
        };
        if matches!(last, None | Some("" | "." | "..")) {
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

        // An empty `plugin_dir` would yield a bare filename (searching `PATH`
        // when run) and make `canonicalize` fail with `NotFound`, skipping the
        // containment check. Treat it as `.` instead.
        let plugin_dir = if plugin_dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            plugin_dir
        };

        let mut full = plugin_dir.to_path_buf();
        for part in parts {
            full.push(part);
        }

        // On Windows, `Command` runs `<path>.exe` if it exists and the path
        // does not end in `.exe`, and otherwise the path as written. Either
        // may be the program, so both must stay inside the plugin directory.
        if cfg!(windows)
            && let Some(exe) = windows_exe_candidate(&full)
        {
            check_inside(&exe, plugin_dir).map_err(|reason| {
                format!("command \"./{rel}\" (\"{}\") {reason}", exe.display())
            })?;
        }
        check_inside(&full, plugin_dir)
            .map_err(|reason| format!("command \"./{rel}\" {reason}"))?;

        Ok(full)
    }
}

/// Returns `<path>.exe` if `Command` on Windows would try it before `path`,
/// that is when `path` does not already end in `.exe`, ignoring case.
fn windows_exe_candidate(path: &Path) -> Option<PathBuf> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let suffix = bytes
        .get(bytes.len().saturating_sub(4)..)
        .unwrap_or_default();
    if suffix.eq_ignore_ascii_case(b".exe") {
        return None;
    }

    // Append instead of using `set_extension` so that a name with a dot keeps
    // its whole name.
    let mut s = OsString::from(path.as_os_str());
    s.push(".exe");
    Some(PathBuf::from(s))
}

/// Checks that `full`, a path in `plugin_dir`, does not resolve to a place
/// outside of `plugin_dir` through symbolic links.
///
/// The check resolves the longest part of `full` that exists, so it catches a
/// linked directory even if the program in it does not exist yet. If
/// `plugin_dir` does not exist, there is nothing to resolve and the check
/// passes. Whether the program exists is checked when the plugin is started.
fn check_inside(full: &Path, plugin_dir: &Path) -> result::Result<(), String> {
    let root = match plugin_dir.canonicalize() {
        Ok(root) => root,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot resolve plugin directory: {e}")),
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
