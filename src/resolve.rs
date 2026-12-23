//! Resolves the resources in the config against the collected plugins.

mod error;
#[cfg(test)]
mod tests;

pub use error::Error;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry},
    ffi::OsString,
    fmt::{self, Display, Formatter},
    path::PathBuf,
};

use serde_json::{Map, Value};
use tracing::{debug, info, warn};

use crate::{
    config::{self, Binding, Config},
    plugin::Plugin,
};
use error::Result;

/// The resources and runtimes of a config after they have been resolved.
#[derive(Debug)]
pub struct Resolution<'a> {
    resources: BTreeMap<&'a str, Resource<'a>>,
    runtimes: BTreeMap<&'a str, BTreeMap<&'a str, Runtime<'a>>>,
}

impl<'a> Resolution<'a> {
    /// Every resource in the config by name.
    #[must_use]
    pub fn resources(&self) -> &BTreeMap<&'a str, Resource<'a>> {
        &self.resources
    }

    /// The runtimes of each plugin that handles an enabled resource. They are
    /// keyed by the plugin and then by the capability, and have every capability
    /// that the plugin requires.
    #[must_use]
    pub fn runtimes(&self) -> &BTreeMap<&'a str, BTreeMap<&'a str, Runtime<'a>>> {
        &self.runtimes
    }
}

/// Where the executable for a required capability comes from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Runtime<'a> {
    /// The expanded path from the config. Whether it exists is not checked.
    Path(PathBuf),
    /// The named resource, which reports the path when it is planned or applied.
    Resource(&'a str),
}

/// A resource in the config after it has been resolved.
#[derive(Debug)]
pub enum Resource<'a> {
    Runnable(Runnable<'a>),
    Skipped(SkipReason<'a>),
}

/// A resource that is not known to be skipped before the run starts.
#[derive(Debug)]
pub struct Runnable<'a> {
    config: &'a config::Resource,
    dependencies: BTreeSet<&'a str>,
    params: Map<String, Value>,
    plugin: &'a Plugin,
    provides: BTreeSet<&'a str>,
}

impl<'a> Runnable<'a> {
    #[must_use]
    pub fn config(&self) -> &'a config::Resource {
        self.config
    }

    /// The resources that must succeed before this one runs, both those in
    /// `depends-on` and those that provide a runtime for the plugin.
    #[must_use]
    pub fn dependencies(&self) -> &BTreeSet<&'a str> {
        &self.dependencies
    }

    /// The expanded parameters ready to send to the plugin.
    #[must_use]
    pub fn params(&self) -> &Map<String, Value> {
        &self.params
    }

    /// The plugin that handles the resource.
    #[must_use]
    pub fn plugin(&self) -> &'a Plugin {
        self.plugin
    }

    /// The capabilities the resource provides, both those of its type and those
    /// listed in the config.
    #[must_use]
    pub fn provides(&self) -> &BTreeSet<&'a str> {
        &self.provides
    }
}

/// Why a resource does not run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkipReason<'a> {
    /// The named resource in `depends-on` is skipped.
    Dependency(&'a str),
    /// The resource itself is disabled.
    Disabled,
    /// The named plugin that handles the resource is disabled.
    PluginDisabled(&'a str),
    /// The resource that provides a runtime for the plugin is skipped.
    Runtime {
        capability: &'a str,
        resource: &'a str,
    },
}

impl Display for SkipReason<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dependency(name) => write!(f, "dependency {name:?} is skipped"),
            Self::Disabled => f.write_str("resource is disabled"),
            Self::PluginDisabled(name) => write!(f, "plugin {name:?} is disabled"),
            Self::Runtime {
                capability,
                resource,
            } => write!(
                f,
                "resource {resource:?} that provides runtime {capability:?} is skipped"
            ),
        }
    }
}

/// An enabled resource whose plugin is enabled too.
struct Enabled<'a> {
    config: &'a config::Resource,
    /// The names of the dependencies and the reasons to skip this resource if
    /// they are skipped.
    dependencies: Vec<(&'a str, SkipReason<'a>)>,
    name: &'a str,
    plugin: &'a Plugin,
}

/// Resolves the type of every enabled resource and the runtimes of the plugins
/// that handle them, finds the resources that are known to be skipped, and
/// expands the parameters of the rest. The result has every resource in
/// `config`.
///
/// A resource depends on the resources in its `depends-on` and on the ones that
/// provide the runtimes of its plugin.
///
/// The parameters of skipped resources are never used, so they are not expanded
/// or checked. Environment variables are read only through `var`.
///
/// `plugins` must contain every enabled plugin in `config`, as returned by
/// [`plugin::collect`](crate::plugin::collect).
///
/// # Errors
///
/// Returns an error if the plugin of an enabled resource is not declared in
/// `config`, is excluded by `when` on this host, was not loaded in `plugins`,
/// or does not have the resource's type, if a resource provides a capability
/// required by its own plugin, if a runtime of a plugin that handles
/// an enabled resource cannot be resolved, or if the parameters of a resource
/// that is not skipped cannot be expanded. The type cannot be checked if the
/// plugin is disabled.
pub fn resolve<'a>(
    config: &'a Config,
    plugins: &'a [Plugin],
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<Resolution<'a>> {
    // From here on, a plugin that is not in `plugins` is disabled.
    let plugins: BTreeMap<&str, &Plugin> = plugins
        .iter()
        .map(|p| (p.name(), p))
        .filter(|(name, _)| {
            config
                .plugins()
                .get(*name)
                .is_some_and(config::Plugin::enable)
        })
        .collect();
    let mut used = Vec::new();
    let mut skips = BTreeMap::new();

    for (name, resource) in config.resources() {
        let name = name.as_str();
        if !resource.enable() {
            skips.insert(name, SkipReason::Disabled);
            continue;
        }

        if let Some(plugin) = find_plugin(name, resource, config, &plugins)? {
            used.push((name, resource, plugin));
        } else {
            skips.insert(name, SkipReason::PluginDisabled(resource.ty().0));
        }
    }

    let providers = collect_providers(config, &plugins);
    debug!(?providers, "collected capability providers");

    let mut runtimes = BTreeMap::new();
    let mut enabled = Vec::new();
    for (name, resource, plugin) in used {
        let plugin_runtimes = match runtimes.entry(plugin.name()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(resolve_runtimes(
                plugin, config, &plugins, &providers, &var,
            )?),
        };
        enabled.push(Enabled {
            config: resource,
            dependencies: dependencies(resource, plugin_runtimes).collect(),
            name,
            plugin,
        });
    }
    debug!(?runtimes, "resolved runtimes");

    propagate_skips(&enabled, &mut skips);

    let mut resources = BTreeMap::new();
    for resource in enabled {
        if skips.contains_key(resource.name) {
            continue;
        }
        let params = resource
            .config
            .expand_params(&var)
            .map_err(|reason| Error::Params {
                resource: resource.name.to_owned(),
                reason,
            })?;
        let runnable = Runnable {
            config: resource.config,
            dependencies: resource.dependencies.iter().map(|(d, _)| *d).collect(),
            params,
            plugin: resource.plugin,
            provides: provided_capabilities(resource.config, Some(resource.plugin)),
        };
        resources.insert(resource.name, Resource::Runnable(runnable));
    }

    for (name, reason) in &skips {
        info!(resource = name, %reason, "skipping resource");
    }
    debug!(
        runnable = resources.len(),
        skipped = skips.len(),
        "resolved resources"
    );
    resources.extend(
        skips
            .into_iter()
            .map(|(name, reason)| (name, Resource::Skipped(reason))),
    );

    Ok(Resolution {
        resources,
        runtimes,
    })
}

/// Finds the plugin that handles `resource` and checks that it has the
/// resource's type. Returns `None` if the plugin is disabled.
fn find_plugin<'a>(
    name: &str,
    resource: &config::Resource,
    config: &Config,
    plugins: &BTreeMap<&str, &'a Plugin>,
) -> Result<Option<&'a Plugin>> {
    let (plugin_name, ty) = resource.ty();
    let Some(plugin_config) = config.plugins().get(plugin_name) else {
        if config.is_plugin_excluded(plugin_name) {
            return Err(Error::ExcludedPlugin {
                resource: name.to_owned(),
                plugin: plugin_name.to_owned(),
                host: config.host(),
            });
        }
        return Err(Error::UnknownPlugin {
            resource: name.to_owned(),
            plugin: plugin_name.to_owned(),
        });
    };

    if !plugin_config.enable() {
        return Ok(None);
    }

    let Some(&plugin) = plugins.get(plugin_name) else {
        return Err(Error::MissingPlugin {
            resource: name.to_owned(),
            plugin: plugin_name.to_owned(),
        });
    };

    if !plugin.has_resource_type(ty) {
        return Err(Error::UnknownType {
            resource: name.to_owned(),
            plugin: plugin_name.to_owned(),
            ty: ty.to_owned(),
            supported: plugin.resource_types().map(str::to_owned).collect(),
        });
    }

    // Manifest validation covers type-level capabilities. Check the ones
    // added in the config before a binding can select a different provider.
    for capability in resource.provides() {
        if plugin.requires().contains(capability) {
            return Err(Error::SelfProvided {
                plugin: plugin_name.to_owned(),
                capability: capability.clone(),
                resource: name.to_owned(),
            });
        }
    }

    Ok(Some(plugin))
}

/// Maps each capability to the names of the enabled resources that provide it,
/// in alphabetical order.
///
/// More than one provider is not an error here because it only matters if a
/// plugin requires the capability and does not bind it. Resources that are
/// skipped for another reason than being disabled are included so that a
/// missing provider can be told apart from a skipped one.
fn collect_providers<'a>(
    config: &'a Config,
    plugins: &BTreeMap<&str, &'a Plugin>,
) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut providers: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (name, resource) in config.resources() {
        if !resource.enable() {
            continue;
        }
        let plugin = plugins.get(resource.ty().0).copied();
        for capability in provided_capabilities(resource, plugin) {
            providers.entry(capability).or_default().push(name.as_str());
        }
    }
    providers
}

/// Returns the capabilities from the manifest type of `resource` and from the
/// config. If the plugin is disabled, `plugin` is `None` and only the ones in
/// the config are known.
fn provided_capabilities<'a>(
    resource: &'a config::Resource,
    plugin: Option<&'a Plugin>,
) -> BTreeSet<&'a str> {
    plugin
        .map(|p| p.provides(resource.ty().1))
        .unwrap_or_default()
        .iter()
        .chain(resource.provides())
        .map(String::as_str)
        .collect()
}

/// Resolves the capabilities that `plugin` requires, either from the bindings in
/// the config or from the only enabled resource that provides the capability.
///
/// `plugins` must not have disabled plugins.
fn resolve_runtimes<'a>(
    plugin: &'a Plugin,
    config: &'a Config,
    plugins: &BTreeMap<&str, &'a Plugin>,
    providers: &BTreeMap<&'a str, Vec<&'a str>>,
    var: &impl Fn(&str) -> Option<OsString>,
) -> Result<BTreeMap<&'a str, Runtime<'a>>> {
    let name = plugin.name();
    let bindings = config.plugins().get(name).map(config::Plugin::runtimes);
    for capability in bindings.into_iter().flat_map(BTreeMap::keys) {
        if !plugin.requires().contains(capability) {
            warn!(
                plugin = name,
                capability, "ignoring binding for a runtime that the plugin does not require"
            );
        }
    }

    let mut runtimes = BTreeMap::new();
    for capability in plugin.requires() {
        let capability = capability.as_str();
        let provided_by = providers.get(capability).map_or(&[][..], Vec::as_slice);

        let resource = match bindings.and_then(|b| b.get(capability)) {
            Some(Binding::Path(path)) => {
                let path = config
                    .resolve_runtime_path(name, capability, path, var)
                    .map_err(|e| Error::RuntimePath(Box::new(e)))?;
                runtimes.insert(capability, Runtime::Path(path));
                continue;
            }
            Some(Binding::Resource(resource)) => {
                let resource = resource.as_str();
                let reason = match config.resources().get(resource) {
                    None if config.is_resource_excluded(resource) => {
                        Some(format!("is excluded by `when` on {}", config.host()))
                    }
                    None => Some("is not defined".to_owned()),
                    Some(r) if !r.enable() => Some("is disabled".to_owned()),
                    // A disabled plugin's manifest is unavailable. Its resources
                    // will propagate a skip to their dependents.
                    Some(r)
                        if plugins.contains_key(r.ty().0) && !provided_by.contains(&resource) =>
                    {
                        Some("does not provide it".to_owned())
                    }
                    Some(_) => None,
                };
                if let Some(reason) = reason {
                    return Err(Error::InvalidBinding {
                        plugin: name.to_owned(),
                        capability: capability.to_owned(),
                        resource: resource.to_owned(),
                        reason,
                    });
                }
                resource
            }
            None => match provided_by {
                [resource] => resource,
                [] => {
                    return Err(Error::NoProvider {
                        plugin: name.to_owned(),
                        capability: capability.to_owned(),
                        unchecked: config
                            .resources()
                            .keys()
                            .filter(|r| is_unchecked(r, config, plugins))
                            .cloned()
                            .collect(),
                    });
                }
                _ => {
                    return Err(Error::AmbiguousProvider {
                        plugin: name.to_owned(),
                        capability: capability.to_owned(),
                        providers: provided_by.iter().map(|&r| r.to_owned()).collect(),
                    });
                }
            },
        };

        runtimes.insert(capability, Runtime::Resource(resource));
    }

    Ok(runtimes)
}

/// Whether `resource` is enabled but its type is not known because its plugin is
/// disabled.
fn is_unchecked(resource: &str, config: &Config, plugins: &BTreeMap<&str, &Plugin>) -> bool {
    config
        .resources()
        .get(resource)
        .is_some_and(|r| r.enable() && !plugins.contains_key(r.ty().0))
}

/// Returns the resources that `resource` depends on, each with the reason to
/// skip `resource` if that dependency is skipped. The explicit dependencies come
/// first, followed by the ones that provide a runtime for its plugin.
fn dependencies<'a>(
    resource: &'a config::Resource,
    runtimes: &BTreeMap<&'a str, Runtime<'a>>,
) -> impl Iterator<Item = (&'a str, SkipReason<'a>)> {
    let explicit = resource
        .depends_on()
        .iter()
        .map(|name| (name.as_str(), SkipReason::Dependency(name)));
    let implicit = runtimes
        .iter()
        .filter_map(|(&capability, runtime)| match *runtime {
            Runtime::Path(_) => None,
            Runtime::Resource(provider) => Some((
                provider,
                SkipReason::Runtime {
                    capability,
                    resource: provider,
                },
            )),
        });
    explicit.chain(implicit)
}

/// Adds every resource in `enabled` that directly or transitively depends on one
/// in `skips`.
///
/// The search is breadth-first, so each added reason points one step closer to
/// the nearest resource that was in `skips` to begin with. Dependency cycles do
/// not affect it.
fn propagate_skips<'a>(enabled: &[Enabled<'a>], skips: &mut BTreeMap<&'a str, SkipReason<'a>>) {
    let mut dependents: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for resource in enabled {
        for (dependency, reason) in &resource.dependencies {
            dependents
                .entry(dependency)
                .or_default()
                .push((resource.name, *reason));
        }
    }

    let mut queue: VecDeque<&str> = skips.keys().copied().collect();
    while let Some(name) = queue.pop_front() {
        for &(dependent, reason) in dependents.get(name).into_iter().flatten() {
            if let Entry::Vacant(entry) = skips.entry(dependent) {
                entry.insert(reason);
                queue.push_back(dependent);
            }
        }
    }
}
