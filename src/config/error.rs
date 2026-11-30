use std::{io, path::PathBuf, result};

use thiserror::Error;

use crate::error;

pub(super) type Result<T> = result::Result<T, Error>;

#[derive(Error, Debug)]
pub enum Error {
    #[error("failed to open config file at \"{}\"", .path.display())]
    FileNotFound {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("unsupported {ty}: {value}")]
    Host { ty: String, value: String },
    /// General error with reason if manual config validation fails.
    #[error("invalid config data: {0}")]
    Invalid(String),
    #[error("no config file found, searched:{}", error::path_list(.searched))]
    NoFile { searched: Vec<PathBuf> },
    #[error("failed to parse config file {}", .path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to read config file {}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("override for unknown {ty} \"{key}\"")]
    UnknownOverride { ty: String, key: String },
    #[error("failed to expand \"{value}\": {reason}")]
    VariableExpansion { value: String, reason: String },
}
