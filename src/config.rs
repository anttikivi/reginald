mod error;
mod expand;
mod paths;
mod raw;
#[cfg(test)]
mod tests;
mod when;

pub use error::Error;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fmt::Display,
    mem,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    result, thread,
};

use serde::Deserialize;
use serde_json::{Map, Value};
use toml::Table;
use tracing::{info, level_filters::LevelFilter};

use crate::host::Host;
#[cfg(windows)]
use crate::known_folder;
use error::Result;
use raw::{PluginOverride, RawConfig, RawPlugin, RawResource, ResourceOverride};

#[derive(Debug)]
pub struct Config {
    excluded_plugins: BTreeSet<String>,
    excluded_resources: BTreeSet<String>,
    home: Option<PathBuf>,
    host: Host,
    jobs: usize,
    log_level: LevelFilter,
    plugin_path: Vec<PathBuf>,
    plugins: BTreeMap<String, Plugin>,
    resources: BTreeMap<String, Resource>,
}

impl Config {
    /// Creates a new [`Config`] from [`RawConfig`].
    fn new(
        mut raw: RawConfig,
        opts: &LoadOptions,
        host: Host,
        var: impl Fn(&str) -> Option<OsString>,
        home: Option<&Path>,
    ) -> Result<Self> {
        raw.validate()?;

        let overrides = mem::take(&mut raw.overrides);
        for o in when::active_overrides(overrides.global, host, |o| &o.when) {
            raw.apply(o);
        }

        let jobs = opts.jobs.unwrap_or(raw.jobs);
        let log_level = opts.log_level.unwrap_or(raw.log_level);
        let plugin_path =
            resolve_plugin_path(raw.plugin_path, opts.plugin_path.as_deref(), &var, home)?;
        let HostEntries {
            active: plugins,
            excluded: excluded_plugins,
        } = resolve_plugins(raw.plugins, overrides.plugins, host, &var, home)?;
        let HostEntries {
            active: resources,
            excluded: excluded_resources,
        } = resolve_resources(raw.resources, overrides.resources, host)?;

        Ok(Config {
            excluded_plugins,
            excluded_resources,
            home: home.map(Path::to_owned),
            host,
            jobs,
            log_level,
            plugin_path,
            plugins,
            resources,
        })
    }

    pub(crate) fn host(&self) -> Host {
        self.host
    }

    pub(crate) fn is_plugin_excluded(&self, name: &str) -> bool {
        self.excluded_plugins.contains(name)
    }

    pub(crate) fn is_resource_excluded(&self, name: &str) -> bool {
        self.excluded_resources.contains(name)
    }

    /// Expands a required runtime path with the same home directory as the
    /// plugin paths. Unused bindings are never expanded.
    pub(crate) fn resolve_runtime_path(
        &self,
        plugin: &str,
        capability: &str,
        path: &Path,
        var: &impl Fn(&str) -> Option<OsString>,
    ) -> Result<PathBuf> {
        resolve_path(
            path,
            format_args!("plugin {plugin:?} runtime {capability:?} path"),
            var,
            self.home.as_deref(),
        )
    }

    /// Maximum number of plugins working concurrently, or zero for no limit.
    #[must_use]
    pub fn jobs(&self) -> usize {
        self.jobs
    }

    #[must_use]
    pub fn log_level(&self) -> LevelFilter {
        self.log_level
    }

    /// The directories searched for plugins, in order of precedence.
    #[must_use]
    pub fn plugin_path(&self) -> &[PathBuf] {
        &self.plugin_path
    }

    #[must_use]
    pub fn plugins(&self) -> &BTreeMap<String, Plugin> {
        &self.plugins
    }

    #[must_use]
    pub fn resources(&self) -> &BTreeMap<String, Resource> {
        &self.resources
    }
}

/// Resolved configuration for a plugin.
///
/// The paths of a disabled plugin are not expanded, so it has no path or
/// runtimes here even if the config file sets them.
#[derive(Debug)]
pub struct Plugin {
    enable: bool,
    path: Option<PathBuf>,
    runtimes: BTreeMap<String, Binding>,
}

impl Plugin {
    #[cfg(test)]
    pub(crate) fn new(
        enable: bool,
        path: Option<PathBuf>,
        runtimes: BTreeMap<String, Binding>,
    ) -> Self {
        Self {
            enable,
            path,
            runtimes,
        }
    }

    #[must_use]
    pub fn enable(&self) -> bool {
        self.enable
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Bindings after overrides, with paths and resource names as written.
    #[must_use]
    pub fn runtimes(&self) -> &BTreeMap<String, Binding> {
        &self.runtimes
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Binding {
    Path(PathBuf),
    Resource(String),
}

/// Resolved configuration for a resource.
///
/// The parameters are kept as they are in the config file. They are expanded
/// only once it is known whether the resource can run.
#[derive(Debug)]
pub struct Resource {
    enable: bool,
    depends_on: Vec<String>,
    params: Table,
    provides: Vec<String>,
    ty: (String, String),
}

impl Resource {
    #[must_use]
    pub fn enable(&self) -> bool {
        self.enable
    }

    #[must_use]
    pub fn depends_on(&self) -> &[String] {
        &self.depends_on
    }

    /// Expands the parameters into a JSON object ready to send to the plugin.
    ///
    /// The error starts with the path to the invalid value in the parameters.
    pub(crate) fn expand_params(
        &self,
        var: &impl Fn(&str) -> Option<OsString>,
    ) -> result::Result<Map<String, Value>, String> {
        expand::expand_params(&self.params, var)
    }

    /// The capabilities the resource provides in addition to those of its type.
    #[must_use]
    pub fn provides(&self) -> &[String] {
        &self.provides
    }

    /// The names of the plugin and the resource type in it.
    #[must_use]
    pub fn ty(&self) -> (&str, &str) {
        (&self.ty.0, &self.ty.1)
    }
}

#[derive(Debug, Default)]
pub struct LoadOptions {
    pub config_file: Option<PathBuf>,
    pub jobs: Option<usize>,
    pub log_level: Option<LevelFilter>,
    pub plugin_path: Option<Vec<PathBuf>>,
}

/// Loads the configuration file, applies overrides and resolves plugin paths.
/// Runtime bindings and resource parameters are resolved after plugin collection.
///
/// Environment variables are read only through `var`. `home` is the user's home
/// directory. It can be `None` if it is not known, which is an error only if
/// the config file uses `~`.
///
/// # Errors
///
/// Returns an error if the config file cannot be found, read, or parsed, if it
/// has an invalid name, if expansion fails or results in an empty path, or if an
/// enabled resource depends on an undefined resource or one excluded on this
/// host.
pub fn load(
    opts: &LoadOptions,
    host: Host,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<Config> {
    let (config_data, config_path) = if let Some(path) = &opts.config_file {
        paths::read_file(path)?
    } else {
        #[cfg(windows)]
        let paths = paths::search_paths(known_folder::path);
        #[cfg(not(windows))]
        let paths = paths::search_paths(&var, home);
        paths::read_first(paths)?
    };
    info!(path = %config_path.display(), "read config file");
    Config::new(
        RawConfig::parse(&config_data, &config_path)?,
        opts,
        host,
        var,
        home,
    )
}

fn default_jobs() -> usize {
    thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

fn resolve_plugin_path(
    raw_plugin_path: Option<Vec<PathBuf>>,
    opts_plugin_path: Option<&[PathBuf]>,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    if let Some(paths) = opts_plugin_path {
        Ok(paths.to_vec())
    } else if let Some(mut paths) = raw_plugin_path {
        for p in &mut paths {
            *p = resolve_path(p, "plugin-path entry", &var, home)?;
        }
        Ok(paths)
    } else {
        #[cfg(windows)]
        let paths = paths::default_plugin_path(known_folder::path);
        #[cfg(not(windows))]
        let paths = paths::default_plugin_path(&var, home);
        Ok(paths)
    }
}

/// Expands `raw` and rejects an empty result.
///
/// An empty path would silently mean the working directory once something is
/// joined to it. `field` names the path in the error.
fn resolve_path(
    raw: &Path,
    field: impl Display,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    let path = expand::expand_path(raw, var, home)?;
    if path.as_os_str().is_empty() {
        let reason = if raw.as_os_str().is_empty() {
            "is empty"
        } else {
            "expands to an empty path"
        };
        return Err(Error::Invalid(format!(
            "{field} \"{}\" {reason}",
            raw.display()
        )));
    }
    Ok(path)
}

struct HostEntries<T> {
    active: BTreeMap<String, T>,
    excluded: BTreeSet<String>,
}

fn resolve_plugins(
    mut raw_plugins: BTreeMap<String, RawPlugin>,
    plugin_overrides: BTreeMap<String, Vec<PluginOverride>>,
    host: Host,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<HostEntries<Plugin>> {
    for (key, overrides) in plugin_overrides {
        let plugin = raw_plugins
            .get_mut(&key)
            .ok_or_else(|| Error::UnknownOverride {
                ty: "plugin".to_owned(),
                key,
            })?;

        if !plugin.when.matches(host) {
            continue;
        }

        for o in when::active_overrides(overrides, host, |o| &o.when) {
            plugin.apply(o);
        }
    }

    let mut active = BTreeMap::new();
    let mut excluded = BTreeSet::new();
    for (k, p) in raw_plugins {
        if !p.when.matches(host) {
            excluded.insert(k);
            continue;
        }

        if !p.enable {
            let plugin = Plugin {
                enable: false,
                path: None,
                runtimes: BTreeMap::new(),
            };
            active.insert(k, plugin);
            continue;
        }

        let path = p
            .path
            .map(|p| resolve_path(&p, format_args!("plugin {k:?} path"), &var, home))
            .transpose()?;
        active.insert(
            k,
            Plugin {
                enable: true,
                path,
                runtimes: p.runtimes,
            },
        );
    }

    Ok(HostEntries { active, excluded })
}

fn resolve_resources(
    mut raw_resources: BTreeMap<String, RawResource>,
    resource_overrides: BTreeMap<String, Vec<ResourceOverride>>,
    host: Host,
) -> Result<HostEntries<Resource>> {
    for (key, overrides) in resource_overrides {
        let resource = raw_resources
            .get_mut(&key)
            .ok_or_else(|| Error::UnknownOverride {
                ty: "resource".to_owned(),
                key,
            })?;

        if !resource.when.matches(host) {
            continue;
        }

        for o in when::active_overrides(overrides, host, |o| &o.when) {
            resource.apply(o);
        }
    }

    for (name, rr) in &raw_resources {
        if !rr.when.matches(host) || !rr.enable {
            continue;
        }

        for dependency in &rr.depends_on {
            match raw_resources.get(dependency) {
                Some(target) if target.when.matches(host) => {}
                Some(_) => {
                    return Err(Error::Invalid(format!(
                        "resource {name:?} depends on {dependency:?}, which is excluded by `when` on {host}"
                    )));
                }
                None => {
                    return Err(Error::Invalid(format!(
                        "resource {name:?} depends on undefined resource {dependency:?}"
                    )));
                }
            }
        }
    }

    let mut active = BTreeMap::new();
    let mut excluded = BTreeSet::new();
    for (name, r) in raw_resources {
        if !r.when.matches(host) {
            excluded.insert(name);
            continue;
        }
        active.insert(
            name,
            Resource {
                depends_on: r.depends_on,
                enable: r.enable,
                params: r.params,
                provides: r.provides,
                ty: r.ty,
            },
        );
    }
    Ok(HostEntries { active, excluded })
}
