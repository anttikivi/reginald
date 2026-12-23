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
    thread,
};

use serde::Deserialize;
use serde_json::{Map, Value};
use tracing::{info, level_filters::LevelFilter};

use crate::host::Host;
#[cfg(windows)]
use crate::known_folder;
use error::Result;
use raw::{PluginOverride, RawConfig, RawPlugin, RawResource, ResourceOverride};

#[derive(Debug)]
pub struct Config {
    excluded_plugins: BTreeSet<String>,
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
        let ResolvedPlugins {
            active: plugins,
            excluded: excluded_plugins,
        } = resolve_plugins(raw.plugins, overrides.plugins, host, &var, home)?;
        let resources = resolve_resources(raw.resources, overrides.resources, host, &var)?;

        Ok(Config {
            excluded_plugins,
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

    /// Maximum number of concurrent plugins, or zero for no limit.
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
/// The parameters of a disabled resource are not expanded, so they are empty
/// here even if the config file sets them.
#[derive(Debug)]
pub struct Resource {
    enable: bool,
    depends_on: Vec<String>,
    params: Map<String, Value>,
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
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

    /// Expanded parameters ready to send to the plugin as a JSON object.
    #[must_use]
    pub fn params(&self) -> &Map<String, Value> {
        &self.params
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

/// Loads the configuration file and resolves path expansion, overrides from
/// `opts`, and default plugin paths.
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

struct ResolvedPlugins {
    active: BTreeMap<String, Plugin>,
    excluded: BTreeSet<String>,
}

fn resolve_plugins(
    mut raw_plugins: BTreeMap<String, RawPlugin>,
    plugin_overrides: BTreeMap<String, Vec<PluginOverride>>,
    host: Host,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<ResolvedPlugins> {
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
    for (k, mut p) in raw_plugins {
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
        for (name, binding) in &mut p.runtimes {
            if let Binding::Path(rp) = binding {
                *rp = resolve_path(
                    rp,
                    format_args!("plugin {k:?} runtime {name:?} path"),
                    &var,
                    home,
                )?;
            }
        }
        active.insert(
            k,
            Plugin {
                enable: true,
                path,
                runtimes: p.runtimes,
            },
        );
    }

    Ok(ResolvedPlugins { active, excluded })
}

fn resolve_resources(
    mut raw_resources: BTreeMap<String, RawResource>,
    resource_overrides: BTreeMap<String, Vec<ResourceOverride>>,
    host: Host,
    var: &impl Fn(&str) -> Option<OsString>,
) -> Result<BTreeMap<String, Resource>> {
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

    raw_resources
        .into_iter()
        .filter(|(_, r)| r.when.matches(host))
        .map(|(k, r)| {
            let params = if r.enable {
                expand::expand_params(r.params, var)
                    .map_err(|reason| Error::Invalid(format!("resource {k:?} params{reason}")))?
            } else {
                Map::new()
            };
            Ok((
                k,
                Resource {
                    depends_on: r.depends_on,
                    enable: r.enable,
                    params,
                    provides: r.provides,
                    ty: r.ty,
                },
            ))
        })
        .collect::<Result<_>>()
}
