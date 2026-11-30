use std::{io, path::PathBuf, result};

use thiserror::Error;

use crate::error;

pub(super) type Result<T> = result::Result<T, Error>;

#[derive(Error, Debug)]
pub enum Error {
    #[error("failed to parse {name}: {reason}")]
    EnvironmentVariableValue { name: &'static str, reason: String },
    #[error("failed to open config file at \"{}\"", .path.display())]
    FileNotFound {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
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
    #[error("failed to expand \"{value}\": {reason}")]
    VariableExpansion { value: String, reason: String },
}
