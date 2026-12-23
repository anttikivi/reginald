use std::{fmt::Write, result};

use thiserror::Error;

use crate::host::Host;

pub(super) type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    /// Error for a required capability that has more than one provider and no
    /// binding that selects one of them.
    #[error(
        "plugin {plugin:?} requires capability {capability:?}, which more than one resource provides: {}; bind one of them in `plugins.{plugin}.runtimes`",
        name_list(.providers)
    )]
    AmbiguousProvider {
        plugin: String,
        capability: String,
        providers: Vec<String>,
    },
    /// Error for resources that depend on each other in a cycle. `steps` has a
    /// description of each dependency in the cycle, in order.
    #[error("dependency cycle:{}", step_list(.steps))]
    Cycle { steps: Vec<String> },
    /// Error for a resource whose plugin is excluded by `when` on this host.
    #[error("resource {resource:?} uses plugin {plugin:?}, which is excluded by `when` on {host}")]
    ExcludedPlugin {
        resource: String,
        plugin: String,
        host: Host,
    },
    /// Error for a runtime bound to an invalid resource.
    #[error(
        "plugin {plugin:?} binds runtime {capability:?} to resource {resource:?}, which {reason}"
    )]
    InvalidBinding {
        plugin: String,
        capability: String,
        resource: String,
        reason: String,
    },
    /// Error for an enabled plugin in `config` that was not passed in
    /// `plugins`.
    #[error("enabled plugin {plugin:?} for resource {resource:?} was not loaded")]
    MissingPlugin { resource: String, plugin: String },
    /// Error for a required capability that no enabled resource provides.
    /// `unchecked` has the enabled resources whose types are not known because
    /// their plugins are disabled.
    #[error(
        "plugin {plugin:?} requires capability {capability:?}, but no enabled resource provides it{}",
        unchecked_hint(.unchecked)
    )]
    NoProvider {
        plugin: String,
        capability: String,
        unchecked: Vec<String>,
    },
    /// Error for parameters that cannot be expanded or sent to a plugin.
    /// `reason` starts with the path to the invalid value.
    #[error("resource {resource:?} params{reason}")]
    Params { resource: String, reason: String },
    /// Error expanding a runtime path from the configuration.
    #[error(transparent)]
    RuntimePath(Box<crate::config::Error>),
    /// Error for a required capability whose provider needs the plugin itself.
    #[error(
        "resource {resource:?} provides capability {capability:?}, which its own plugin {plugin:?} requires"
    )]
    SelfProvided {
        plugin: String,
        capability: String,
        resource: String,
    },
    /// Error for a resource whose plugin is not declared in `plugins`.
    #[error("resource {resource:?} uses undeclared plugin {plugin:?}")]
    UnknownPlugin { resource: String, plugin: String },
    /// Error for a resource type that is not in the plugin's manifest.
    #[error(
        "resource {resource:?} has unknown type \"{plugin}.{ty}\", plugin {plugin:?} supports: {}",
        type_list(.supported)
    )]
    UnknownType {
        resource: String,
        plugin: String,
        ty: String,
        supported: Vec<String>,
    },
    /// Error for a runtime binding that the plugin does not require, which is
    /// most likely a typo.
    #[error(
        "plugin {plugin:?} binds runtime {capability:?}, which it does not require; it requires {}",
        required_list(.required)
    )]
    UnusedBinding {
        plugin: String,
        capability: String,
        required: Vec<String>,
    },
}

fn name_list(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|n| format!("{n:?}")).collect();
    names.join(", ")
}

fn unchecked_hint(unchecked: &[String]) -> String {
    if unchecked.is_empty() {
        String::new()
    } else {
        format!(
            " (types not checked because their plugins are disabled: {})",
            name_list(unchecked)
        )
    }
}

fn type_list(types: &[String]) -> String {
    if types.is_empty() {
        "no types".to_owned()
    } else {
        types.join(", ")
    }
}

fn step_list(steps: &[String]) -> String {
    steps.iter().fold(String::new(), |mut out, step| {
        let _ = write!(out, "\n  {step}");
        out
    })
}

fn required_list(required: &[String]) -> String {
    if required.is_empty() {
        "no runtimes".to_owned()
    } else {
        name_list(required)
    }
}
