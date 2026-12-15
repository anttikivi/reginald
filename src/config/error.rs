use std::{io, path::PathBuf, result};

use thiserror::Error;

use crate::error;

pub(super) type Result<T> = result::Result<T, Error>;

#[derive(Error, Debug)]
pub enum Error {
    /// Error when the user-specified config file cannot be found.
    #[error("failed to open config file at \"{}\"", .path.display())]
    FileNotFound {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Error for running on an unsupported host.
    #[error("unsupported {ty}: {value}")]
    Host { ty: String, value: String },
    /// General error with reason if manual config validation fails.
    #[error("invalid config data: {0}")]
    Invalid(String),
    /// Error for when no config file cannot be found.
    #[error("no config file found, searched:{}", error::path_list(.searched))]
    NoFile { searched: Vec<PathBuf> },
    /// Error when parsing the config file.
    #[error("failed to parse config file {}", .path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    /// Other errors when reading the config file.
    #[error("failed to read config file {}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Error for when an override cannot be mapped.
    #[error("override for unknown {ty} \"{key}\"")]
    UnknownOverride { ty: String, key: String },
    /// Error in expanding environment variables.
    #[error("failed to expand \"{value}\": {reason}")]
    VariableExpansion { value: String, reason: String },
}
