mod error;
mod expand;
mod paths;
#[cfg(test)]
mod tests;

pub use error::Error;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fmt::{self, Display, Formatter},
    marker::PhantomData,
    path::{Path, PathBuf},
    result,
};

use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, IntoDeserializer, SeqAccess, Visitor},
};
use tracing::{debug, info, level_filters::LevelFilter, trace};

#[cfg(windows)]
use crate::known_folder;
use crate::log_level;
use error::Result;

#[derive(Debug)]
pub struct Config {
    log_level: LevelFilter,
    plugin_path: Vec<PathBuf>,
    plugins: BTreeMap<String, Plugin>,
}

impl Config {
    /// Creates a new [`Config`] from [`RawConfig`].
    fn new(
        mut raw: RawConfig,
        opts: &LoadOptions,
        host: Host,
        var: impl Fn(&str) -> Option<OsString>,
        home: &Path,
    ) -> Result<Self> {
        let log_level = opts.log_level.unwrap_or(raw.log_level);

        let plugin_path = if let Some(paths) = &opts.plugin_path {
            paths.clone()
        } else if let Some(mut paths) = raw.plugin_path {
            for p in &mut paths {
                *p = expand::expand_path(p, &var, home)?;
            }
            paths
        } else {
            #[cfg(windows)]
            let paths = paths::default_plugin_path(known_folder::path);
            #[cfg(not(windows))]
            let paths = paths::default_plugin_path(&var, env::home_dir());
            paths
        };

        if raw.plugins.contains_key("") {
            return Err(Error::Invalid("empty plugin key".into()));
        }

        for (key, overrides) in raw.overrides.plugins {
            let plugin = raw
                .plugins
                .get_mut(&key)
                .ok_or_else(|| Error::UnknownOverride {
                    ty: "plugin".to_owned(),
                    key,
                })?;

            if !plugin.when.matches(host) {
                continue;
            }

            let mut active: Vec<PluginOverride> = overrides
                .into_iter()
                .filter(|o| o.when.matches(host))
                .collect();
            active.sort_by_key(|o| Reverse(o.when.size()));

            for o in active {
                #[expect(
                    clippy::excessive_nesting,
                    reason = "too simple to split into function"
                )]
                if let Some(p) = o.path {
                    plugin.path = Some(p);
                }
                #[expect(
                    clippy::excessive_nesting,
                    reason = "too simple to split into function"
                )]
                if let Some(r) = o.runtimes {
                    if o.replace {
                        plugin.runtimes = r;
                    } else {
                        plugin.runtimes.extend(r);
                    }
                }
            }
        }

        let plugins: BTreeMap<String, Plugin> = raw
            .plugins
            .into_iter()
            .filter(|(_, p)| p.when.matches(host))
            .map(|(k, p)| {
                let path = p
                    .path
                    .map(|p| expand::expand_path(&p, &var, home))
                    .transpose()?;
                Ok((
                    k,
                    Plugin {
                        path,
                        runtimes: p.runtimes,
                    },
                ))
            })
            .collect::<Result<_>>()?;

        Ok(Config {
            log_level,
            plugin_path,
            plugins,
        })
    }

    #[must_use]
    pub fn log_level(&self) -> LevelFilter {
        self.log_level
    }

    /// The directories searched for plugins, in order of precedence.
    #[must_use]
    pub fn plugin_path(&self) -> &[PathBuf] {
        &self.plugin_path
    }

    #[must_use]
    pub fn plugins(&self) -> &BTreeMap<String, Plugin> {
        &self.plugins
    }
}

/// Resolved configuration for a plugin.
#[derive(Debug)]
pub struct Plugin {
    path: Option<PathBuf>,
    runtimes: BTreeMap<String, Binding>,
}

impl Plugin {
    #[cfg(test)]
    pub(crate) fn new(path: Option<PathBuf>, runtimes: BTreeMap<String, Binding>) -> Self {
        Self { path, runtimes }
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    #[must_use]
    pub fn runtimes(&self) -> &BTreeMap<String, Binding> {
        &self.runtimes
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Binding {
    Path(PathBuf),
    Resource(String),
}

#[derive(Debug, Default)]
pub struct LoadOptions {
    pub config_file: Option<PathBuf>,
    pub log_level: Option<LevelFilter>,
    pub plugin_path: Option<Vec<PathBuf>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Host {
    arch: Arch,
    os: Os,
}

impl Host {
    #[must_use]
    pub const fn new() -> Self {
        let arch = cfg_select! {
            target_arch = "aarch64" => Arch::Aarch64,
            target_arch = "x86_64" => Arch::X86_64,
            _ => {
                return Err(Error::Host {
                    ty: "OS",
                    value: env::consts::OS,
                })
            }
        };
        let os = cfg_select! {
            target_os = "linux" => Os::Linux,
            target_os = "macos" => Os::Macos,
            windows => Os::Windows,
            _ => {
                return Err(Error::Host {
                    ty: "OS",
                    value: env::consts::OS,
                })
            }
        };

        Self { arch, os }
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

/// Represents the parsed config file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawConfig {
    #[serde(
        default = "log_level::default",
        deserialize_with = "log_level::deserialize"
    )]
    log_level: LevelFilter,
    #[serde(default, deserialize_with = "one_or_many_paths")]
    plugin_path: Option<Vec<PathBuf>>,
    #[serde(default)]
    plugins: BTreeMap<String, RawPlugin>,
    #[serde(default, rename = "override")]
    overrides: Overrides,
}

impl RawConfig {
    /// Creates a new [`RawConfig`] from the given TOML string.
    fn parse(data: &str, path: &Path) -> Result<Self> {
        trace!(path = %path.display(), "parsing config TOML");

        let config: Self = toml::from_str(data).map_err(|e| Error::Parse {
            path: path.to_path_buf(),
            source: e,
        })?;

        debug!(?config, "parsed raw config");

        Ok(config)
    }
}

/// Configuration for a plugin in the config file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawPlugin {
    path: Option<PathBuf>,
    #[serde(default)]
    runtimes: BTreeMap<String, Binding>,
    #[serde(default)]
    when: When,
}

#[derive(Debug, Default, Deserialize)]
struct Overrides {
    #[serde(default)]
    plugins: BTreeMap<String, Vec<PluginOverride>>,
}

#[derive(Debug, Deserialize)]
struct PluginOverride {
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    runtimes: Option<BTreeMap<String, Binding>>,
    #[serde(default)]
    when: When,
}

/// One of the axes of a [`When`] condition for configuration or configuration
/// overrides.
trait Axis: Copy + Ord + DeserializeOwned + 'static {
    const ALL: &'static [Self];
}

/// An operating system name or family used in a [`When`] condition.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
enum Os {
    Linux,
    Macos,
    Windows,
}

impl Display for Os {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
        })
    }
}

impl Axis for Os {
    const ALL: &'static [Self] = &[Self::Linux, Self::Macos, Self::Windows];
}

/// An architecture used in a [`When`] condition.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
enum Arch {
    #[serde(rename = "aarch64")]
    Aarch64,
    #[serde(rename = "x86_64")]
    X86_64,
}

impl Display for Arch {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Aarch64 => "aarch64",
            Self::X86_64 => "x86_64",
        })
    }
}

impl Axis for Arch {
    const ALL: &'static [Self] = &[Self::Aarch64, Self::X86_64];
}

/// A set of hosts and conditions. An absent axis means every value. A set that
/// lists every value is stored as absent, so equal scopes compare equal.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename = "kebab-case")]
struct When {
    #[serde(default, deserialize_with = "one_or_many_axes")]
    os: Option<BTreeSet<Os>>,
    #[serde(default, deserialize_with = "one_or_many_axes")]
    arch: Option<BTreeSet<Arch>>,
}

impl When {
    /// Returns whether the given [`Host`] satisfies the [`When`] condition.
    fn matches(&self, h: Host) -> bool {
        axis_has(self.arch.as_ref(), &h.arch) && axis_has(self.os.as_ref(), &h.os)
    }

    fn size(&self) -> usize {
        axis_size(self.arch.as_ref()) * axis_size(self.os.as_ref())
    }
}

/// Loads the configuration file and resolves path expansion, overrides from
/// `opts`, and default plugin paths.
///
/// # Errors
///
/// Returns an error if the config file cannot be found, read, or parsed, or if
/// environment variable or tilde expansion fails.
pub fn load(
    opts: &LoadOptions,
    host: Host,
    var: impl Fn(&str) -> Option<OsString>,
    home: &Path,
) -> Result<Config> {
    let (config_data, config_path) = paths::read_file(opts.config_file.clone())?;
    info!(path = %config_path.display(), "read config file");
    Config::new(
        RawConfig::parse(&config_data, &config_path)?,
        opts,
        host,
        var,
        home,
    )
}

fn axis_has<T: Ord>(set: Option<&BTreeSet<T>>, v: &T) -> bool {
    set.is_none_or(|s| s.contains(v))
}

fn axis_size<T: Axis>(set: Option<&BTreeSet<T>>) -> usize {
    set.map_or(T::ALL.len(), BTreeSet::len)
}

/// Accepts `"value"` or `["value", "value2"]`.
fn one_or_many_axes<'de, D, T>(d: D) -> result::Result<Option<BTreeSet<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Axis,
{
    struct V<T>(PhantomData<T>);

    impl<'de, T: Axis> Visitor<'de> for V<T> {
        type Value = BTreeSet<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a name or a list of names")
        }

        fn visit_str<E: de::Error>(self, s: &str) -> result::Result<Self::Value, E> {
            T::deserialize(s.into_deserializer()).map(|v| BTreeSet::from([v]))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> result::Result<Self::Value, A::Error> {
            let mut set = BTreeSet::new();
            while let Some(v) = seq.next_element()? {
                set.insert(v);
            }
            Ok(set)
        }
    }

    let set = d.deserialize_any(V(PhantomData))?;
    if set.is_empty() {
        return Err(de::Error::custom("the list is empty"));
    }

    Ok((set.len() < T::ALL.len()).then_some(set))
}

/// Accepts `"path"` or `["path1", "path2"]`.
fn one_or_many_paths<'de, D>(d: D) -> result::Result<Option<Vec<PathBuf>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct V;

    impl<'de> Visitor<'de> for V {
        type Value = Vec<PathBuf>;

        fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
            f.write_str("a path or a list of paths")
        }

        fn visit_str<E: de::Error>(self, s: &str) -> result::Result<Self::Value, E> {
            Ok(vec![PathBuf::from(s)])
        }

        fn visit_string<E: de::Error>(self, s: String) -> result::Result<Self::Value, E> {
            Ok(vec![PathBuf::from(s)])
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> result::Result<Self::Value, A::Error> {
            let mut paths = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(path) = seq.next_element()? {
                paths.push(path);
            }
            Ok(paths)
        }
    }

    d.deserialize_any(V).map(Some)
}
