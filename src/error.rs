use std::{
    fmt::Write as _,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process::ExitCode,
};

use thiserror::Error;

use crate::{config, plugin};

#[derive(Debug, Error)]
pub enum Error {
    #[error("failed to change current directory to \"{path}\"")]
    Chdir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Config(#[from] config::Error),
    #[error(transparent)]
    Plugin(#[from] plugin::Error),
    #[error("failed to write")]
    Write(#[source] io::Error),
}

impl Error {
    #[expect(
        clippy::match_same_arms,
        reason = "exit codes are assigned per error kind and only happen to match"
    )]
    pub fn exit_code(&self) -> ExitCode {
        match self {
            Self::Chdir { path: _, source: _ } => ExitCode::from(2),
            Self::Config(config::Error::Read { path: _, source: _ }) => ExitCode::FAILURE,
            Self::Config(_) => ExitCode::from(2),
            Self::Plugin(_) => ExitCode::FAILURE,
            Self::Write(e) if e.kind() == ErrorKind::BrokenPipe => ExitCode::SUCCESS,
            Self::Write(_) => ExitCode::FAILURE,
        }
    }
}

pub fn path_list<P>(paths: impl IntoIterator<Item = P>) -> String
where
    P: AsRef<Path>,
{
    paths.into_iter().fold(String::new(), |mut out, p| {
        let _ = write!(out, "\n  {}", p.as_ref().display());
        out
    })
}
