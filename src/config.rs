use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::{self, ErrorKind},
    iter,
    path::{self, Path, PathBuf},
    result,
};

use log::{LevelFilter, info, trace, warn};
use serde::Deserialize;
use thiserror::Error;

#[cfg(windows)]
use crate::known_folder::{self, Folder};
use crate::{cli::Cli, error, logger};

const DIRECTORY_NAME: &str = "reginald";
#[cfg(not(windows))]
const FILE_NAME: &str = "reginald.toml";
const IN_DIRECTORY_FILE_NAME: &str = "config.toml";
const PLUGINS_DIRECTORY_NAME: &str = "plugins";

#[cfg(not(windows))]
const XDG_CONFIG: Xdg = Xdg {
    home_var: "XDG_CONFIG_HOME",
    home_default: ".config",
    dirs_var: "XDG_CONFIG_DIRS",
    dirs_default: &["/etc/xdg"],
};

#[cfg(not(windows))]
const XDG_DATA: Xdg = Xdg {
    home_var: "XDG_DATA_HOME",
    home_default: ".local/share",
    dirs_var: "XDG_DATA_DIRS",
    dirs_default: &["/usr/local/share", "/usr/share"],
};

pub type PluginMap = BTreeMap<String, Plugin>;
type Result<T> = result::Result<T, Error>;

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
    pub fn new(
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
                *p = expand_path(p, &var, home.as_deref())?;
            }
        }
        if let Some(paths) = &mut config.plugin_path {
            for p in paths {
                *p = expand_path(p, &var, home.as_deref())?;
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
            let paths = default_plugin_path(known_folder::path);
            #[cfg(not(windows))]
            let paths = default_plugin_path(var, env::home_dir());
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
pub struct Plugin {
    pub path: Option<PathBuf>,
}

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

/// A kind of XDG base directory and its defaults as defined by the XDG Base
/// Directory Specification.
#[cfg(not(windows))]
struct Xdg {
    home_var: &'static str,
    home_default: &'static str,
    dirs_var: &'static str,
    dirs_default: &'static [&'static str],
}

#[cfg(not(windows))]
impl Xdg {
    /// Returns the user directory followed by the system directories, in order
    /// of precedence.
    ///
    /// The spec requires every path to be absolute. A relative `*_HOME` value
    /// is ignored like an unset one, so the default under `home` is used
    /// instead. The default can only be used if `home` is absolute, too.
    ///
    /// The `*_DIRS` defaults are only used if the variable is unset or empty.
    /// Relative entries in the list are skipped one by one, so a list without
    /// any valid entries means that there are no system directories.
    fn dirs(&self, var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Vec<PathBuf> {
        let mut dirs = Vec::new();

        let user = var(self.home_var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                home.filter(|h| h.is_absolute())
                    .map(|h| h.join(self.home_default))
            });
        match user {
            Some(d) => dirs.push(d),
            None => warn!(
                "cannot determine the user directory, set {} or HOME to an absolute path",
                self.home_var
            ),
        }

        match var(self.dirs_var).filter(|v| !v.is_empty()) {
            Some(s) => dirs.extend(env::split_paths(&s).filter(|p| p.is_absolute())),
            None => dirs.extend(self.dirs_default.iter().map(PathBuf::from)),
        }

        dirs
    }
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
pub fn file(cli: &Cli, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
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

/// Reads the configuration file data as a string from the first valid
/// configuration file path it finds. Checks the user-supplied (via command-line
/// option or environment variable) value `path` first. If `path` is `Some`,
/// fails if a configuration file cannot be opened at that path. Otherwise,
/// checks the default paths and returns the first one that was found. The order
/// is determined by [`search_paths`].
///
/// If finding, opening, and reading the file is successful, returns a tuple
/// containing the contents of the file as a [`String`] and the path that was
/// used as a [`PathBuf`].
pub fn read_file(path: Option<PathBuf>) -> Result<(String, PathBuf)> {
    if let Some(p) = path {
        trace!("trying user-supplied config file {}", p.display());
        return match fs::read_to_string(&p) {
            Ok(s) => {
                info!("read config file from {}", p.display());
                Ok((s, p))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                Err(Error::FileNotFound { path: p, source: e })
            }
            Err(e) => Err(Error::Read { path: p, source: e }),
        };
    }

    #[cfg(windows)]
    let paths = search_paths(known_folder::path);
    #[cfg(not(windows))]
    let paths = search_paths(|name| env::var_os(name), env::home_dir());

    read_first(paths)
}

/// Reads the first readable file in `paths`, warning about the other existing
/// files that it shadows.
fn read_first(paths: Vec<PathBuf>) -> Result<(String, PathBuf)> {
    let mut chosen = None;
    let mut others = Vec::new();
    for path in &paths {
        trace!("trying config file {}", path.display());
        if chosen.is_none() {
            // let s = fs::read_to_string(path);
            match fs::read_to_string(path) {
                Ok(s) => {
                    info!("read config file from {}", path.display());
                    chosen = Some((s, path));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    warn!("failed to open config file at {}: {e}", path.display());
                }
                Err(e) => {
                    return Err(Error::Read {
                        path: path.clone(),
                        source: e,
                    });
                }
            }
        } else {
            match fs::exists(path) {
                Ok(true) => {
                    info!("found config file at {}", path.display());
                    others.push(path);
                }
                Ok(false) => {}
                Err(e) => {
                    warn!("failed to open config file at {}: {e}", path.display());
                }
            }
        }
    }

    let Some((s, path)) = chosen else {
        return Err(Error::NoFile { searched: paths });
    };

    if !others.is_empty() {
        warn!(
            "multiple config files found:{}",
            error::path_list(iter::once(path).chain(others))
        );
        warn!(
            "using config file with the highest precedence: {}",
            path.display()
        );
    }

    Ok((s, path.clone()))
}

/// Returns the default config file candidates, in order of precedence.
///
/// The machine-local folder comes first so that it overrides the roaming one,
/// and the folder shared by all users comes last.
#[cfg(windows)]
fn search_paths(folder: impl Fn(Folder) -> Option<PathBuf>) -> Vec<PathBuf> {
    unique(
        [
            Folder::LocalAppData,
            Folder::RoamingAppData,
            Folder::ProgramData,
        ]
        .into_iter()
        .filter_map(folder)
        .map(|p| p.join(DIRECTORY_NAME).join(IN_DIRECTORY_FILE_NAME)),
    )
}

/// Returns the default config file candidates, in order of precedence.
///
/// Follows the XDG Base Directory Specification: the user config directory
/// comes first, then the system config directories.
#[cfg(not(windows))]
fn search_paths(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Vec<PathBuf> {
    unique(XDG_CONFIG.dirs(var, home).into_iter().flat_map(|p| {
        [
            p.join(DIRECTORY_NAME).join(IN_DIRECTORY_FILE_NAME),
            p.join(FILE_NAME),
        ]
    }))
}

const fn default_log_level() -> LevelFilter {
    LevelFilter::Warn
}

/// Returns the default plugin directories, in order of precedence.
///
/// Plugins are installed software, so they are not looked up from the roaming
/// folder.
#[cfg(windows)]
fn default_plugin_path(folder: impl Fn(Folder) -> Option<PathBuf>) -> Vec<PathBuf> {
    unique(
        [Folder::LocalAppData, Folder::ProgramData]
            .into_iter()
            .filter_map(folder)
            .map(|p| p.join(DIRECTORY_NAME).join(PLUGINS_DIRECTORY_NAME)),
    )
}

/// Returns the default plugin directories, in order of precedence.
///
/// Follows the XDG Base Directory Specification: the user data directory comes
/// first, then the system data directories.
#[cfg(not(windows))]
fn default_plugin_path(
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<PathBuf>,
) -> Vec<PathBuf> {
    unique(
        XDG_DATA
            .dirs(var, home)
            .into_iter()
            .map(|p| p.join(DIRECTORY_NAME).join(PLUGINS_DIRECTORY_NAME)),
    )
}

/// Removes the duplicates from `paths`, keeping the first occurrences.
fn unique(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut unique = Vec::new();
    for p in paths {
        if !unique.contains(&p) {
            unique.push(p);
        }
    }

    unique
}

/// Expands a leading `~` and environment variables in a path from the config
/// file.
///
/// Supported forms are `$NAME`, `${NAME}`, and on Windows also `%NAME%`. `$$`
/// and (on Windows) `%%` produce a literal `$` or `%`. Referencing an unset
/// variable is an error rather than an empty string.
fn expand_path(
    raw: &Path,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    let Some(s) = raw.to_str() else {
        return Err(Error::VariableExpansion {
            value: raw.to_string_lossy().into_owned(),
            reason: "not valid Unicode".into(),
        });
    };
    expand(s, var, home, cfg!(windows), true).map(PathBuf::from)
}

/// Expands environment variables in a string from the config file.
///
/// Supported forms are `$NAME`, `${NAME}`, and on Windows also `%NAME%`. `$$`
/// and (on Windows) `%%` produce a literal `$` or `%`. Referencing an unset
/// variable is an error rather than an empty string. Unlike [`expand_path`],
/// this does not expand `~`.
#[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
fn expand_env(raw: &str, var: impl Fn(&str) -> Option<OsString>) -> Result<String> {
    expand(raw, var, None, cfg!(windows), false)?
        .into_string()
        .map_err(|s| Error::VariableExpansion {
            value: raw.to_owned(),
            reason: format!("result \"{}\" is not valid Unicode", s.to_string_lossy()),
        })
}

/// Expands environment variables in `raw`, shared by [`expand_path`] and
/// [`expand_env`].
///
/// `$NAME`, `${NAME}`, and the `$$` escape are always supported. If `percent`
/// is true, `%NAME%` and the `%%` escape are supported too; otherwise `%` is a
/// literal character. If `tilde` is true, a `~` that is the whole string or is
/// followed by a path separator at the start is replaced with `home`, and
/// `home` being `None` is then an error.
fn expand(
    raw: &str,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
    percent: bool,
    tilde: bool,
) -> Result<OsString> {
    let fail = |reason| Error::VariableExpansion {
        value: raw.to_owned(),
        reason,
    };
    let lookup = |name: &str| {
        if name.is_empty() {
            return Err(fail("missing variable name".into()));
        }
        var(name).ok_or_else(|| fail(format!("environment variable \"{name}\" is not set")))
    };

    let mut out = OsString::with_capacity(raw.len());
    let mut rest = raw;

    // Only `~` and `~/...`.
    if tilde
        && let Some(after) = raw.strip_prefix('~')
        && after.chars().next().is_none_or(path::is_separator)
    {
        out.push(home.ok_or_else(|| fail("home directory is not known".to_owned()))?);
        rest = after;
    }

    let mut chars = rest.chars().peekable();
    let mut buf = [0; 4];
    while let Some(c) = chars.next() {
        match c {
            '$' if chars.next_if_eq(&'$').is_some() => out.push("$"),
            '$' if chars.next_if_eq(&'{').is_some() => {
                let name = read_until(&mut chars, '}')
                    .ok_or_else(|| fail("unterminated \"${\"".to_owned()))?;
                out.push(lookup(&name)?);
            }
            '$' => {
                let mut name = String::new();
                while let Some(n) = chars.next_if(|&n| n == '_' || n.is_ascii_alphanumeric()) {
                    name.push(n);
                }
                out.push(lookup(&name)?);
            }
            '%' if percent && chars.next_if_eq(&'%').is_some() => out.push("%"),
            '%' if percent => {
                let name = read_until(&mut chars, '%')
                    .ok_or_else(|| fail("unterminated \"%\"".to_owned()))?;
                out.push(lookup(&name)?);
            }
            _ => out.push(c.encode_utf8(&mut buf)),
        }
    }

    Ok(out)
}

fn read_until(chars: &mut impl Iterator<Item = char>, end: char) -> Option<String> {
    let mut result = String::new();
    for c in chars {
        if c == end {
            return Some(result);
        }
        result.push(c);
    }

    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser;
    use tempfile::TempDir;

    use super::*;

    fn cli(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("reginald").chain(args.iter().copied())).unwrap()
    }

    fn fake_env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    fn working_dirs(args: &[&str], vars: &[(&str, &str)]) -> Vec<PathBuf> {
        working_directories(&cli(args), fake_env(vars))
    }

    fn config_file(args: &[&str], vars: &[(&str, &str)]) -> Option<PathBuf> {
        file(&cli(args), fake_env(vars))
    }

    fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn defaults_without_flags_or_env() {
        assert_eq!(working_dirs(&[], &[]), Vec::<PathBuf>::new());
        assert_eq!(config_file(&[], &[]), None);
    }

    #[test]
    fn chdir_flag_overrides_env() {
        let wd = working_dirs(&["-C", "flag"], &[("REGINALD_CHDIR", "env")]);
        assert_eq!(wd, [PathBuf::from("flag")]);
    }

    #[test]
    fn chdir_env_is_used_without_flag() {
        let wd = working_dirs(&[], &[("REGINALD_CHDIR", "env")]);
        assert_eq!(wd, [PathBuf::from("env")]);
    }

    #[test]
    fn config_file_flag_overrides_env() {
        let vars = [("REGINALD_CONFIG_FILE", "env.toml")];
        assert_eq!(
            config_file(&["-c", "flag.toml"], &vars),
            Some("flag.toml".into())
        );
    }

    #[test]
    fn config_file_env_is_used_without_flag() {
        let vars = [("REGINALD_CONFIG_FILE", "env.toml")];
        assert_eq!(config_file(&[], &vars), Some("env.toml".into()));
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let vars = [("REGINALD_CHDIR", ""), ("REGINALD_CONFIG_FILE", "")];
        assert_eq!(working_dirs(&[], &vars), Vec::<PathBuf>::new());
        assert_eq!(config_file(&[], &vars), None);
    }

    fn config(data: &str, args: &[&str], vars: &[(&str, &str)]) -> Result<Config> {
        Config::new(data, Path::new("reginald.toml"), &cli(args), fake_env(vars))
    }

    fn log_level(data: &str, args: &[&str], vars: &[(&str, &str)]) -> LevelFilter {
        config(data, args, vars).unwrap().log_level
    }

    const DEBUG_FILE: &str = r#"log-level = "debug""#;

    #[test]
    fn log_level_defaults_to_warn() {
        assert_eq!(log_level("", &[], &[]), LevelFilter::Warn);
    }

    #[test]
    fn log_level_is_read_from_file() {
        assert_eq!(log_level(DEBUG_FILE, &[], &[]), LevelFilter::Debug);
    }

    #[test]
    fn invalid_log_level_in_file_is_a_parse_error() {
        for data in [r#"log-level = "loud""#, r#"log-level = "DEBUG""#] {
            let err = config(data, &[], &[]).unwrap_err();
            assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
        }
    }

    #[test]
    fn log_level_env_overrides_file() {
        let vars = [("REGINALD_LOG_LEVEL", "info")];
        assert_eq!(log_level(DEBUG_FILE, &[], &vars), LevelFilter::Info);
    }

    #[test]
    fn empty_log_level_env_is_ignored() {
        let vars = [("REGINALD_LOG_LEVEL", "")];
        assert_eq!(log_level(DEBUG_FILE, &[], &vars), LevelFilter::Debug);
    }

    #[test]
    fn log_level_flags_override_env_and_file() {
        let vars = [("REGINALD_LOG_LEVEL", "off")];
        for (args, level) in [
            (&["--log-level", "info"][..], LevelFilter::Info),
            (&["-q"], LevelFilter::Error),
            (&["-v"], LevelFilter::Info),
            (&["-vv"], LevelFilter::Debug),
            (&["-vvv"], LevelFilter::Trace),
        ] {
            assert_eq!(log_level(DEBUG_FILE, args, &vars), level, "{args:?}");
        }
    }

    #[test]
    fn verbose_count_saturates_at_trace() {
        assert_eq!(log_level("", &["-vvvvv"], &[]), LevelFilter::Trace);
    }

    #[test]
    fn invalid_log_level_env_is_an_error() {
        let err = config("", &[], &[("REGINALD_LOG_LEVEL", "loud")]).unwrap_err();
        assert!(matches!(
            err,
            Error::EnvironmentVariableValue {
                name: "REGINALD_LOG_LEVEL",
                ..
            }
        ));
    }

    #[test]
    fn invalid_log_level_env_is_ignored_when_flag_is_given() {
        let vars = [("REGINALD_LOG_LEVEL", "loud")];
        assert_eq!(log_level("", &["-v"], &vars), LevelFilter::Info);
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_log_level_env_is_an_error() {
        use std::os::unix::ffi::OsStringExt;

        let var = |name: &str| {
            (name == "REGINALD_LOG_LEVEL").then(|| OsString::from_vec(b"de\xffbug".to_vec()))
        };
        let err = Config::new("", Path::new("reginald.toml"), &cli(&[]), var).unwrap_err();
        assert!(matches!(
            err,
            Error::EnvironmentVariableValue {
                name: "REGINALD_LOG_LEVEL",
                ..
            }
        ));
    }

    fn plugin_path(data: &str, args: &[&str], vars: &[(&str, &str)]) -> Vec<PathBuf> {
        config(data, args, vars).unwrap().plugin_path.unwrap()
    }

    const PLUGIN_PATH_FILE: &str = r#"plugin-path = ["file"]"#;

    #[cfg(not(windows))]
    #[test]
    fn plugin_path_default_to_platform_dirs() {
        let vars = [("XDG_DATA_HOME", "/xdg")];
        let dirs = plugin_path("", &[], &vars);
        assert_eq!(dirs, default_plugin_path(fake_env(&vars), env::home_dir()));
        assert_eq!(dirs.first(), Some(&PathBuf::from("/xdg/reginald/plugins")));
    }

    #[cfg(windows)]
    #[test]
    fn plugin_path_default_to_platform_dirs() {
        let dirs = plugin_path("", &[], &[]);
        assert_eq!(dirs, default_plugin_path(known_folder::path));
        assert!(
            !dirs.is_empty(),
            "expected at least one default plugin directory"
        );
    }

    #[test]
    fn plugin_path_are_read_from_file() {
        assert_eq!(
            plugin_path(PLUGIN_PATH_FILE, &[], &[]),
            [PathBuf::from("file")]
        );
    }

    #[test]
    fn empty_plugin_path_in_file_are_kept() {
        assert_eq!(
            plugin_path("plugin-path = []", &[], &[]),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn plugin_path_env_overrides_file() {
        let vars = [("REGINALD_PLUGIN_PATH", "env")];
        assert_eq!(
            plugin_path(PLUGIN_PATH_FILE, &[], &vars),
            [PathBuf::from("env")]
        );
    }

    #[test]
    fn plugin_path_env_is_split_at_path_separators() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let value = format!("a{sep}b");
        let vars = [("REGINALD_PLUGIN_PATH", value.as_str())];
        assert_eq!(
            plugin_path("", &[], &vars),
            [PathBuf::from("a"), PathBuf::from("b")]
        );
    }

    #[test]
    fn empty_plugin_path_env_is_ignored() {
        let vars = [("REGINALD_PLUGIN_PATH", "")];
        assert_eq!(
            plugin_path(PLUGIN_PATH_FILE, &[], &vars),
            [PathBuf::from("file")]
        );
    }

    #[test]
    fn plugin_path_flag_overrides_env_and_file() {
        let vars = [("REGINALD_PLUGIN_PATH", "env")];
        assert_eq!(
            plugin_path(PLUGIN_PATH_FILE, &["-P", "flag"], &vars),
            [PathBuf::from("flag")]
        );
    }

    #[test]
    fn plugin_path_flag_can_be_repeated() {
        assert_eq!(
            plugin_path("", &["-P", "a", "--plugin-path", "b"], &[]),
            [PathBuf::from("a"), PathBuf::from("b")]
        );
    }

    #[test]
    fn read_first_reports_all_searched_paths() {
        let dir = TempDir::new().unwrap();
        let paths = vec![dir.path().join("a.toml"), dir.path().join("b.toml")];
        match read_first(paths.clone()) {
            Err(Error::NoFile { searched }) => assert_eq!(searched, paths),
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn read_first_skips_missing_files() {
        let dir = TempDir::new().unwrap();
        let b = write(dir.path(), "b.toml", "b");
        let (s, p) = read_first(vec![dir.path().join("a.toml"), b.clone()]).unwrap();
        assert_eq!((s.as_str(), p), ("b", b));
    }

    #[test]
    fn read_first_uses_the_highest_precedence_file() {
        let dir = TempDir::new().unwrap();
        let a = write(dir.path(), "a.toml", "a");
        let b = write(dir.path(), "b.toml", "b");
        let (s, p) = read_first(vec![a.clone(), b]).unwrap();
        assert_eq!((s.as_str(), p), ("a", a));
    }

    // Reading a directory fails with `PermissionDenied` on Windows, which is
    // skipped instead.
    #[cfg(unix)]
    #[test]
    fn read_first_fails_on_other_read_errors() {
        let dir = TempDir::new().unwrap();
        let b = write(dir.path(), "b.toml", "b");
        match read_first(vec![dir.path().to_path_buf(), b]) {
            Err(Error::Read { path, .. }) => assert_eq!(path, dir.path()),
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_first_skips_unreadable_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let a = write(dir.path(), "a.toml", "a");
        let b = write(dir.path(), "b.toml", "b");
        fs::set_permissions(&a, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&a).is_ok() {
            // Running as root, permissions are not enforced.
            return;
        }
        let (s, p) = read_first(vec![a, b.clone()]).unwrap();
        assert_eq!((s.as_str(), p), ("b", b));
    }

    #[test]
    fn read_file_reads_the_given_file() {
        let dir = TempDir::new().unwrap();
        let a = write(dir.path(), "a.toml", "a");
        let (s, p) = read_file(Some(a.clone())).unwrap();
        assert_eq!((s.as_str(), p), ("a", a));
    }

    #[test]
    fn read_file_reports_missing_given_file() {
        let dir = TempDir::new().unwrap();
        let a = dir.path().join("a.toml");
        match read_file(Some(a.clone())) {
            Err(Error::FileNotFound { path, .. }) => assert_eq!(path, a),
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn read_file_fails_on_other_errors_with_given_file() {
        let dir = TempDir::new().unwrap();
        match read_file(Some(dir.path().to_path_buf())) {
            Err(Error::Read { path, .. }) => assert_eq!(path, dir.path()),
            r => panic!("unexpected result: {r:?}"),
        }
    }

    mod expansion {
        use super::*;

        const VARS: &[(&str, &str)] = &[
            ("A", "a"),
            ("EMPTY", ""),
            ("ProgramFiles(x86)", r"C:\pf"),
            ("REF", "$A"),
            ("TILDE", "~"),
        ];
        const HOME: &str = "/home/u";

        fn exp(s: &str, percent: bool, tilde: bool) -> Result<OsString> {
            expand(s, fake_env(VARS), Some(Path::new(HOME)), percent, tilde)
        }

        fn ok(s: &str, percent: bool, tilde: bool) -> OsString {
            exp(s, percent, tilde).unwrap()
        }

        fn reason(s: &str, percent: bool, tilde: bool) -> String {
            match exp(s, percent, tilde) {
                Err(Error::VariableExpansion { reason, .. }) => reason,
                r => panic!("unexpected result for {s:?}: {r:?}"),
            }
        }

        #[test]
        fn leaves_plain_strings_alone() {
            assert_eq!(ok("", true, true), "");
            assert_eq!(ok("plain/path", true, true), "plain/path");
        }

        #[test]
        fn expands_dollar_variables() {
            assert_eq!(ok("$A/b", false, false), "a/b");
            assert_eq!(ok("${A}b", false, false), "ab");
            assert_eq!(ok("x${A}y$A", false, false), "xaya");
        }

        #[test]
        fn bare_dollar_name_stops_at_non_identifier_characters() {
            assert_eq!(ok("$A.b", false, false), "a.b");
            assert_eq!(ok("$A-b", false, false), "a-b");
        }

        #[test]
        fn braced_dollar_name_allows_any_characters() {
            assert_eq!(ok("${ProgramFiles(x86)}", false, false), r"C:\pf");
        }

        #[test]
        fn set_but_empty_variable_expands_to_empty() {
            assert_eq!(ok("x${EMPTY}y", false, false), "xy");
        }

        #[test]
        fn double_dollar_is_literal_dollar() {
            assert_eq!(ok("$$", false, false), "$");
            assert_eq!(ok("$$A", false, false), "$A");
            assert_eq!(ok("$$$A", false, false), "$a");
        }

        #[test]
        fn expanded_values_are_not_expanded_again() {
            assert_eq!(ok("$REF", true, true), "$A");
            assert_eq!(ok("$TILDE/x", true, true), "~/x");
        }

        #[test]
        fn unset_variable_is_an_error() {
            assert_eq!(
                reason("$UNSET", false, false),
                "environment variable \"UNSET\" is not set"
            );
            assert_eq!(
                reason("${UNSET}", false, false),
                "environment variable \"UNSET\" is not set"
            );
        }

        #[test]
        fn missing_dollar_name_is_an_error() {
            for s in ["$", "a$/b", "${}", "$ A"] {
                assert_eq!(reason(s, false, false), "missing variable name", "{s:?}");
            }
        }

        #[test]
        fn unterminated_brace_is_an_error() {
            assert_eq!(reason("${A", false, false), "unterminated \"${\"");
        }

        #[test]
        fn expands_percent_variables_when_enabled() {
            assert_eq!(ok("%A%/b", true, false), "a/b");
            assert_eq!(ok("%ProgramFiles(x86)%", true, false), r"C:\pf");
            assert_eq!(ok("$A%A%", true, false), "aa");
        }

        #[test]
        fn double_percent_is_literal_percent_when_enabled() {
            assert_eq!(ok("100%%", true, false), "100%");
            assert_eq!(ok("%%A%%", true, false), "%A%");
        }

        #[test]
        fn percent_errors_when_enabled() {
            assert_eq!(reason("%A", true, false), "unterminated \"%\"");
            assert_eq!(
                reason("%UNSET%", true, false),
                "environment variable \"UNSET\" is not set"
            );
        }

        #[test]
        fn percent_is_literal_when_disabled() {
            assert_eq!(ok("%A%", false, false), "%A%");
            assert_eq!(ok("100%", false, false), "100%");
            assert_eq!(ok("%%", false, false), "%%");
        }

        #[test]
        fn expands_leading_tilde_when_enabled() {
            assert_eq!(ok("~", false, true), HOME);
            assert_eq!(ok("~/x", false, true), "/home/u/x");
            assert_eq!(ok("~/$A", false, true), "/home/u/a");
        }

        #[test]
        fn tilde_is_literal_unless_alone_or_before_separator() {
            assert_eq!(ok("~user/x", false, true), "~user/x");
            assert_eq!(ok("~$A", false, true), "~a");
            assert_eq!(ok("a/~", false, true), "a/~");
        }

        #[cfg(windows)]
        #[test]
        fn tilde_accepts_backslash_on_windows() {
            assert_eq!(ok(r"~\x", false, true), r"/home/u\x");
        }

        #[test]
        fn tilde_is_literal_when_disabled() {
            assert_eq!(ok("~/x", false, false), "~/x");
        }

        #[test]
        fn tilde_without_home_is_an_error() {
            match expand("~/x", fake_env(VARS), None, false, true) {
                Err(Error::VariableExpansion { reason, .. }) => {
                    assert_eq!(reason, "home directory is not known");
                }
                r => panic!("unexpected result: {r:?}"),
            }
        }

        #[test]
        fn missing_home_is_fine_without_tilde() {
            assert_eq!(
                expand("$A", fake_env(VARS), None, false, true).unwrap(),
                "a"
            );
        }

        #[test]
        fn error_names_the_original_string() {
            match exp("x/$UNSET", false, false) {
                Err(Error::VariableExpansion { value, .. }) => assert_eq!(value, "x/$UNSET"),
                r => panic!("unexpected result: {r:?}"),
            }
        }

        #[test]
        fn expand_path_expands_tilde_and_variables() {
            assert_eq!(
                expand_path(Path::new("~/$A"), fake_env(VARS), Some(Path::new(HOME))).unwrap(),
                PathBuf::from("/home/u/a")
            );
        }

        #[test]
        fn expand_path_uses_percent_only_on_windows() {
            let p = expand_path(Path::new("%A%"), fake_env(VARS), None).unwrap();
            if cfg!(windows) {
                assert_eq!(p, PathBuf::from("a"));
            } else {
                assert_eq!(p, PathBuf::from("%A%"));
            }
        }

        #[cfg(unix)]
        #[test]
        fn expand_path_rejects_non_unicode() {
            use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

            let raw = Path::new(OsStr::from_bytes(b"a\xffb"));
            assert!(
                matches!(
                    expand_path(raw, fake_env(VARS), None),
                    Err(Error::VariableExpansion { .. })
                ),
                "non-Unicode path should be rejected"
            );
        }

        #[test]
        fn expand_env_does_not_expand_tilde() {
            assert_eq!(expand_env("~/$A", fake_env(VARS)).unwrap(), "~/a");
        }

        #[test]
        fn expand_env_uses_percent_only_on_windows() {
            let s = expand_env("%A%", fake_env(VARS)).unwrap();
            assert_eq!(s, if cfg!(windows) { "a" } else { "%A%" });
        }

        #[cfg(unix)]
        #[test]
        fn expand_env_rejects_non_unicode_values() {
            use std::os::unix::ffi::OsStringExt;

            let var = |_: &str| Some(OsString::from_vec(b"\xff".to_vec()));
            assert!(
                matches!(expand_env("$A", var), Err(Error::VariableExpansion { .. })),
                "non-Unicode result should be rejected"
            );
        }
    }

    #[cfg(not(windows))]
    mod xdg {
        use super::*;

        const HOME: &str = "/home/u";

        fn search(vars: &[(&str, &str)], home: Option<&str>) -> Vec<PathBuf> {
            search_paths(fake_env(vars), home.map(PathBuf::from))
        }

        fn plugins(vars: &[(&str, &str)], home: Option<&str>) -> Vec<PathBuf> {
            default_plugin_path(fake_env(vars), home.map(PathBuf::from))
        }

        /// The config file candidates in `dirs`, in order.
        fn config_files(dirs: &[&str]) -> Vec<PathBuf> {
            dirs.iter()
                .flat_map(|d| {
                    let d = Path::new(d);
                    [d.join("reginald/config.toml"), d.join("reginald.toml")]
                })
                .collect()
        }

        fn plugin_dirs(dirs: &[&str]) -> Vec<PathBuf> {
            dirs.iter()
                .map(|d| Path::new(d).join("reginald/plugins"))
                .collect()
        }

        #[test]
        fn search_paths_default_to_home_and_etc_xdg() {
            assert_eq!(
                search(&[], Some(HOME)),
                config_files(&["/home/u/.config", "/etc/xdg"])
            );
        }

        #[test]
        fn search_paths_use_xdg_config_home_instead_of_home() {
            let vars = [("XDG_CONFIG_HOME", "/xdg")];
            assert_eq!(
                search(&vars, Some(HOME)),
                config_files(&["/xdg", "/etc/xdg"])
            );
        }

        #[test]
        fn search_paths_ignore_empty_and_relative_xdg_config_home() {
            for value in ["", "relative"] {
                let vars = [("XDG_CONFIG_HOME", value)];
                assert_eq!(
                    search(&vars, Some(HOME)),
                    config_files(&["/home/u/.config", "/etc/xdg"]),
                    "{value:?}"
                );
            }
        }

        #[test]
        fn search_paths_without_valid_home_use_only_system_dirs() {
            for home in [None, Some(""), Some("relative")] {
                assert_eq!(search(&[], home), config_files(&["/etc/xdg"]), "{home:?}");
            }
        }

        #[test]
        fn search_paths_use_xdg_config_dirs_in_order() {
            let vars = [("XDG_CONFIG_DIRS", "/a:/b")];
            assert_eq!(
                search(&vars, Some(HOME)),
                config_files(&["/home/u/.config", "/a", "/b"])
            );
        }

        #[test]
        fn search_paths_skip_invalid_xdg_config_dirs_entries() {
            let vars = [("XDG_CONFIG_DIRS", "/a:relative::/b")];
            assert_eq!(
                search(&vars, Some(HOME)),
                config_files(&["/home/u/.config", "/a", "/b"])
            );
        }

        #[test]
        fn search_paths_use_empty_xdg_config_dirs_default() {
            let vars = [("XDG_CONFIG_DIRS", "")];
            assert_eq!(
                search(&vars, Some(HOME)),
                config_files(&["/home/u/.config", "/etc/xdg"])
            );
        }

        #[test]
        fn search_paths_have_no_system_dirs_if_no_xdg_config_dirs_entry_is_valid() {
            let vars = [("XDG_CONFIG_DIRS", "relative")];
            assert_eq!(
                search(&vars, Some(HOME)),
                config_files(&["/home/u/.config"])
            );
        }

        #[test]
        fn search_paths_are_unique() {
            let vars = [("XDG_CONFIG_DIRS", "/home/u/.config:/etc/xdg:/etc/xdg")];
            assert_eq!(
                search(&vars, Some(HOME)),
                config_files(&["/home/u/.config", "/etc/xdg"])
            );
        }

        #[test]
        fn default_plugin_path_default_to_home_and_usr() {
            assert_eq!(
                plugins(&[], Some(HOME)),
                plugin_dirs(&["/home/u/.local/share", "/usr/local/share", "/usr/share"])
            );
        }

        #[test]
        fn default_plugin_path_use_xdg_data_home_instead_of_home() {
            let vars = [("XDG_DATA_HOME", "/xdg")];
            assert_eq!(
                plugins(&vars, Some(HOME)),
                plugin_dirs(&["/xdg", "/usr/local/share", "/usr/share"])
            );
        }

        #[test]
        fn default_plugin_path_ignore_empty_and_relative_xdg_data_home() {
            for value in ["", "relative"] {
                let vars = [("XDG_DATA_HOME", value)];
                assert_eq!(
                    plugins(&vars, Some(HOME)),
                    plugin_dirs(&["/home/u/.local/share", "/usr/local/share", "/usr/share"]),
                    "{value:?}"
                );
            }
        }

        #[test]
        fn default_plugin_path_without_valid_home_use_only_system_dirs() {
            for home in [None, Some(""), Some("relative")] {
                assert_eq!(
                    plugins(&[], home),
                    plugin_dirs(&["/usr/local/share", "/usr/share"]),
                    "{home:?}"
                );
            }
        }

        #[test]
        fn default_plugin_path_use_xdg_data_dirs_in_order() {
            let vars = [("XDG_DATA_DIRS", "/a:relative::/b")];
            assert_eq!(
                plugins(&vars, Some(HOME)),
                plugin_dirs(&["/home/u/.local/share", "/a", "/b"])
            );
        }

        #[test]
        fn default_plugin_path_have_no_system_dirs_if_no_xdg_data_dirs_entry_is_valid() {
            let vars = [("XDG_DATA_DIRS", "relative")];
            assert_eq!(
                plugins(&vars, Some(HOME)),
                plugin_dirs(&["/home/u/.local/share"])
            );
        }

        #[test]
        fn default_plugin_path_are_unique() {
            let vars = [(
                "XDG_DATA_DIRS",
                "/home/u/.local/share:/usr/share:/usr/share",
            )];
            assert_eq!(
                plugins(&vars, Some(HOME)),
                plugin_dirs(&["/home/u/.local/share", "/usr/share"])
            );
        }
    }

    #[cfg(windows)]
    mod windows {
        use super::*;

        fn all_folders(folder: Folder) -> PathBuf {
            let path = match folder {
                Folder::LocalAppData => r"C:\local",
                Folder::RoamingAppData => r"C:\roaming",
                Folder::ProgramData => r"C:\ProgramData",
            };
            PathBuf::from(path)
        }

        #[test]
        fn search_paths_use_known_folders_in_order() {
            assert_eq!(
                search_paths(|f| Some(all_folders(f))),
                [
                    PathBuf::from(r"C:\local\reginald\config.toml"),
                    PathBuf::from(r"C:\roaming\reginald\config.toml"),
                    PathBuf::from(r"C:\ProgramData\reginald\config.toml"),
                ]
            );
        }

        #[test]
        fn search_paths_skip_missing_known_folders() {
            let folder =
                |f| matches!(f, Folder::RoamingAppData).then(|| PathBuf::from(r"C:\roaming"));
            assert_eq!(
                search_paths(folder),
                [PathBuf::from(r"C:\roaming\reginald\config.toml")]
            );
        }

        #[test]
        fn search_paths_are_unique() {
            let folder = |_| Some(PathBuf::from(r"C:\shared"));
            assert_eq!(
                search_paths(folder),
                [PathBuf::from(r"C:\shared\reginald\config.toml")]
            );
        }

        #[test]
        fn default_plugin_path_use_local_and_shared_known_folders() {
            assert_eq!(
                default_plugin_path(|f| Some(all_folders(f))),
                [
                    PathBuf::from(r"C:\local\reginald\plugins"),
                    PathBuf::from(r"C:\ProgramData\reginald\plugins"),
                ]
            );
        }

        #[test]
        fn default_plugin_path_skip_missing_known_folders() {
            let folder =
                |f| matches!(f, Folder::ProgramData).then(|| PathBuf::from(r"C:\ProgramData"));
            assert_eq!(
                default_plugin_path(folder),
                [PathBuf::from(r"C:\ProgramData\reginald\plugins")]
            );
        }

        #[test]
        fn default_plugin_path_are_unique() {
            let folder = |_| Some(PathBuf::from(r"C:\shared"));
            assert_eq!(
                default_plugin_path(folder),
                [PathBuf::from(r"C:\shared\reginald\plugins")]
            );
        }
    }
}
