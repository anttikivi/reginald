mod error;
mod expand;
mod paths;
#[cfg(test)]
mod tests;

pub use error::Error;
use toml::Table;

#[cfg(not(windows))]
use std::env;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fmt::{self, Display, Formatter},
    marker::PhantomData,
    mem,
    path::{Path, PathBuf},
    result,
    str::FromStr,
};

use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, IntoDeserializer, SeqAccess, Unexpected, Visitor},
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
    resources: BTreeMap<String, Resource>,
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
        let overrides = mem::take(&mut raw.overrides);
        for o in active_overrides(overrides.global, host, |o| &o.when) {
            raw.apply(o);
        }

        let log_level = opts.log_level.unwrap_or(raw.log_level);
        let plugin_path =
            resolve_plugin_path(raw.plugin_path, opts.plugin_path.as_deref(), &var, home)?;
        let plugins = resolve_plugins(raw.plugins, overrides.plugins, host, &var, home)?;
        let resources = resolve_resources(raw.resources, overrides.resources, host)?;

        Ok(Config {
            log_level,
            plugin_path,
            plugins,
            resources,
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

    #[must_use]
    pub fn resources(&self) -> &BTreeMap<String, Resource> {
        &self.resources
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

#[derive(Debug)]
pub struct Resource {
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    depends_on: Vec<String>,
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    params: Table,
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    provides: Vec<String>,
    #[cfg_attr(not(test), expect(dead_code, reason = "will be used"))]
    ty: (String, String),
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
    pub const fn current() -> Self {
        #[cfg(target_arch = "aarch64")]
        const ARCH: Arch = Arch::Aarch64;
        #[cfg(target_arch = "x86_64")]
        const ARCH: Arch = Arch::X86_64;
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        compile_error!("unsupported target architecture");

        #[cfg(target_os = "linux")]
        const OS: Os = Os::Linux;
        #[cfg(target_os = "macos")]
        const OS: Os = Os::Macos;
        #[cfg(windows)]
        const OS: Os = Os::Windows;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        compile_error!("unsupported target operating system");

        Self { arch: ARCH, os: OS }
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::current()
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
    #[serde(default)]
    resources: BTreeMap<String, RawResource>,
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

    fn apply(&mut self, o: GlobalOverride) {
        if let Some(l) = o.log_level {
            self.log_level = l;
        }
        if let Some(p) = o.plugin_path {
            if o.replace.contains(&GlobalField::PluginPath) {
                self.plugin_path = Some(p);
            } else {
                self.plugin_path.get_or_insert_default().extend(p);
            }
        }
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

impl RawPlugin {
    fn apply(&mut self, o: PluginOverride) {
        if let Some(p) = o.path {
            self.path = Some(p);
        }
        if let Some(r) = o.runtimes {
            if o.replace.contains(&PluginField::Runtimes) {
                self.runtimes = r;
            } else {
                self.runtimes.extend(r);
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawResource {
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    params: Table,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(rename = "type", deserialize_with = "split_dot")]
    ty: (String, String),
    #[serde(default)]
    when: When,
}

impl RawResource {
    fn apply(&mut self, o: ResourceOverride) {
        if let Some(d) = o.depends_on {
            if o.replace.contains(&ResourceField::DependsOn) {
                self.depends_on = d;
            } else {
                self.depends_on.extend(d);
            }
        }
        if let Some(p) = o.params {
            if o.replace.contains(&ResourceField::Params) {
                self.params = p;
            } else {
                self.params.extend(p);
            }
        }
        if let Some(p) = o.provides {
            if o.replace.contains(&ResourceField::Provides) {
                self.provides = p;
            } else {
                self.provides.extend(p);
            }
        }
        if let Some(t) = o.ty {
            self.ty = t;
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Overrides {
    #[serde(default)]
    global: Vec<GlobalOverride>,
    #[serde(default)]
    plugins: BTreeMap<String, Vec<PluginOverride>>,
    #[serde(default)]
    resources: BTreeMap<String, Vec<ResourceOverride>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct GlobalOverride {
    #[serde(default, deserialize_with = "log_level::deserialize_option")]
    log_level: Option<LevelFilter>,
    #[serde(default, deserialize_with = "one_or_many_paths")]
    plugin_path: Option<Vec<PathBuf>>,
    #[serde(default)]
    replace: Replace<GlobalField>,
    #[serde(default)]
    when: When,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct PluginOverride {
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    replace: Replace<PluginField>,
    #[serde(default)]
    runtimes: Option<BTreeMap<String, Binding>>,
    #[serde(default)]
    when: When,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct ResourceOverride {
    #[serde(default)]
    depends_on: Option<Vec<String>>,
    #[serde(default)]
    params: Option<Table>,
    #[serde(default)]
    provides: Option<Vec<String>>,
    #[serde(default)]
    replace: Replace<ResourceField>,
    #[serde(default, rename = "type", deserialize_with = "split_dot_option")]
    ty: Option<(String, String)>,
    #[serde(default)]
    when: When,
}

/// Which mergeable fields an override replaces instead of extending.
#[derive(Debug, Default)]
enum Replace<T> {
    #[default]
    None,
    All,
    Fields(BTreeSet<T>),
}

impl<T: Ord> Replace<T> {
    fn contains(&self, field: &T) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Fields(fields) => fields.contains(field),
        }
    }
}

struct ReplaceVisitor<T>(PhantomData<T>);

impl<'de, T> Visitor<'de> for ReplaceVisitor<T>
where
    T: Ord + DeserializeOwned,
{
    type Value = Replace<T>;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a boolean, a field name, or a list of field names")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> result::Result<Self::Value, E> {
        Ok(if v { Replace::All } else { Replace::None })
    }

    fn visit_str<E: de::Error>(self, s: &str) -> result::Result<Self::Value, E> {
        T::deserialize(s.into_deserializer()).map(|f| Replace::Fields(BTreeSet::from([f])))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> result::Result<Self::Value, A::Error> {
        let mut fields = BTreeSet::new();
        while let Some(f) = seq.next_element()? {
            fields.insert(f);
        }
        Ok(if fields.is_empty() {
            Replace::None
        } else {
            Replace::Fields(fields)
        })
    }
}

impl<'de, T> Deserialize<'de> for Replace<T>
where
    T: Ord + DeserializeOwned,
{
    fn deserialize<D>(d: D) -> result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        d.deserialize_any(ReplaceVisitor(PhantomData))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
enum GlobalField {
    PluginPath,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
enum PluginField {
    Runtimes,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
enum ResourceField {
    DependsOn,
    Params,
    Provides,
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
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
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

fn active_overrides<T>(overrides: Vec<T>, host: Host, when: impl Fn(&T) -> &When) -> Vec<T> {
    let mut active: Vec<T> = overrides
        .into_iter()
        .filter(|o| when(o).matches(host))
        .collect();
    active.sort_by_key(|o| Reverse(when(o).size()));
    active
}

fn resolve_plugin_path(
    raw_plugin_path: Option<Vec<PathBuf>>,
    opts_plugin_path: Option<&[PathBuf]>,
    var: impl Fn(&str) -> Option<OsString>,
    home: &Path,
) -> Result<Vec<PathBuf>> {
    if let Some(paths) = opts_plugin_path {
        Ok(paths.to_vec())
    } else if let Some(mut paths) = raw_plugin_path {
        for p in &mut paths {
            *p = expand::expand_path(p, &var, home)?;
        }
        Ok(paths)
    } else {
        #[cfg(windows)]
        let paths = paths::default_plugin_path(known_folder::path);
        #[cfg(not(windows))]
        let paths = paths::default_plugin_path(&var, env::home_dir());
        Ok(paths)
    }
}

fn resolve_plugins(
    mut raw_plugins: BTreeMap<String, RawPlugin>,
    plugin_overrides: BTreeMap<String, Vec<PluginOverride>>,
    host: Host,
    var: impl Fn(&str) -> Option<OsString>,
    home: &Path,
) -> Result<BTreeMap<String, Plugin>> {
    if raw_plugins.contains_key("") {
        return Err(Error::Invalid("empty plugin key".into()));
    }

    for (key, overrides) in plugin_overrides {
        let plugin = raw_plugins
            .get_mut(&key)
            .ok_or_else(|| Error::UnknownOverride {
                ty: "plugin".to_owned(),
                key,
            })?;

        if !plugin.when.matches(host) {
            continue;
        }

        for o in active_overrides(overrides, host, |o| &o.when) {
            plugin.apply(o);
        }
    }

    raw_plugins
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
        .collect::<Result<_>>()
}

fn resolve_resources(
    mut raw_resources: BTreeMap<String, RawResource>,
    resource_overrides: BTreeMap<String, Vec<ResourceOverride>>,
    host: Host,
) -> Result<BTreeMap<String, Resource>> {
    if raw_resources.contains_key("") {
        return Err(Error::Invalid("empty resource key".into()));
    }

    for (key, overrides) in resource_overrides {
        let resource = raw_resources
            .get_mut(&key)
            .ok_or_else(|| Error::UnknownOverride {
                ty: "resource".to_owned(),
                key,
            })?;

        if !resource.when.matches(host) {
            continue;
        }

        for o in active_overrides(overrides, host, |o| &o.when) {
            resource.apply(o);
        }
    }

    raw_resources
        .into_iter()
        .filter(|(_, p)| p.when.matches(host))
        .map(|(k, r)| {
            Ok((
                k,
                Resource {
                    depends_on: r.depends_on,
                    params: r.params,
                    provides: r.provides,
                    ty: r.ty,
                },
            ))
        })
        .collect::<Result<_>>()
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

fn split_dot<'de, D, A, B>(d: D) -> result::Result<(A, B), D::Error>
where
    D: Deserializer<'de>,
    A: FromStr,
    A::Err: fmt::Display,
    B: FromStr,
    B::Err: fmt::Display,
{
    struct V<A, B>(PhantomData<(A, B)>);

    impl<A, B> Visitor<'_> for V<A, B>
    where
        A: FromStr,
        A::Err: fmt::Display,
        B: FromStr,
        B::Err: fmt::Display,
    {
        type Value = (A, B);

        fn expecting(&self, f: &mut Formatter) -> fmt::Result {
            f.write_str("a string containing exactly one '.'")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> result::Result<Self::Value, E> {
            let (a, b) = match v.split_once('.') {
                Some((a, b)) if !b.contains('.') => (a, b),
                _ => return Err(E::invalid_value(Unexpected::Str(v), &self)),
            };
            let a = a.parse().map_err(E::custom)?;
            let b = b.parse().map_err(E::custom)?;
            Ok((a, b))
        }
    }

    d.deserialize_str(V(std::marker::PhantomData))
}

fn split_dot_option<'de, D, A, B>(d: D) -> result::Result<Option<(A, B)>, D::Error>
where
    D: Deserializer<'de>,
    A: FromStr,
    A::Err: fmt::Display,
    B: FromStr,
    B::Err: fmt::Display,
{
    split_dot(d).map(Some)
}
