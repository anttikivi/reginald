use std::{fmt::Write, path::Path};

use thiserror::Error;

use crate::{config, plugin, resolve};

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Config(#[from] config::Error),
    #[error(transparent)]
    Plugin(#[from] plugin::Error),
    #[error(transparent)]
    Resolve(#[from] resolve::Error),
}

pub(crate) fn path_list<P>(paths: impl IntoIterator<Item = P>) -> String
where
    P: AsRef<Path>,
{
    paths.into_iter().fold(String::new(), |mut out, p| {
        let _ = write!(out, "\n  {}", p.as_ref().display());
        out
    })
}
