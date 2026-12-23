use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    result,
};

use serde::Deserialize;
use toml::{
    Spanned,
    de::{DeTable, Deserializer},
};
use tracing::{debug, info_span, trace};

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

/// A loaded plugin manifest. Every manifest version is converted into this
/// after parsing so the rest of Reginald does not need to know which version
/// the file uses.
#[derive(Debug)]
pub(super) struct Manifest {
    /// The arguments that follow [`Manifest::program`] in `command`.
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    pub(super) args: Vec<String>,
    pub(super) description: Option<String>,
    pub(super) name: String,
    pub(super) os: Set<Os>,
    /// The first element of `command`, as written.
    pub(super) program: String,
    pub(super) protocols: Vec<ProtocolVersion>,
    pub(super) requires: Vec<String>,
    pub(super) resources: BTreeMap<String, Resource>,
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    pub(super) version: String,
}

impl Manifest {
    pub(super) fn new(manifest_path: &Path) -> Result<Self> {
        let data = fs::read_to_string(manifest_path).map_err(|source| Error::Read {
            path: manifest_path.to_path_buf(),
            source,
        })?;
        Self::parse(&data).map_err(|reason| Error::Manifest {
            path: manifest_path.to_path_buf(),
            reason,
        })
    }

    /// Parses and validates the manifest in `data`. The document is parsed once
    /// and the `manifest` key selects the format the rest of it is deserialized
    /// with.
    fn parse(data: &str) -> result::Result<Self, String> {
        let document = DeTable::parse(data).map_err(|e| e.to_string())?;
        let header: Header = deserialize(document.clone(), data)?;

        let manifest: Self = match header.manifest_version {
            0 => deserialize::<FileV0>(document, data)?.try_into()?,
            v => return Err(format!("invalid manifest version: {v}")),
        };

        manifest.validate()?;

        Ok(manifest)
    }

    fn validate(&self) -> result::Result<(), String> {
        if !crate::is_valid_name(&self.name) {
            return Err(format!("invalid plugin name \"{}\"", self.name));
        }

        for (i, v) in self.protocols.iter().enumerate() {
            if is_duplicate(&self.protocols, i, v) {
                return Err(format!("protocol version {v} is listed more than once"));
            }
        }

        if !self.protocols.contains(&version::PLUGIN_PROTOCOL) {
            return Err(format!(
                "plugin supports protocol versions {:?}, wanted {}",
                self.protocols,
                version::PLUGIN_PROTOCOL
            ));
        }

        for (i, cap) in self.requires.iter().enumerate() {
            if !crate::is_valid_name(cap) {
                return Err(format!("invalid required capability name \"{cap}\""));
            }

            if is_duplicate(&self.requires, i, cap) {
                return Err(format!(
                    "capability \"{cap}\" is listed more than once in `requires`"
                ));
            }
        }

        for (resource_type, resource) in &self.resources {
            self.validate_resource(resource_type, resource)?;
        }

        Ok(())
    }

    fn validate_resource(
        &self,
        resource_type: &str,
        resource: &Resource,
    ) -> result::Result<(), String> {
        if !crate::is_valid_name(resource_type) {
            return Err(format!("invalid resource type name \"{resource_type}\""));
        }

        for (i, cap) in resource.provides.iter().enumerate() {
            if !crate::is_valid_name(cap) {
                return Err(format!(
                    "invalid provided capability name \"{cap}\" in resource \"{resource_type}\""
                ));
            }

            if self.requires.contains(cap) {
                return Err(format!(
                    "capability \"{cap}\" is both required and provided by resource \"{resource_type}\""
                ));
            }

            if is_duplicate(&resource.provides, i, cap) {
                return Err(format!(
                    "capability \"{cap}\" is listed more than once in `provides` of resource \"{resource_type}\""
                ));
            }

            if let Some((other, _)) = self
                .resources
                .iter()
                .take_while(|(name, _)| name.as_str() != resource_type)
                .find(|(_, o)| o.provides.contains(cap))
            {
                return Err(format!(
                    "capability \"{cap}\" is provided by both resource \"{other}\" and \"{resource_type}\""
                ));
            }
        }

        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct Resource {
    #[expect(dead_code, reason = "will be used")]
    description: Option<String>,
    #[serde(default)]
    pub(super) provides: Vec<String>,
}

/// Version 0 of the manifest file format.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct FileV0 {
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

impl TryFrom<FileV0> for Manifest {
    type Error = String;

    fn try_from(file: FileV0) -> result::Result<Self, String> {
        let mut command = file.command.into_iter();
        let program = command.next().ok_or("`command` is empty")?;

        Ok(Self {
            args: command.collect(),
            description: file.description,
            name: file.name,
            os: file.os,
            program,
            protocols: file.protocols,
            requires: file.requires,
            resources: file.resources,
            version: file.version,
        })
    }
}

/// The keys every manifest version has. Only used to pick the format the full
/// document is read with.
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
/// `search_path`, or its manifest cannot be read or is invalid.
pub(super) fn collect(
    plugins: &BTreeMap<String, config::Plugin>,
    search_path: &[PathBuf],
) -> Result<Vec<(PathBuf, Manifest)>> {
    let mut found = Vec::new();

    for (key, value) in plugins {
        if !crate::is_valid_name(key) {
            return Err(Error::Name(key.clone()));
        }

        let _span = info_span!("plugin", name = key).entered();

        if !value.enable() {
            debug!("plugin is disabled, skipping");
            continue;
        }

        trace!("looking for manifest");
        let manifest = search(key, value, search_path)?;
        debug!(path = %manifest.0.display(), "found manifest");
        found.push(manifest);
    }

    Ok(found)
}

fn search(
    name: &str,
    plugin_config: &config::Plugin,
    search_path: &[PathBuf],
) -> Result<(PathBuf, Manifest)> {
    let candidates: Vec<_> = match plugin_config.path() {
        Some(path) => vec![path.to_path_buf()],
        None => search_path.iter().map(|p| p.join(name)).collect(),
    };

    let mut found = None;
    for dir in &candidates {
        trace!(path = %dir.display(), "checking plugin path");
        if let Some(manifest) = load(dir)? {
            found = Some((dir.clone(), manifest));
            break;
        }
    }

    let Some((path, manifest)) = found else {
        return Err(Error::PluginNotFound {
            name: name.to_owned(),
            searched: candidates,
        });
    };

    if manifest.name != name {
        return Err(Error::Manifest {
            path: path.join(MANIFEST_FILE_NAME),
            reason: format!(
                "manifest advertises name \"{}\", expected \"{name}\"",
                manifest.name
            ),
        });
    }

    trace!(path = %path.display(), "found manifest");
    trace!(?manifest, "parsed manifest");

    Ok((path, manifest))
}

/// Loads the manifest in `dir` or returns `None` if there is no such file. Any
/// other problem with looking up the file is an error.
fn load(dir: &Path) -> Result<Option<Manifest>> {
    let path = dir.join(MANIFEST_FILE_NAME);
    match fs::metadata(&path) {
        Ok(m) if m.is_file() => Manifest::new(&path).map(Some),
        Ok(_) => Err(Error::Manifest {
            path,
            reason: "not a regular file".to_owned(),
        }),
        // If a part of `dir` is a file, the manifest cannot exist. Windows
        // reports this as `NotFound`.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(source) => Err(Error::Read { path, source }),
    }
}

/// Deserializes `T` from the parsed document `document`, rendering any error
/// against the source text `data`.
fn deserialize<'i, T: Deserialize<'i>>(
    document: Spanned<DeTable<'i>>,
    data: &str,
) -> result::Result<T, String> {
    T::deserialize(Deserializer::from(document)).map_err(|mut e| {
        e.set_input(Some(data));
        e.to_string()
    })
}

fn is_duplicate<T: PartialEq>(items: &[T], index: usize, item: &T) -> bool {
    items.iter().take(index).any(|o| o == item)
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
command = ["./file", "--serve", "main.py"]

[resources.link]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );

        let manifest = Manifest::new(&path).unwrap();
        assert_eq!(manifest.name, "file");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.description.as_deref(), Some("Manage files"));
        assert_eq!(manifest.program, "./file");
        assert_eq!(manifest.args, ["--serve", "main.py"]);
        assert!(manifest.os.contains(Os::Linux), "os should contain linux");
        assert!(
            !manifest.os.contains(Os::Macos),
            "os should not contain macos"
        );
        assert!(
            manifest.resources.contains_key("link"),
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
        assert_eq!(manifest.os, Set::default());
        assert!(
            manifest.resources.is_empty(),
            "resources should default to empty"
        );
    }

    #[test]
    fn parses_os_list_and_rejects_unknown_os() {
        let dir = TempDir::new().unwrap();
        let base = valid_manifest("file", "./file", None);

        let path = write_manifest(dir.path(), &format!("{base}os = [\"linux\", \"macos\"]\n"));
        let manifest = Manifest::new(&path).unwrap();
        assert!(manifest.os.contains(Os::Linux), "os should contain linux");
        assert!(manifest.os.contains(Os::Macos), "os should contain macos");
        assert!(
            !manifest.os.contains(Os::Windows),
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
            matches!(Manifest::new(&missing), Err(Error::Read { .. })),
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
    fn rejects_empty_command() {
        let dir = TempDir::new().unwrap();
        let content = valid_manifest("file", "./file", None)
            .replace(r#"command = ["./file"]"#, "command = []");
        let path = write_manifest(dir.path(), &content);

        match Manifest::new(&path) {
            Err(Error::Manifest { reason, .. }) => {
                assert!(
                    reason.contains("`command` is empty"),
                    "unexpected reason: {reason}"
                );
            }
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn errors_show_the_offending_line() {
        let dir = TempDir::new().unwrap();
        let base = valid_manifest("file", "./file", None);

        for (content, line) in [
            (format!("{base}extra = true\n"), "extra = true"),
            ("manifest = \"zero\"\n".to_owned(), "manifest = \"zero\""),
        ] {
            let path = write_manifest(dir.path(), &content);
            match Manifest::new(&path) {
                Err(Error::Manifest { reason, .. }) => {
                    assert!(
                        reason.contains(line),
                        "reason should show {line:?}: {reason}"
                    );
                }
                r => panic!("unexpected result for {content:?}: {r:?}"),
            }
        }
    }

    #[test]
    fn rejects_invalid_names_in_manifest() {
        let dir = TempDir::new().unwrap();
        let bad_names = ["", "a/b", "a.b", "a b", "café"];

        for bad in bad_names {
            let path = write_manifest(dir.path(), &valid_manifest(bad, "./file", None));
            assert!(
                matches!(Manifest::new(&path), Err(Error::Manifest { .. })),
                "invalid plugin name {bad:?} should be rejected"
            );

            let base = valid_manifest("file", "./file", None);
            let req_path = write_manifest(dir.path(), &format!("{base}requires = [\"{bad}\"]\n"));
            assert!(
                matches!(Manifest::new(&req_path), Err(Error::Manifest { .. })),
                "invalid required capability {bad:?} should be rejected"
            );

            let res_path = write_manifest(
                dir.path(),
                &format!(
                    r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{}]
command = ["./file"]
resources = {{ "{bad}" = {{}} }}
"#,
                    version::PLUGIN_PROTOCOL
                ),
            );
            assert!(
                matches!(Manifest::new(&res_path), Err(Error::Manifest { .. })),
                "invalid resource type {bad:?} should be rejected"
            );

            let prov_path = write_manifest(
                dir.path(),
                &format!(
                    r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{}]
command = ["./file"]

[resources.install]
provides = ["{bad}"]
"#,
                    version::PLUGIN_PROTOCOL
                ),
            );
            assert!(
                matches!(Manifest::new(&prov_path), Err(Error::Manifest { .. })),
                "invalid provided capability {bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_duplicate_capabilities() {
        let dir = TempDir::new().unwrap();
        let header = format!(
            r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{}]
command = ["./file"]
"#,
            version::PLUGIN_PROTOCOL
        );

        for (bad, why) in [
            (
                "requires = [\"git\", \"git\"]\n",
                "duplicate required capability",
            ),
            (
                "[resources.a]\nprovides = [\"x\", \"x\"]\n",
                "duplicate provided capability in one resource",
            ),
            (
                "[resources.a]\nprovides = [\"x\"]\n[resources.b]\nprovides = [\"x\"]\n",
                "capability provided by two resources",
            ),
        ] {
            let path = write_manifest(dir.path(), &format!("{header}{bad}"));
            assert!(
                matches!(Manifest::new(&path), Err(Error::Manifest { .. })),
                "{why} should be rejected"
            );
        }

        let ok = "[resources.a]\nprovides = [\"x\"]\n[resources.b]\nprovides = [\"y\"]\n";
        let path = write_manifest(dir.path(), &format!("{header}{ok}"));
        assert!(
            Manifest::new(&path).is_ok(),
            "distinct provided capabilities should be allowed"
        );
    }

    #[test]
    fn rejects_duplicate_protocols() {
        let dir = TempDir::new().unwrap();
        let path = write_manifest(
            dir.path(),
            &format!(
                r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{0}, {0}]
command = ["./file"]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );

        assert!(
            matches!(Manifest::new(&path), Err(Error::Manifest { .. })),
            "duplicate protocol version should be rejected"
        );
    }

    #[test]
    fn rejects_self_required_capability() {
        let dir = TempDir::new().unwrap();
        let bad_path = write_manifest(
            dir.path(),
            &format!(
                r#"
manifest = 0
name = "python"
version = "0.1.0"
protocols = [{}]
requires = ["python"]
command = ["./python"]

[resources.install]
provides = ["python"]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );
        assert!(
            matches!(Manifest::new(&bad_path), Err(Error::Manifest { .. })),
            "capability both required and provided should be rejected"
        );

        let ok_path = write_manifest(
            dir.path(),
            &format!(
                r#"
manifest = 0
name = "python"
version = "0.1.0"
protocols = [{}]
requires = ["git"]
command = ["./python"]

[resources.install]
provides = ["python"]
"#,
                version::PLUGIN_PROTOCOL
            ),
        );
        assert!(
            Manifest::new(&ok_path).is_ok(),
            "distinct required and provided capabilities should be allowed"
        );
    }
}
