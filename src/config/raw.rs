use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
    marker::PhantomData,
    path::{Path, PathBuf},
    result,
};

use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, IntoDeserializer, SeqAccess, Visitor},
};
use toml::Table;
use tracing::{debug, level_filters::LevelFilter, trace};

use super::{
    Binding,
    error::{Error, Result},
    when::When,
};
use crate::log_level;

/// Represents the parsed config file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct RawConfig {
    #[serde(default = "super::default_jobs")]
    pub(super) jobs: usize,
    #[serde(
        default = "log_level::default",
        deserialize_with = "log_level::deserialize"
    )]
    pub(super) log_level: LevelFilter,
    #[serde(default, deserialize_with = "one_or_many_paths")]
    pub(super) plugin_path: Option<Vec<PathBuf>>,
    #[serde(default)]
    pub(super) plugins: BTreeMap<String, RawPlugin>,
    #[serde(default, rename = "override")]
    pub(super) overrides: Overrides,
    #[serde(default)]
    pub(super) resources: BTreeMap<String, RawResource>,
}

impl RawConfig {
    /// Creates a new [`RawConfig`] from the given TOML string.
    pub(super) fn parse(data: &str, path: &Path) -> Result<Self> {
        trace!(path = %path.display(), "parsing config TOML");

        let config: Self = toml::from_str(data).map_err(|e| Error::Parse {
            path: path.to_path_buf(),
            source: e,
        })?;

        debug!(path = %path.display(), "parsed raw config");

        Ok(config)
    }

    /// Checks the names and references in every entry and override, including
    /// the ones that are disabled or do not match the current host. Only the
    /// syntax is checked so that the result is the same on every host. Whether
    /// the references point to something can depend on the overrides that
    /// apply.
    pub(super) fn validate(&self) -> Result<()> {
        for name in self.plugins.keys().chain(self.overrides.plugins.keys()) {
            if !crate::is_valid_name(name) {
                return Err(Error::Invalid(format!("invalid plugin name {name:?}")));
            }
        }

        for (name, p) in &self.plugins {
            validate_runtimes(format_args!("plugin {name:?}"), &p.runtimes)?;
        }

        for (name, overrides) in &self.overrides.plugins {
            for runtimes in overrides.iter().filter_map(|o| o.runtimes.as_ref()) {
                validate_runtimes(format_args!("override for plugin {name:?}"), runtimes)?;
            }
        }

        if self.resources.contains_key("") {
            return Err(Error::Invalid("empty resource key".into()));
        }

        for (name, r) in &self.resources {
            let entry = format_args!("resource {name:?}");
            validate_depends_on(entry, &r.depends_on)?;
            validate_provides(entry, &r.provides)?;
        }

        for (name, overrides) in &self.overrides.resources {
            let entry = format_args!("override for resource {name:?}");
            for o in overrides {
                validate_depends_on(entry, o.depends_on.as_deref().unwrap_or_default())?;
                validate_provides(entry, o.provides.as_deref().unwrap_or_default())?;
            }
        }

        Ok(())
    }

    pub(super) fn apply(&mut self, o: GlobalOverride) {
        if let Some(jobs) = o.jobs {
            self.jobs = jobs;
        }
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
pub(super) struct RawPlugin {
    #[serde(default = "default_enable")]
    pub(super) enable: bool,
    pub(super) path: Option<PathBuf>,
    #[serde(default)]
    pub(super) runtimes: BTreeMap<String, Binding>,
    #[serde(default)]
    pub(super) when: When,
}

impl RawPlugin {
    pub(super) fn apply(&mut self, o: PluginOverride) {
        if let Some(e) = o.enable {
            self.enable = e;
        }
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
pub(super) struct RawResource {
    #[serde(default)]
    pub(super) depends_on: Vec<String>,
    #[serde(default = "default_enable")]
    pub(super) enable: bool,
    #[serde(default)]
    pub(super) params: Table,
    #[serde(default)]
    pub(super) provides: Vec<String>,
    #[serde(rename = "type", deserialize_with = "resource_type")]
    pub(super) ty: (String, String),
    #[serde(default)]
    pub(super) when: When,
}

impl RawResource {
    pub(super) fn apply(&mut self, o: ResourceOverride) {
        if let Some(d) = o.depends_on {
            if o.replace.contains(&ResourceField::DependsOn) {
                self.depends_on = d;
            } else {
                self.depends_on.extend(d);
            }
        }
        if let Some(e) = o.enable {
            self.enable = e;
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
pub(super) struct Overrides {
    #[serde(default)]
    pub(super) global: Vec<GlobalOverride>,
    #[serde(default)]
    pub(super) plugins: BTreeMap<String, Vec<PluginOverride>>,
    #[serde(default)]
    pub(super) resources: BTreeMap<String, Vec<ResourceOverride>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct GlobalOverride {
    jobs: Option<usize>,
    #[serde(default, deserialize_with = "log_level::deserialize_option")]
    log_level: Option<LevelFilter>,
    #[serde(default, deserialize_with = "one_or_many_paths")]
    plugin_path: Option<Vec<PathBuf>>,
    #[serde(default)]
    replace: Replace<GlobalField>,
    #[serde(default)]
    pub(super) when: When,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct PluginOverride {
    enable: Option<bool>,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    replace: Replace<PluginField>,
    #[serde(default)]
    runtimes: Option<BTreeMap<String, Binding>>,
    #[serde(default)]
    pub(super) when: When,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct ResourceOverride {
    #[serde(default)]
    depends_on: Option<Vec<String>>,
    enable: Option<bool>,
    #[serde(default)]
    params: Option<Table>,
    #[serde(default)]
    provides: Option<Vec<String>>,
    #[serde(default)]
    replace: Replace<ResourceField>,
    #[serde(default, rename = "type", deserialize_with = "optional_resource_type")]
    ty: Option<(String, String)>,
    #[serde(default)]
    pub(super) when: When,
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

const fn default_enable() -> bool {
    true
}

/// Checks the capability names and resource references in `runtimes`. `entry`
/// names the table's owner in the error.
fn validate_runtimes(entry: impl Display, runtimes: &BTreeMap<String, Binding>) -> Result<()> {
    for (name, binding) in runtimes {
        if !crate::is_valid_name(name) {
            return Err(Error::Invalid(format!(
                "{entry} has invalid capability {name:?} in runtimes"
            )));
        }
        if matches!(binding, Binding::Resource(r) if r.is_empty()) {
            return Err(Error::Invalid(format!(
                "{entry} has an empty resource name for runtime {name:?}"
            )));
        }
    }
    Ok(())
}

fn validate_depends_on(entry: impl Display, depends_on: &[String]) -> Result<()> {
    if depends_on.iter().any(String::is_empty) {
        return Err(Error::Invalid(format!(
            "{entry} has an empty resource name in depends-on"
        )));
    }
    Ok(())
}

fn validate_provides(entry: impl Display, provides: &[String]) -> Result<()> {
    if let Some(name) = provides.iter().find(|name| !crate::is_valid_name(name)) {
        return Err(Error::Invalid(format!(
            "{entry} has invalid capability {name:?} in provides"
        )));
    }
    Ok(())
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

fn resource_type<'de, D: Deserializer<'de>>(d: D) -> result::Result<(String, String), D::Error> {
    let value = String::deserialize(d)?;
    let Some((plugin, ty)) = value
        .split_once('.')
        .filter(|(p, t)| crate::is_valid_name(p) && crate::is_valid_name(t))
    else {
        return Err(de::Error::custom(format!(
            "invalid resource type {value:?}, expected <plugin>.<type> with ASCII letters, digits, '-' or '_' in each name"
        )));
    };
    Ok((plugin.to_owned(), ty.to_owned()))
}

fn optional_resource_type<'de, D: Deserializer<'de>>(
    d: D,
) -> result::Result<Option<(String, String)>, D::Error> {
    resource_type(d).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(data: &str) -> Result<RawConfig> {
        RawConfig::parse(data, Path::new("reginald.toml"))
    }

    #[test]
    fn invalid_log_level_is_a_parse_error() {
        for data in [r#"log-level = "loud""#, r#"log-level = "DEBUG""#] {
            let err = parse(data).unwrap_err();
            assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
        }
    }

    #[test]
    fn single_plugin_path_string_is_parsed() {
        let raw = parse(r#"plugin-path = "file""#).unwrap();
        assert_eq!(raw.plugin_path, Some(vec![PathBuf::from("file")]));
    }

    #[test]
    fn invalid_plugin_path_type_is_a_parse_error() {
        let err = parse("plugin-path = 42").unwrap_err();
        assert!(matches!(err, Error::Parse { .. }), "unexpected: {err:?}");
    }

    #[test]
    fn unknown_top_level_field_is_a_parse_error() {
        let err = parse("unknown = true").unwrap_err();
        assert!(matches!(err, Error::Parse { .. }), "unexpected: {err:?}");
    }

    #[test]
    fn invalid_overrides_and_replace_values_are_parse_errors() {
        let cases = [
            "[[override.global]]\nreplace = \"log-level\"",
            "[[override.global]]\nreplace = 42",
            "[[override.global]]\nunknown = true",
            "[[override.unknown.a]]\npath = \"/a\"",
            "[plugins.a]\n[[override.plugins.a]]\nreplace = \"path\"",
            "[plugins.a]\n[[override.plugins.a]]\nunknown = true",
            "[resources.a]\ntype = \"x.y\"\n[[override.resources.a]]\nreplace = \"type\"",
            "[resources.a]\ntype = \"x.y\"\n[[override.resources.a]]\nreplace = [\"params\", \"bogus\"]",
            "[resources.a]\ntype = \"x.y\"\n[[override.resources.a]]\ntype = \"nodot\"",
        ];
        for data in cases {
            let err = parse(data).unwrap_err();
            assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
        }
    }

    #[test]
    fn global_override_replaces_or_sets_plugin_path() {
        let apply_one = |data: &str| {
            let mut raw = parse(data).unwrap();
            let o = raw.overrides.global.pop().unwrap();
            raw.apply(o);
            raw.plugin_path
        };

        assert_eq!(
            apply_one(
                r#"
plugin-path = ["base"]

[[override.global]]
replace = "plugin-path"
plugin-path = "only"
"#
            ),
            Some(vec![PathBuf::from("only")])
        );

        assert_eq!(
            apply_one(
                r#"
plugin-path = ["base"]

[[override.global]]
replace = ["plugin-path"]
plugin-path = []
"#
            ),
            Some(vec![])
        );

        assert_eq!(
            apply_one(
                r#"
plugin-path = ["base"]

[[override.global]]
replace = []
plugin-path = "extra"
"#
            ),
            Some(vec![PathBuf::from("base"), PathBuf::from("extra")])
        );

        assert_eq!(
            apply_one(
                r#"
[[override.global]]
plugin-path = "from-override"
"#
            ),
            Some(vec![PathBuf::from("from-override")])
        );
    }

    #[test]
    fn plugin_override_merges_and_replaces_runtimes() {
        let raw = parse(
            r#"
[plugins.file]
path = "base"

[plugins.file.runtimes]
a = { path = "/a" }
b = { path = "/b-old" }

[[override.plugins.file]]
runtimes = { b = { path = "/b-new" }, c = { resource = "r.c" } }

[[override.plugins.file]]
replace = true

[[override.plugins.file]]
replace = true
runtimes = { d = { path = "/d" } }
"#,
        )
        .unwrap();
        let mut overrides = raw
            .overrides
            .plugins
            .into_values()
            .next()
            .unwrap()
            .into_iter();
        let mut plugin = raw.plugins.into_values().next().unwrap();

        plugin.apply(overrides.next().unwrap());
        plugin.apply(overrides.next().unwrap());
        assert_eq!(plugin.path, Some(PathBuf::from("base")));
        assert_eq!(
            plugin.runtimes,
            BTreeMap::from([
                ("a".to_owned(), Binding::Path(PathBuf::from("/a"))),
                ("b".to_owned(), Binding::Path(PathBuf::from("/b-new"))),
                ("c".to_owned(), Binding::Resource("r.c".to_owned())),
            ])
        );

        plugin.apply(overrides.next().unwrap());
        assert_eq!(plugin.path, Some(PathBuf::from("base")));
        assert_eq!(
            plugin.runtimes,
            BTreeMap::from([("d".to_owned(), Binding::Path(PathBuf::from("/d")))])
        );
    }

    #[test]
    fn plugin_replace_accepts_field_name_list_and_false() {
        let apply_one = |override_toml: &str| {
            let data = format!(
                "[plugins.file]\n[plugins.file.runtimes]\na = {{ path = \"/a\" }}\n\n[[override.plugins.file]]\n{override_toml}"
            );
            let mut raw = parse(&data).unwrap();
            let o = raw.overrides.plugins.remove("file").unwrap().pop().unwrap();
            let mut plugin = raw.plugins.remove("file").unwrap();
            plugin.apply(o);
            plugin.runtimes
        };

        assert_eq!(
            apply_one("replace = false\nruntimes = { b = { path = \"/b\" } }"),
            BTreeMap::from([
                ("a".to_owned(), Binding::Path(PathBuf::from("/a"))),
                ("b".to_owned(), Binding::Path(PathBuf::from("/b"))),
            ])
        );
        assert_eq!(
            apply_one("replace = \"runtimes\"\nruntimes = { c = { path = \"/c\" } }"),
            BTreeMap::from([("c".to_owned(), Binding::Path(PathBuf::from("/c")))])
        );
        assert_eq!(
            apply_one("replace = [\"runtimes\"]\nruntimes = { d = { path = \"/d\" } }"),
            BTreeMap::from([("d".to_owned(), Binding::Path(PathBuf::from("/d")))])
        );
    }

    #[test]
    fn resource_override_supports_per_field_replace_and_type() {
        let apply_one = |override_toml: &str| {
            let data = format!(
                r#"
[resources.app]
type = "file.link"
depends-on = ["a"]
provides = ["p1"]
params = {{ k1 = "v1", k2 = "old" }}

[[override.resources.app]]
{override_toml}
"#
            );
            let mut raw = parse(&data).unwrap();
            let o = raw
                .overrides
                .resources
                .remove("app")
                .unwrap()
                .pop()
                .unwrap();
            let mut resource = raw.resources.remove("app").unwrap();
            resource.apply(o);
            resource
        };

        let single = apply_one(
            r#"
replace = "depends-on"
depends-on = ["b"]
provides = ["p2"]
params = { k2 = "new", k3 = "v3" }
type = "file.copy"
"#,
        );
        assert_eq!(single.ty, ("file".to_owned(), "copy".to_owned()));
        assert_eq!(single.depends_on, ["b"]);
        assert_eq!(single.provides, ["p1", "p2"]);
        assert_eq!(single.params["k1"].as_str(), Some("v1"));
        assert_eq!(single.params["k2"].as_str(), Some("new"));
        assert_eq!(single.params["k3"].as_str(), Some("v3"));

        let list = apply_one(
            r#"
replace = ["depends-on", "provides"]
depends-on = ["m"]
provides = ["pm"]
params = { k3 = "mac" }
"#,
        );
        assert_eq!(list.ty, ("file".to_owned(), "link".to_owned()));
        assert_eq!(list.depends_on, ["m"]);
        assert_eq!(list.provides, ["pm"]);
        assert_eq!(list.params["k1"].as_str(), Some("v1"));
        assert_eq!(list.params["k2"].as_str(), Some("old"));
        assert_eq!(list.params["k3"].as_str(), Some("mac"));

        let all = apply_one(
            r#"
replace = true
depends-on = ["w"]
provides = ["pw"]
params = { only = "win" }
"#,
        );
        assert_eq!(all.depends_on, ["w"]);
        assert_eq!(all.provides, ["pw"]);
        assert_eq!(all.params.len(), 1);
        assert_eq!(all.params["only"].as_str(), Some("win"));
    }
}
