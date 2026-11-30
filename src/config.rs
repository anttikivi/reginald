mod error;
mod expand;
mod paths;
#[cfg(test)]
mod tests;

pub use error::Error;

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

use log::LevelFilter;
use serde::Deserialize;

#[cfg(windows)]
use crate::known_folder;
use crate::{cli::Cli, logger};
use error::Result;

pub type PluginMap = BTreeMap<String, Plugin>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    #[serde(
        default = "default_log_level",
        deserialize_with = "logger::deserialize_level_filter"
    )]
    pub log_level: LevelFilter,
    #[serde(default)]
    pub plugins: PluginMap,
    plugin_path: Option<Vec<PathBuf>>,
}

impl Config {
    fn new(
        data: &str,
        path: &Path,
        cli: &Cli,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self> {
        let mut config: Self = toml::from_str(data).map_err(|e| Error::Parse {
            path: path.to_path_buf(),
            source: e,
        })?;

        let home = env::home_dir();
        for plugin in config.plugins.values_mut() {
            if let Some(p) = &mut plugin.path {
                *p = expand::expand_path(p, &var, home.as_deref())?;
            }
        }
        if let Some(paths) = &mut config.plugin_path {
            for p in paths {
                *p = expand::expand_path(p, &var, home.as_deref())?;
            }
        }

        if let Some(l) = log_level_override(cli, &var)? {
            config.log_level = l;
        }

        let var = |name: &str| var(name).filter(|v| !v.is_empty());

        if let Some(d) = &cli.plugin_path {
            config.plugin_path = Some(d.to_owned());
        } else if let Some(d) = var("REGINALD_PLUGIN_PATH") {
            config.plugin_path = Some(env::split_paths(&d).collect());
        } else if config.plugin_path.is_none() {
            #[cfg(windows)]
            let paths = paths::default_plugin_path(known_folder::path);
            #[cfg(not(windows))]
            let paths = paths::default_plugin_path(var, env::home_dir());
            config.plugin_path = Some(paths);
        }

        Ok(config)
    }

    /// The directories searched for plugins, in order of precedence.
    pub fn plugin_path(&self) -> &[PathBuf] {
        #[expect(clippy::expect_used, reason = "always set by Config::new")]
        self.plugin_path
            .as_deref()
            .expect("plugin path is resolved by Config::new")
    }
}

/// Configuration for a plugin in the config file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Plugin {
    pub path: Option<PathBuf>,
}

pub fn read(cli: &Cli) -> Result<Config> {
    let (config_data, config_path) = paths::read_file(config_file(cli, |s| env::var_os(s)))?;
    Config::new(&config_data, &config_path, cli, |name| env::var_os(name))
}

/// Returns the directories to change into, in order: the `-C` flags, or
/// `REGINALD_CHDIR` if none were given.
pub fn working_directories(cli: &Cli, var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    if !cli.working_directories.is_empty() {
        return cli.working_directories.clone();
    }
    var("REGINALD_CHDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .collect()
}

/// Returns the config file given with `-c` or `REGINALD_CONFIG_FILE`, or `None`
/// to search the default locations.
fn config_file(cli: &Cli, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    cli.config_file.clone().or_else(|| {
        var("REGINALD_CONFIG_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

/// Resolves the log level set by the command-line flags or the environment.
/// Returns `None` if neither sets it, in which case the level from the config
/// file or the default level should be used.
///
/// The flags take precedence over the environment, and the environment
/// variable is not read at all if a flag sets the level.
pub fn log_level_override(
    cli: &Cli,
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<LevelFilter>> {
    if cli.quiet {
        return Ok(Some(LevelFilter::Error));
    }

    let flag = match cli.verbose {
        0 => cli.log_level,
        1 => Some(LevelFilter::Info),
        2 => Some(LevelFilter::Debug),
        _ => Some(LevelFilter::Trace),
    };
    if flag.is_some() {
        return Ok(flag);
    }

    let name = "REGINALD_LOG_LEVEL";
    let Some(s) = var(name).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };

    #[expect(
        clippy::unnecessary_debug_formatting,
        reason = "`Debug` escapes the invalid bytes, `display` would hide them"
    )]
    let s = s.to_str().ok_or_else(|| Error::EnvironmentVariableValue {
        name,
        reason: format!("value {s:?} is not valid Unicode"),
    })?;

    logger::parse_level_filter(s)
        .map(Some)
        .map_err(|reason| Error::EnvironmentVariableValue { name, reason })
}

const fn default_log_level() -> LevelFilter {
    LevelFilter::Warn
}
