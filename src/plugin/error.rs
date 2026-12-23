use std::{io, path::PathBuf, result};

use thiserror::Error;

use crate::{error, host::Os};

pub(super) type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid plugin name: {0}")]
    Name(String),
    #[error("invalid manifest at {}: {reason}", .path.display())]
    Manifest { path: PathBuf, reason: String },
    #[error("plugin \"{name}\" not found, searched:{}", error::path_list(.searched))]
    PluginNotFound {
        name: String,
        searched: Vec<PathBuf>,
    },
    #[error("failed to read manifest at {}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("plugin \"{name}\" does not support {os}")]
    UnsupportedOs { name: String, os: Os },
}
