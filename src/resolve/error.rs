use std::result;

use thiserror::Error;

use crate::host::Host;

pub(super) type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    /// Error for a resource whose plugin is excluded by `when` on this host.
    #[error("resource {resource:?} uses plugin {plugin:?}, which is excluded by `when` on {host}")]
    ExcludedPlugin {
        resource: String,
        plugin: String,
        host: Host,
    },
    /// Error for an enabled plugin in `config` that was not passed in `plugins`.
    #[error("enabled plugin {plugin:?} for resource {resource:?} was not loaded")]
    MissingPlugin { resource: String, plugin: String },
    /// Error for parameters that cannot be expanded or sent to a plugin.
    /// `reason` starts with the path to the invalid value.
    #[error("resource {resource:?} params{reason}")]
    Params { resource: String, reason: String },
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
}

fn type_list(types: &[String]) -> String {
    if types.is_empty() {
        "no types".to_owned()
    } else {
        types.join(", ")
    }
}
