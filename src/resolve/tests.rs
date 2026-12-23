use std::{ffi::OsString, fmt::Write, fs, path::Path};

use tempfile::TempDir;

use super::*;
use crate::{
    config::LoadOptions,
    host::{Arch, Host, Os},
    plugin, version,
};

const HOST: Host = Host::new(Arch::X86_64, Os::Linux);

/// Loads `data` as the config file and passes it to `check` with the plugins:
///
/// - `backup` with the type `job`, requires `python`
/// - `empty` with no types
/// - `file` with the types `copy` and `link`
/// - `python` with the type `install` that provides `pip` and `python`
/// - `web` with the type `site`, requires `node` and `python`
pub(crate) fn with_config<T>(data: &str, check: impl FnOnce(&Config, &[Plugin]) -> T) -> T {
    with_home(data, None, check)
}

fn with_home<T>(data: &str, home: Option<&Path>, check: impl FnOnce(&Config, &[Plugin]) -> T) -> T {
    let dir = TempDir::new().unwrap();
    for (name, requires, resources) in [
        ("backup", "'python'", "job = {}"),
        ("empty", "", ""),
        ("file", "", "copy = {}, link = {}"),
        ("python", "", "install = { provides = ['python', 'pip'] }"),
        ("web", "'node', 'python'", "site = {}"),
    ] {
        let plugin_dir = dir.path().join(name);
        fs::create_dir(&plugin_dir).unwrap();
        let manifest = format!(
            r#"
manifest = 0
name = "{name}"
version = "0.1.0"
protocols = [{}]
command = ["./{name}"]
requires = [{requires}]
resources = {{ {resources} }}
"#,
            version::PLUGIN_PROTOCOL
        );
        fs::write(plugin_dir.join("plugin.toml"), manifest).unwrap();
    }
    let config_file = dir.path().join("reginald.toml");
    fs::write(&config_file, data).unwrap();

    let opts = LoadOptions {
        config_file: Some(config_file),
        plugin_path: Some(vec![dir.path().to_path_buf()]),
        ..LoadOptions::default()
    };
    let config = config::load(&opts, HOST, no_env, home).unwrap();
    let plugins = plugin::collect(config.plugins(), config.plugin_path(), HOST).unwrap();
    check(&config, &plugins)
}

fn no_env(_: &str) -> Option<OsString> {
    None
}

/// Asserts the skip reason of every resource, `None` meaning that it can run.
fn assert_skips(data: &str, expected: &[(&str, Option<SkipReason>)]) {
    with_config(data, |config, plugins| {
        let resources = resolve(config, plugins, no_env).unwrap().resources;
        let actual: Vec<_> = resources
            .iter()
            .map(|(name, r)| match r {
                Resource::Runnable(_) => (*name, None),
                Resource::Skipped(reason) => (*name, Some(*reason)),
            })
            .collect();
        assert_eq!(actual, expected);
    });
}

fn resolve_error(data: &str) -> Error {
    with_config(data, |config, plugins| {
        resolve(config, plugins, no_env).unwrap_err()
    })
}

#[test]
fn resources_are_resolved_to_their_plugin() {
    let data = r#"
[plugins.empty]
[plugins.file]

[resources.app]
type = "file.link"
"#;
    with_config(data, |config, plugins| {
        let resources = resolve(config, plugins, no_env).unwrap().resources;
        let Resource::Runnable(app) = &resources["app"] else {
            panic!("unexpected: {resources:?}");
        };
        assert_eq!(app.plugin().name(), "file");
        assert_eq!(app.config().ty(), ("file", "link"));
        assert!(app.params().is_empty());
    });
}

#[test]
fn params_of_runnable_resources_are_expanded() {
    let data = r#"
[plugins.file]

[resources.app]
type = "file.link"
params = { source = "$DIR/app", count = 3 }
"#;
    with_config(data, |config, plugins| {
        let var = |name: &str| (name == "DIR").then(|| OsString::from("/opt"));
        let resources = resolve(config, plugins, var).unwrap().resources;
        let Resource::Runnable(app) = &resources["app"] else {
            panic!("unexpected: {resources:?}");
        };
        assert_eq!(app.params()["source"], "/opt/app");
        assert_eq!(app.params()["count"], 3);
    });
}

#[test]
fn params_are_expanded_only_if_the_resource_is_not_skipped() {
    // `transitive` depends on `direct`, which depends on `prerequisite`.
    let data = |prerequisite_enable: bool| {
        format!(
            r#"
[plugins.file]

[resources.prerequisite]
type = "file.link"
enable = {prerequisite_enable}
params = {{ value = "ok" }}

[resources.direct]
type = "file.link"
depends-on = ["prerequisite"]
params = {{ value = nan }}

[resources.transitive]
type = "file.link"
depends-on = ["direct"]
params = {{ value = "$UNSET" }}
"#
        )
    };
    assert_skips(
        &data(false),
        &[
            ("direct", Some(SkipReason::Dependency("prerequisite"))),
            ("prerequisite", Some(SkipReason::Disabled)),
            ("transitive", Some(SkipReason::Dependency("direct"))),
        ],
    );
    let err = resolve_error(&data(true));
    assert!(
        matches!(&err, Error::Params { resource, .. } if resource == "direct"),
        "{err:?}"
    );
}

#[test]
fn unset_variables_in_params_are_errors_only_in_runnable_resources() {
    let data = |plugin: &str, resource: &str| {
        format!(
            "[plugins.file]\n{plugin}\n[resources.app]\ntype = 'file.link'\n{resource}\nparams = {{ value = ['$UNSET'] }}"
        )
    };
    let disabled = "enable = false";
    assert_skips(&data("", disabled), &[("app", Some(SkipReason::Disabled))]);
    assert_skips(
        &data(disabled, ""),
        &[("app", Some(SkipReason::PluginDisabled("file")))],
    );
    assert_eq!(
        resolve_error(&data("", "")).to_string(),
        r#"resource "app" params["value"][0]: failed to expand "$UNSET": environment variable "UNSET" is not set"#
    );
}

#[test]
fn transitive_skip_from_disabled_plugin_skips_param_expansion() {
    assert_skips(
        r#"
[plugins.file]
[plugins.off]
enable = false

[resources.base]
type = "off.link"
params = { value = "$UNSET" }

[resources.dependent]
type = "file.link"
depends-on = ["base"]
params = { value = "$UNSET" }
"#,
        &[
            ("base", Some(SkipReason::PluginDisabled("off"))),
            ("dependent", Some(SkipReason::Dependency("base"))),
        ],
    );
}

#[test]
fn override_disabling_a_resource_or_plugin_skips_param_expansion() {
    let resource_override = r#"
[plugins.file]

[resources.app]
type = "file.link"
params = { value = "$WIN_ONLY" }

[[override.resources.app]]
when = { os = "linux" }
enable = false
"#;
    assert_skips(resource_override, &[("app", Some(SkipReason::Disabled))]);

    let plugin_override = r#"
[plugins.file]

[[override.plugins.file]]
when = { os = "linux" }
enable = false

[resources.app]
type = "file.link"
params = { value = "$WIN_ONLY" }
"#;
    assert_skips(
        plugin_override,
        &[("app", Some(SkipReason::PluginDisabled("file")))],
    );

    let reenabled = format!(
        "{resource_override}\n[[override.resources.app]]\nwhen = {{ os = 'linux', arch = 'x86_64' }}\nenable = true"
    );
    let err = resolve_error(&reenabled);
    assert!(
        matches!(&err, Error::Params { resource, .. } if resource == "app"),
        "{err:?}"
    );
}

#[test]
fn unknown_types_are_errors() {
    for (ty, message) in [
        (
            "file.lnk",
            r#"resource "app" has unknown type "file.lnk", plugin "file" supports: copy, link"#,
        ),
        (
            "empty.link",
            r#"resource "app" has unknown type "empty.link", plugin "empty" supports: no types"#,
        ),
    ] {
        let err = resolve_error(&format!(
            "[plugins.file]\n[plugins.empty]\n[resources.app]\ntype = '{ty}'"
        ));
        assert_eq!(err.to_string(), message);
    }
}

#[test]
fn undeclared_and_excluded_plugins_are_errors() {
    let undeclared = resolve_error("[resources.app]\ntype = 'file.link'");
    assert_eq!(
        undeclared.to_string(),
        r#"resource "app" uses undeclared plugin "file""#
    );
    assert!(
        matches!(&undeclared, Error::UnknownPlugin { resource, plugin } if resource == "app" && plugin == "file"),
        "{undeclared:?}"
    );

    let excluded = resolve_error(
        "[plugins.file]\nwhen = { os = 'windows' }\n[resources.app]\ntype = 'file.link'",
    );
    assert_eq!(
        excluded.to_string(),
        r#"resource "app" uses plugin "file", which is excluded by `when` on x86_64-linux"#
    );
    assert!(
        matches!(&excluded, Error::ExcludedPlugin { resource, plugin, host } if resource == "app" && plugin == "file" && host.arch() == HOST.arch() && host.os() == HOST.os()),
        "{excluded:?}"
    );
}

#[test]
fn plugins_and_types_of_dependents_that_are_skipped_are_still_checked() {
    let bad_type = resolve_error(
        r#"
[plugins.file]

[resources.app]
type = "file.lnk"
depends-on = ["off"]

[resources.off]
type = "file.link"
enable = false
"#,
    );
    assert!(
        matches!(bad_type, Error::UnknownType { .. }),
        "{bad_type:?}"
    );

    let undeclared = resolve_error(
        r#"
[resources.app]
type = "file.link"
depends-on = ["off"]

[resources.off]
type = "file.link"
enable = false
"#,
    );
    assert!(
        matches!(undeclared, Error::UnknownPlugin { .. }),
        "{undeclared:?}"
    );

    let excluded = resolve_error(
        r#"
[plugins.file]
when = { os = "windows" }

[resources.app]
type = "file.link"
depends-on = ["off"]

[resources.off]
type = "file.link"
enable = false
"#,
    );
    assert!(
        matches!(excluded, Error::ExcludedPlugin { .. }),
        "{excluded:?}"
    );
}

#[test]
fn disabled_plugin_reason_takes_precedence_over_skipped_dependency() {
    assert_skips(
        r#"
[plugins.file]
[plugins.off]
enable = false

[resources.disabled]
type = "file.link"
enable = false

[resources.app]
type = "off.link"
depends-on = ["disabled"]
"#,
        &[
            ("app", Some(SkipReason::PluginDisabled("off"))),
            ("disabled", Some(SkipReason::Disabled)),
        ],
    );
}

#[test]
fn skip_reason_formats_human_readable_messages() {
    assert_eq!(SkipReason::Disabled.to_string(), "resource is disabled");
    assert_eq!(
        SkipReason::PluginDisabled("file").to_string(),
        r#"plugin "file" is disabled"#
    );
    assert_eq!(
        SkipReason::Dependency("base").to_string(),
        r#"dependency "base" is skipped"#
    );
}

#[test]
fn missing_enabled_plugin_in_collected_plugins_is_an_error() {
    let data = r#"
[plugins.file]
[resources.app]
type = "file.link"
"#;
    with_config(data, |config, _| {
        let err = resolve(config, &[], no_env).unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"enabled plugin "file" for resource "app" was not loaded"#
        );
        assert!(
            matches!(&err, Error::MissingPlugin { resource, plugin } if resource == "app" && plugin == "file"),
            "{err:?}"
        );
    });
}

#[test]
fn resolve_respects_config_even_if_extra_plugins_are_passed() {
    with_config("[plugins.file]", |_, collected_file| {
        with_config(
            "[plugins.file]\nenable = false\n[resources.app]\ntype = 'file.link'",
            |config, _| {
                let resources = resolve(config, collected_file, no_env).unwrap().resources;
                assert!(matches!(
                    resources["app"],
                    Resource::Skipped(SkipReason::PluginDisabled("file"))
                ));
            },
        );

        with_config("[resources.app]\ntype = 'file.link'", |config, _| {
            let err = resolve(config, collected_file, no_env).unwrap_err();
            assert!(matches!(err, Error::UnknownPlugin { .. }), "{err:?}");
        });
    });
}

#[test]
fn disabled_resources_and_plugins_are_not_resolved() {
    assert_skips(
        r#"
[plugins.missing]
enable = false

[resources.a]
type = "undeclared.link"
enable = false

[resources.b]
type = "missing.link"

[resources.c]
type = "missing.link"
enable = false
"#,
        &[
            ("a", Some(SkipReason::Disabled)),
            ("b", Some(SkipReason::PluginDisabled("missing"))),
            ("c", Some(SkipReason::Disabled)),
        ],
    );
}

#[test]
fn skips_propagate_to_direct_and_transitive_dependents() {
    assert_skips(
        r#"
[plugins.file]
[plugins.off]
enable = false

[resources.a-transitive]
type = "file.link"
depends-on = ["ok", "b-direct"]

[resources.b-direct]
type = "file.link"
depends-on = ["disabled"]

[resources.disabled]
type = "file.link"
enable = false
depends-on = ["b-direct"]

[resources.nearest]
type = "file.link"
depends-on = ["a-transitive", "plugin-off"]

[resources.ok]
type = "file.link"

[resources.ok-dependent]
type = "file.link"
depends-on = ["ok"]

[resources.plugin-off]
type = "off.link"
"#,
        &[
            ("a-transitive", Some(SkipReason::Dependency("b-direct"))),
            ("b-direct", Some(SkipReason::Dependency("disabled"))),
            ("disabled", Some(SkipReason::Disabled)),
            ("nearest", Some(SkipReason::Dependency("plugin-off"))),
            ("ok", None),
            ("ok-dependent", None),
            ("plugin-off", Some(SkipReason::PluginDisabled("off"))),
        ],
    );
}

fn assert_cycle(data: &str, steps: &[&str]) {
    let err = resolve_error(data);
    let Error::Cycle { steps: actual } = &err else {
        panic!("unexpected for {data}: {err:?}");
    };
    assert_eq!(actual, steps, "{data}");
}

/// Returns a config with a `file.link` resource for each name and its
/// dependencies.
fn links(resources: &[(&str, &[&str])]) -> String {
    let mut data = "[plugins.file]\n".to_owned();
    for (name, depends_on) in resources {
        let _ = writeln!(
            data,
            "[resources.{name}]\ntype = 'file.link'\ndepends-on = {depends_on:?}"
        );
    }
    data
}

#[test]
fn dependency_cycles_are_errors() {
    assert_cycle(&links(&[("a", &["a"])]), &[r#""a" depends on "a""#]);

    // Only the resources in the cycle are reported.
    let data = links(&[
        ("a", &["ok", "b"]),
        ("b", &["ok", "c"]),
        ("c", &["d"]),
        ("d", &["ok", "b"]),
        ("ok", &[]),
    ]);
    assert_cycle(
        &data,
        &[
            r#""b" depends on "c""#,
            r#""c" depends on "d""#,
            r#""d" depends on "b""#,
        ],
    );
    assert_eq!(
        resolve_error(&data).to_string(),
        r#"dependency cycle:
  "b" depends on "c"
  "c" depends on "d"
  "d" depends on "b""#
    );
}

#[test]
fn shared_dependencies_are_not_cycles() {
    let data = links(&[
        ("a", &["b", "c", "d"]),
        ("b", &["d"]),
        ("c", &["b", "d"]),
        ("d", &[]),
    ]);
    assert_skips(&data, &[("a", None), ("b", None), ("c", None), ("d", None)]);
}

#[test]
fn long_dependency_chains_do_not_overflow_the_stack() {
    const COUNT: usize = 20_000;
    let names: Vec<_> = (0..=COUNT).map(|i| format!("r{i:05}")).collect();
    let dependencies: Vec<_> = names.iter().skip(1).map(|n| [n.as_str()]).collect();
    let mut resources: Vec<(&str, &[&str])> = names
        .iter()
        .zip(&dependencies)
        .map(|(name, d)| (name.as_str(), d.as_slice()))
        .collect();
    resources.push((&names[COUNT], &[]));

    with_config(&links(&resources), |config, plugins| {
        assert!(
            resolve(config, plugins, no_env).is_ok(),
            "chain should resolve"
        );
    });
}

#[test]
fn cycles_through_runtimes_are_errors() {
    // The provider depends on a resource that needs it.
    assert_cycle(
        r#"
[plugins.backup]
[plugins.file]
[plugins.python]

[resources.job]
type = "backup.job"

[resources.link]
type = "file.link"
depends-on = ["job"]

[resources.py]
type = "python.install"
depends-on = ["link"]
"#,
        &[
            r#""job" needs runtime "python" from "py""#,
            r#""py" depends on "link""#,
            r#""link" depends on "job""#,
        ],
    );

    // The plugins `backup` and `web` need a runtime that depends on the other.
    assert_cycle(
        r#"
[plugins.backup]
[plugins.file]
[plugins.web.runtimes]
python = { path = "/bin/python3" }

[resources.job]
type = "backup.job"
provides = ["node"]

[resources.link]
type = "file.link"
depends-on = ["site"]
provides = ["python"]

[resources.site]
type = "web.site"
"#,
        &[
            r#""job" needs runtime "python" from "link""#,
            r#""link" depends on "site""#,
            r#""site" needs runtime "node" from "job""#,
        ],
    );
}

#[test]
fn cycles_are_found_even_if_the_resources_are_skipped() {
    let skipped = links(&[("a", &["b"]), ("b", &["off", "a"]), ("off", &[])]) + "enable = false";
    let steps = [r#""a" depends on "b""#, r#""b" depends on "a""#];
    assert_cycle(&skipped, &steps);

    let plugin_off = links(&[("a", &["b"]), ("b", &["a"])])
        .replace("[plugins.file]", "[plugins.file]\nenable = false");
    assert_cycle(&plugin_off, &steps);
}

#[test]
fn disabled_resources_break_cycles() {
    let data = links(&[("a", &["b"]), ("b", &["a"])]) + "enable = false";
    assert_skips(
        &data,
        &[
            ("a", Some(SkipReason::Dependency("b"))),
            ("b", Some(SkipReason::Disabled)),
        ],
    );
}

/// Asserts the providers of every capability that has any.
fn assert_providers(data: &str, expected: &[(&str, &[&str])]) {
    with_config(data, |config, plugins| {
        let plugins = plugins.iter().map(|p| (p.name(), p)).collect();
        let providers = collect_providers(config, &plugins);
        let actual: Vec<_> = providers
            .iter()
            .map(|(capability, names)| (*capability, names.as_slice()))
            .collect();
        assert_eq!(actual, expected);
    });
}

#[test]
fn providers_come_from_resource_types_and_the_config() {
    assert_providers(
        r#"
[plugins.file]
[plugins.python]

[resources.b-python]
type = "python.install"
provides = ["uv", "python"]

[resources.a-python]
type = "file.link"
provides = ["python"]

[resources.none]
type = "file.link"
"#,
        &[
            ("pip", &["b-python"]),
            ("python", &["a-python", "b-python"]),
            ("uv", &["b-python"]),
        ],
    );
}

#[test]
fn providers_include_only_enabled_resources_on_this_host() {
    // The type of `plugin-off` is not known, and `skipped` is enabled even
    // though it does not run.
    assert_providers(
        r#"
[plugins.file]
[plugins.python]
enable = false

[resources.disabled]
type = "file.link"
enable = false
provides = ["node"]

[resources.excluded]
type = "file.link"
when = { os = "windows" }
provides = ["node"]

[resources.plugin-off]
type = "python.install"
provides = ["uv"]

[resources.skipped]
type = "file.link"
depends-on = ["disabled"]
provides = ["ruby"]
"#,
        &[("ruby", &["skipped"]), ("uv", &["plugin-off"])],
    );
}

#[test]
fn runnable_resources_have_all_their_capabilities() {
    let data = r#"
[plugins.python]

[resources.app]
type = "python.install"
provides = ["uv", "python"]

[[override.resources.app]]
provides = ["ruff"]
"#;
    with_config(data, |config, plugins| {
        let resources = resolve(config, plugins, no_env).unwrap().resources;
        let Resource::Runnable(app) = &resources["app"] else {
            panic!("unexpected: {resources:?}");
        };
        assert_eq!(
            app.provides(),
            &BTreeSet::from(["pip", "python", "ruff", "uv"])
        );
    });
}

/// Asserts the runtimes of `plugin` and the dependencies of `resource`.
fn assert_runtimes(
    data: &str,
    plugin: &str,
    runtimes: &[(&str, Runtime)],
    resource: &str,
    dependencies: &[&str],
) {
    with_config(data, |config, plugins| {
        let plan = resolve(config, plugins, no_env).unwrap();
        assert_eq!(
            plan.plugins()[plugin].runtimes(),
            &runtimes.iter().cloned().collect::<BTreeMap<_, _>>(),
            "{data}"
        );
        let Resource::Runnable(r) = &plan.resources()[resource] else {
            panic!("unexpected: {plan:?}");
        };
        assert_eq!(
            r.dependencies(),
            &dependencies.iter().copied().collect(),
            "{data}"
        );
    });
}

#[test]
fn single_provider_becomes_a_runtime_and_an_implicit_dependency() {
    assert_runtimes(
        r#"
[plugins.backup]
[plugins.file]
[plugins.python]

[resources.dotfiles]
type = "file.link"

[resources.job]
type = "backup.job"
depends-on = ["dotfiles", "py"]

[resources.py]
type = "python.install"
"#,
        "backup",
        &[("python", Runtime::Resource("py"))],
        "job",
        &["dotfiles", "py"],
    );
}

#[test]
fn bindings_take_precedence_over_providers() {
    let data = r#"
[plugins.file]
[plugins.python]
[plugins.web.runtimes]
node = { path = "/bin/node" }
python = { resource = "py-b" }

[resources.py-a]
type = "python.install"

[resources.py-b]
type = "file.link"
provides = ["python"]

[resources.site]
type = "web.site"
"#;
    let node = PathBuf::from("/bin/node");
    assert_runtimes(
        data,
        "web",
        &[
            ("node", Runtime::Path(node)),
            ("python", Runtime::Resource("py-b")),
        ],
        "site",
        &["py-b"],
    );
}

#[test]
fn unresolvable_runtimes_are_errors() {
    for (data, message) in [
        (
            "",
            r#"plugin "backup" requires capability "python", but no enabled resource provides it"#,
        ),
        (
            r#"
[plugins.python]
enable = false
[resources.py]
type = "python.install"
"#,
            r#"plugin "backup" requires capability "python", but no enabled resource provides it (types not checked because their plugins are disabled: "py")"#,
        ),
        (
            r#"
[plugins.python]
[resources.a]
type = "python.install"
[resources.b]
type = "python.install"
"#,
            r#"plugin "backup" requires capability "python", which more than one resource provides: "a", "b"; bind one of them in `plugins.backup.runtimes`"#,
        ),
        (
            r#"
[plugins.file]
[plugins.backup.runtimes]
python = { resource = "a" }
[resources.a]
type = "file.link"
"#,
            r#"plugin "backup" binds runtime "python" to resource "a", which does not provide it"#,
        ),
        (
            r#"
[resources.own]
type = "backup.job"
provides = ["python"]
"#,
            r#"resource "own" provides capability "python", which its own plugin "backup" requires"#,
        ),
        (
            r#"
[plugins.python]
[plugins.backup.runtimes]
python = { resource = "own" }
[resources.own]
type = "backup.job"
provides = ["python"]
[resources.py]
type = "python.install"
"#,
            r#"resource "own" provides capability "python", which its own plugin "backup" requires"#,
        ),
    ] {
        let declaration = if data.contains("[plugins.backup") {
            ""
        } else {
            "[plugins.backup]\n"
        };
        let err = resolve_error(&format!(
            "{declaration}[resources.job]\ntype = 'backup.job'\n{data}"
        ));
        assert_eq!(err.to_string(), message, "{data}");
    }
}

#[test]
fn explicit_bindings_cannot_hide_a_capability_provided_by_the_same_plugin() {
    for binding in ["path = '/bin/python'", "resource = 'py'"] {
        let data = format!(
            r#"
[plugins.backup.runtimes]
python = {{ {binding} }}
[plugins.python]

[resources.job]
type = "backup.job"
provides = ["python"]

[resources.py]
type = "python.install"
"#
        );
        assert!(
            matches!(resolve_error(&data), Error::SelfProvided { .. }),
            "{binding}"
        );
    }
}

#[test]
fn bindings_that_the_plugin_does_not_require_are_errors() {
    // The misspelled name is reported instead of the missing provider, and
    // instead of any problems with what it is bound to.
    for binding in [
        "path = '/bin/python3'",
        "path = '$UNSET'",
        "resource = 'missing'",
    ] {
        let err = resolve_error(&format!(
            "[plugins.backup.runtimes]\npyton = {{ {binding} }}\n[resources.job]\ntype = 'backup.job'"
        ));
        assert_eq!(
            err.to_string(),
            r#"plugin "backup" binds runtime "pyton", which it does not require; it requires "python""#,
            "{binding}"
        );
    }

    let message = resolve_error(
        "[plugins.file.runtimes]\nnode = { path = '/bin/node' }\n[resources.app]\ntype = 'file.link'",
    )
    .to_string();
    assert_eq!(
        message,
        r#"plugin "file" binds runtime "node", which it does not require; it requires no runtimes"#
    );
}

#[test]
fn required_runtime_paths_expand_after_overrides() {
    let data = r#"
[plugins.backup.runtimes]
python = { path = "$UNSET" }
[[override.plugins.backup]]
when = { os = "linux" }
runtimes = { python = { path = "~/$DIR/${EXE}" } }
[resources.job]
type = "backup.job"
"#;
    with_home(data, Some(Path::new("/home/u")), |config, plugins| {
        let var = |name: &str| match name {
            "DIR" => Some(OsString::from("bin")),
            "EXE" => Some(OsString::from("python3")),
            _ => None,
        };
        let plan = resolve(config, plugins, var).unwrap();
        assert_eq!(
            plan.plugins()["backup"].runtimes()["python"],
            Runtime::Path(PathBuf::from("/home/u/bin/python3"))
        );
    });
}

#[test]
fn invalid_required_runtime_paths_are_errors() {
    for (path, reason) in [
        ("", r#"plugin "backup" runtime "python" path "" is empty"#),
        (
            "$EMPTY",
            r#"plugin "backup" runtime "python" path "$EMPTY" expands to an empty path"#,
        ),
        ("$UNSET", r#"environment variable "UNSET" is not set"#),
        ("~/python", "home directory is not known"),
    ] {
        let data = format!(
            "[plugins.backup.runtimes]\npython = {{ path = '{path}' }}\n[resources.job]\ntype = 'backup.job'"
        );
        with_config(&data, |config, plugins| {
            let var = |name: &str| (name == "EMPTY").then(OsString::new);
            let err = resolve(config, plugins, var).unwrap_err();
            assert!(err.to_string().ends_with(reason), "{path}: {err}");
        });
    }
}

#[test]
fn required_bindings_to_unusable_resources_are_errors() {
    for (target, reason) in [
        ("", "is not defined"),
        (
            "[resources.py]\ntype = 'python.install'\nenable = false",
            "is disabled",
        ),
        (
            "[resources.py]\ntype = 'python.install'\nwhen = { os = 'macos' }",
            "is excluded by `when` on x86_64-linux",
        ),
    ] {
        let data = format!(
            "[plugins.backup.runtimes]\npython = {{ resource = 'py' }}\n[resources.job]\ntype = 'backup.job'\n{target}"
        );
        let err = resolve_error(&data);
        assert_eq!(
            err.to_string(),
            format!(r#"plugin "backup" binds runtime "python" to resource "py", which {reason}"#)
        );
    }
}

#[test]
fn required_resource_bindings_use_the_final_overrides() {
    assert_runtimes(
        r#"
[plugins.backup.runtimes]
python = { resource = "missing" }
[plugins.python]
[resources.job]
type = "backup.job"
[resources.py]
type = "python.install"
enable = false

[[override.plugins.backup]]
runtimes = { python = { resource = "py" } }
[[override.resources.py]]
enable = true
"#,
        "backup",
        &[("python", Runtime::Resource("py"))],
        "job",
        &["py"],
    );
}

#[test]
fn runtimes_are_resolved_only_for_plugins_with_enabled_resources() {
    let data = r#"
[plugins.backup.runtimes]
python = { path = "$UNSET" }
[plugins.file]

[resources.app]
type = "file.link"

[resources.job]
type = "backup.job"
enable = false
"#;
    with_config(data, |config, plugins| {
        let plan = resolve(config, plugins, no_env).unwrap();
        assert_eq!(plan.plugins().keys().collect::<Vec<_>>(), [&"file"]);
        assert!(plan.plugins()["file"].runtimes().is_empty());
    });
}

#[test]
fn plan_connects_runnable_resources_and_their_plugins() {
    // `off` keeps `link-skipped` and `site` from running, so the plugin `web`
    // is not needed and they are not dependents of the resources that run.
    let data = r#"
[plugins.backup]
[plugins.file]
[plugins.python]
[plugins.web.runtimes]
node = { path = "/bin/node" }

[resources.job-a]
type = "backup.job"

[resources.job-b]
type = "backup.job"
depends-on = ["job-a", "py"]

[resources.link]
type = "file.link"

[resources.link-skipped]
type = "file.link"
depends-on = ["link", "off"]

[resources.off]
type = "file.link"
enable = false

[resources.py]
type = "python.install"
depends-on = ["link"]

[resources.site]
type = "web.site"
depends-on = ["off"]
"#;
    with_config(data, |config, plugins| {
        let plan = resolve(config, plugins, no_env).unwrap();

        let names: Vec<_> = plan
            .plugins()
            .iter()
            .map(|(name, p)| (*name, p.plugin().name()))
            .collect();
        assert_eq!(
            names,
            [("backup", "backup"), ("file", "file"), ("python", "python")]
        );
        assert_eq!(
            plan.plugins()["backup"].runtimes(),
            &BTreeMap::from([("python", Runtime::Resource("py"))])
        );

        assert_eq!(plan.resources().len(), 7);
        let edges: Vec<_> = plan
            .resources()
            .iter()
            .filter_map(|(name, resource)| match resource {
                Resource::Runnable(r) => Some((
                    *name,
                    r.dependencies().iter().copied().collect::<Vec<_>>(),
                    r.dependents().iter().copied().collect::<Vec<_>>(),
                )),
                Resource::Skipped(_) => None,
            })
            .collect();
        assert_eq!(
            edges,
            [
                ("job-a", vec!["py"], vec!["job-b"]),
                ("job-b", vec!["job-a", "py"], vec![]),
                ("link", vec![], vec!["py"]),
                ("py", vec!["link"], vec!["job-a", "job-b"]),
            ]
        );
    });
}

#[test]
fn skipped_providers_skip_the_resources_that_need_them() {
    // `py` is skipped because of `off`. `direct` has it as an explicit
    // dependency too, and `after` depends on it only through `job`.
    assert_skips(
        r#"
[plugins.backup]
[plugins.file]
[plugins.python]

[resources.after]
type = "file.link"
depends-on = ["job"]
params = { value = "$UNSET" }

[resources.direct]
type = "backup.job"
depends-on = ["py"]

[resources.job]
type = "backup.job"
params = { value = "$UNSET" }

[resources.off]
type = "file.link"
enable = false

[resources.py]
type = "python.install"
depends-on = ["off"]
"#,
        &[
            ("after", Some(SkipReason::Dependency("job"))),
            ("direct", Some(SkipReason::Dependency("py"))),
            (
                "job",
                Some(SkipReason::Runtime {
                    capability: "python",
                    resource: "py",
                }),
            ),
            ("off", Some(SkipReason::Disabled)),
            ("py", Some(SkipReason::Dependency("off"))),
        ],
    );
}

#[test]
fn binding_to_a_resource_of_a_disabled_plugin_skips_dependents() {
    // The type may provide `python`, but it is not known.
    assert_skips(
        r#"
[plugins.backup.runtimes]
python = { resource = "py" }
[plugins.python]
enable = false

[resources.job]
type = "backup.job"

[resources.py]
type = "python.install"
"#,
        &[
            (
                "job",
                Some(SkipReason::Runtime {
                    capability: "python",
                    resource: "py",
                }),
            ),
            ("py", Some(SkipReason::PluginDisabled("python"))),
        ],
    );
}
