use std::{ffi::OsString, fs};

use tempfile::TempDir;

use super::*;
use crate::{
    config::LoadOptions,
    host::{Arch, Host, Os},
    plugin, version,
};

const HOST: Host = Host::new(Arch::X86_64, Os::Linux);

/// Loads `data` as the config file with the plugins `file`, which has the types
/// `copy` and `link`, `python`, whose type `install` provides `pip` and
/// `python`, and `empty`, which has no types, and passes them to `check`.
fn with_config<T>(data: &str, check: impl FnOnce(&Config, &[Plugin]) -> T) -> T {
    let dir = TempDir::new().unwrap();
    for (name, resources) in [
        ("file", "copy = {}, link = {}"),
        ("python", "install = { provides = ['python', 'pip'] }"),
        ("empty", ""),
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
    let config = config::load(&opts, HOST, no_env, None).unwrap();
    let plugins = plugin::collect(config.plugins(), config.plugin_path(), HOST).unwrap();
    check(&config, &plugins)
}

fn no_env(_: &str) -> Option<OsString> {
    None
}

/// Asserts the skip reason of every resource, `None` meaning that it can run.
fn assert_skips(data: &str, expected: &[(&str, Option<SkipReason>)]) {
    with_config(data, |config, plugins| {
        let resources = resolve(config, plugins, no_env).unwrap();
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
        let resources = resolve(config, plugins, no_env).unwrap();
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
        let resources = resolve(config, plugins, var).unwrap();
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
                let resources = resolve(config, collected_file, no_env).unwrap();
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

#[test]
fn propagation_terminates_with_cycles() {
    assert_skips(
        r#"
[plugins.file]

[resources.a]
type = "file.link"
depends-on = ["b"]

[resources.b]
type = "file.link"
depends-on = ["a", "off"]

[resources.off]
type = "file.link"
enable = false

[resources.x]
type = "file.link"
depends-on = ["y"]

[resources.y]
type = "file.link"
depends-on = ["x"]
"#,
        &[
            ("a", Some(SkipReason::Dependency("b"))),
            ("b", Some(SkipReason::Dependency("off"))),
            ("off", Some(SkipReason::Disabled)),
            ("x", None),
            ("y", None),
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
        let resources = resolve(config, plugins, no_env).unwrap();
        let Resource::Runnable(app) = &resources["app"] else {
            panic!("unexpected: {resources:?}");
        };
        assert_eq!(
            app.provides(),
            &BTreeSet::from(["pip", "python", "ruff", "uv"])
        );
    });
}
