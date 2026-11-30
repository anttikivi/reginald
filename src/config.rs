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
use crate::log_level;
use error::Result;

pub type PluginMap = BTreeMap<String, Plugin>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    #[serde(
        default = "log_level::default",
        deserialize_with = "log_level::deserialize"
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
        opts: &LoadOptions,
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

        if let Some(l) = opts.log_level {
            config.log_level = l;
        }

        if let Some(paths) = &opts.plugin_path {
            config.plugin_path = Some(paths.clone());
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
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "plugin_path is always set by Config::new"
    )]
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

#[derive(Debug, Default)]
pub struct LoadOptions {
    pub config_file: Option<PathBuf>,
    pub log_level: Option<LevelFilter>,
    pub plugin_path: Option<Vec<PathBuf>>,
}

/// Loads the configuration file and resolves path expansion, overrides from
/// `opts`, and default plugin paths.
///
/// # Errors
///
/// Returns an error if the config file cannot be found, read, or parsed, or if
/// environment variable or tilde expansion fails.
pub fn load(opts: &LoadOptions, var: impl Fn(&str) -> Option<OsString>) -> Result<Config> {
    let (config_data, config_path) = paths::read_file(opts.config_file.clone())?;
    Config::new(&config_data, &config_path, opts, var)
}
