//! Resolves the resources in the config against the collected plugins.

mod error;
#[cfg(test)]
mod tests;

pub use error::Error;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry},
    ffi::OsString,
    fmt::{self, Display, Formatter},
};

use serde_json::{Map, Value};
use tracing::{debug, info};

use crate::{
    config::{self, Config},
    plugin::Plugin,
};
use error::Result;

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
    params: Map<String, Value>,
    plugin: &'a Plugin,
    provides: BTreeSet<&'a str>,
}

impl<'a> Runnable<'a> {
    #[must_use]
    pub fn config(&self) -> &'a config::Resource {
        self.config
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
}

impl Display for SkipReason<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dependency(name) => write!(f, "dependency {name:?} is skipped"),
            Self::Disabled => f.write_str("resource is disabled"),
            Self::PluginDisabled(name) => write!(f, "plugin {name:?} is disabled"),
        }
    }
}

/// Resolves the type of every enabled resource, finds the resources that are
/// known to be skipped, and expands the parameters of the rest. The result has
/// every resource in `config`.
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
/// or does not have the resource's type, or if the parameters of a resource
/// that is not skipped cannot be expanded. The type cannot be checked if the
/// plugin is disabled.
pub fn resolve<'a>(
    config: &'a Config,
    plugins: &'a [Plugin],
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<BTreeMap<&'a str, Resource<'a>>> {
    let plugins: BTreeMap<&str, &Plugin> = plugins.iter().map(|p| (p.name(), p)).collect();
    let mut resolved = Vec::new();
    let mut skips = BTreeMap::new();

    for (name, resource) in config.resources() {
        let name = name.as_str();
        if !resource.enable() {
            skips.insert(name, SkipReason::Disabled);
            continue;
        }

        if let Some(plugin) = find_plugin(name, resource, config, &plugins)? {
            resolved.push((name, resource, plugin));
        } else {
            skips.insert(name, SkipReason::PluginDisabled(resource.ty().0));
        }
    }

    let providers = collect_providers(config, &plugins);
    debug!(?providers, "collected capability providers");

    propagate_skips(config.resources(), &mut skips);

    let mut resources = BTreeMap::new();
    for (name, resource, plugin) in resolved {
        if !skips.contains_key(name) {
            let params = resource
                .expand_params(&var)
                .map_err(|reason| Error::Params {
                    resource: name.to_owned(),
                    reason,
                })?;
            let runnable = Runnable {
                config: resource,
                params,
                plugin,
                provides: provided_capabilities(resource, Some(plugin)),
            };
            resources.insert(name, Resource::Runnable(runnable));
        }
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

    Ok(resources)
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

/// Adds every resource that directly or transitively depends on one in `skips`.
///
/// The search is breadth-first, so each added reason points one step closer to
/// the nearest resource that was in `skips` to begin with. Dependency cycles do
/// not affect it.
fn propagate_skips<'a>(
    resources: &'a BTreeMap<String, config::Resource>,
    skips: &mut BTreeMap<&'a str, SkipReason<'a>>,
) {
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, resource) in resources {
        if skips.contains_key(name.as_str()) {
            continue;
        }
        for dependency in resource.depends_on() {
            dependents.entry(dependency).or_default().push(name);
        }
    }

    let mut queue: VecDeque<&str> = skips.keys().copied().collect();
    while let Some(name) = queue.pop_front() {
        for &dependent in dependents.get(name).into_iter().flatten() {
            if let Entry::Vacant(entry) = skips.entry(dependent) {
                entry.insert(SkipReason::Dependency(name));
                queue.push_back(dependent);
            }
        }
    }
}
