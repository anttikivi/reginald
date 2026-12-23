use super::*;
use crate::host::{Arch, Host, Os};

pub(super) fn fake_env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| OsString::from(v))
    }
}

const HOME: &str = "/home/u";

const LINUX_X86_64: Host = Host::new(Arch::X86_64, Os::Linux);
const MACOS_AARCH64: Host = Host::new(Arch::Aarch64, Os::Macos);
const WINDOWS_X86_64: Host = Host::new(Arch::X86_64, Os::Windows);

fn config_for(data: &str, opts: &LoadOptions, host: Host, vars: &[(&str, &str)]) -> Result<Config> {
    let raw = RawConfig::parse(data, Path::new("reginald.toml"))?;
    Config::new(raw, opts, host, fake_env(vars), Some(Path::new(HOME)))
}

fn config(data: &str, opts: &LoadOptions, vars: &[(&str, &str)]) -> Result<Config> {
    config_for(data, opts, LINUX_X86_64, vars)
}

const DEBUG_FILE: &str = r#"log-level = "debug""#;

#[test]
fn jobs_defaults_to_available_parallelism() {
    let cfg = config("", &LoadOptions::default(), &[]).unwrap();
    assert_eq!(cfg.jobs(), default_jobs());
    assert_ne!(cfg.jobs(), 0);
}

#[test]
fn jobs_accepts_only_values_in_range() {
    let opts = LoadOptions::default();
    for jobs in [0, 256] {
        assert_eq!(
            config(&format!("jobs = {jobs}"), &opts, &[])
                .unwrap()
                .jobs(),
            jobs
        );
    }
    for jobs in [-1, i128::MAX] {
        assert!(config(&format!("jobs = {jobs}"), &opts, &[]).is_err());
        assert!(config(&format!("[[override.global]]\njobs = {jobs}"), &opts, &[]).is_err());
    }
}

#[test]
fn log_level_defaults_to_warn() {
    assert_eq!(
        config("", &LoadOptions::default(), &[]).unwrap().log_level,
        LevelFilter::WARN
    );
}

#[test]
fn log_level_is_read_from_file() {
    assert_eq!(
        config(DEBUG_FILE, &LoadOptions::default(), &[])
            .unwrap()
            .log_level,
        LevelFilter::DEBUG
    );
}

#[test]
fn log_level_load_option_overrides_file() {
    let opts = LoadOptions {
        log_level: Some(LevelFilter::INFO),
        ..LoadOptions::default()
    };
    assert_eq!(
        config(DEBUG_FILE, &opts, &[]).unwrap().log_level,
        LevelFilter::INFO
    );
}

const PLUGIN_PATH_FILE: &str = r#"plugin-path = ["file"]"#;

#[cfg(not(windows))]
#[test]
fn plugin_path_default_to_platform_dirs() {
    let vars = [("XDG_DATA_HOME", "/xdg")];
    let cfg = config("", &LoadOptions::default(), &vars).unwrap();
    let dirs = cfg.plugin_path();
    assert_eq!(
        dirs,
        paths::default_plugin_path(fake_env(&vars), Some(Path::new(HOME)))
    );
    assert_eq!(dirs.first(), Some(&PathBuf::from("/xdg/reginald/plugins")));

    let without_xdg = config("", &LoadOptions::default(), &[]).unwrap();
    assert_eq!(
        without_xdg.plugin_path().first(),
        Some(&Path::new(HOME).join(".local/share/reginald/plugins"))
    );
}

#[cfg(windows)]
#[test]
fn plugin_path_default_to_platform_dirs() {
    let cfg = config("", &LoadOptions::default(), &[]).unwrap();
    let dirs = cfg.plugin_path();
    assert_eq!(dirs, paths::default_plugin_path(known_folder::path));
    assert!(
        !dirs.is_empty(),
        "expected at least one default plugin directory"
    );
}

#[test]
fn plugin_path_are_read_from_file() {
    let cfg = config(PLUGIN_PATH_FILE, &LoadOptions::default(), &[]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("file")]);
}

#[test]
fn empty_plugin_path_in_file_are_kept() {
    let cfg = config("plugin-path = []", &LoadOptions::default(), &[]).unwrap();
    assert_eq!(cfg.plugin_path(), Vec::<PathBuf>::new());
}

#[test]
fn empty_paths_are_errors() {
    for (data, message) in [
        (r#"plugin-path = """#, r#"plugin-path entry "" is empty"#),
        (
            r#"plugin-path = ["foo", ""]"#,
            r#"plugin-path entry "" is empty"#,
        ),
        (
            r#"plugin-path = "$EMPTY""#,
            r#"plugin-path entry "$EMPTY" expands to an empty path"#,
        ),
        (
            "[[override.global]]\nplugin-path = ''",
            r#"plugin-path entry "" is empty"#,
        ),
        (
            "[plugins.file]\npath = ''",
            r#"plugin "file" path "" is empty"#,
        ),
        (
            "[plugins.file]\npath = '${EMPTY}'",
            r#"plugin "file" path "${EMPTY}" expands to an empty path"#,
        ),
        (
            "[plugins.file.runtimes]\npython = { path = '' }",
            r#"plugin "file" runtime "python" path "" is empty"#,
        ),
        (
            "[plugins.file.runtimes]\npython = { path = '$EMPTY$EMPTY' }",
            r#"plugin "file" runtime "python" path "$EMPTY$EMPTY" expands to an empty path"#,
        ),
    ] {
        let err = config(data, &LoadOptions::default(), &[("EMPTY", "")]).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{data}: {err:?}");
        assert!(err.to_string().contains(message), "{data}: {err}");
    }
}

#[test]
fn only_the_final_paths_are_checked_for_being_empty() {
    let data = r#"
plugin-path = ""

[plugins.file]
path = ""
runtimes = { python = { path = "" } }

[plugins.win]
when = { os = "windows" }
path = ""

[[override.global]]
replace = true
plugin-path = "."

[[override.plugins.file]]
path = "$EMPTY/file"
runtimes = { python = { path = "/bin/python3" } }
"#;
    let cfg = config(data, &LoadOptions::default(), &[("EMPTY", "")]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from(".")]);
    let plugin = &cfg.plugins()["file"];
    assert_eq!(plugin.path(), Some(Path::new("/file")));
    assert_eq!(
        plugin.runtimes()["python"],
        Binding::Path(PathBuf::from("/bin/python3"))
    );
}

#[test]
fn plugin_path_load_option_overrides_file() {
    let opts = LoadOptions {
        plugin_path: Some(vec![PathBuf::from("opt")]),
        ..LoadOptions::default()
    };
    let cfg = config(PLUGIN_PATH_FILE, &opts, &[]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("opt")]);
}

#[test]
fn plugin_path_entries_expand_tilde_and_variables() {
    let data = r#"plugin-path = ["~/plugins", "$EXTRA/plugins"]"#;
    let cfg = config(data, &LoadOptions::default(), &[("EXTRA", "/opt")]).unwrap();
    assert_eq!(
        cfg.plugin_path(),
        [
            PathBuf::from("/home/u/plugins"),
            PathBuf::from("/opt/plugins"),
        ]
    );
}

#[test]
fn plugin_path_load_option_skips_file_expansion() {
    let opts = LoadOptions {
        plugin_path: Some(vec![PathBuf::from("opt")]),
        ..LoadOptions::default()
    };
    let cfg = config(r#"plugin-path = "$UNSET""#, &opts, &[]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("opt")]);
}

#[test]
fn plugin_with_path_and_runtimes_is_parsed() {
    let data = r#"
[plugins.file]
path = "~/$DIR/file"

[plugins.file.runtimes]
python = { path = "/usr/bin/python3" }
node = { resource = "runtime.node" }
"#;
    let cfg = config(data, &LoadOptions::default(), &[("DIR", "plugins")]).unwrap();
    let plugin = cfg.plugins().get("file").unwrap();
    assert_eq!(plugin.path(), Some(Path::new("/home/u/plugins/file")));
    assert_eq!(
        plugin.runtimes().get("python"),
        Some(&Binding::Path(PathBuf::from("/usr/bin/python3")))
    );
    assert_eq!(
        plugin.runtimes().get("node"),
        Some(&Binding::Resource("runtime.node".to_owned()))
    );
}

#[test]
fn runtime_paths_expand_tilde_and_variables() {
    let data = r#"
[plugins.file.runtimes]
python = { path = "~/${DIR}/$EXE" }
node = { resource = "runtime.$EXE" }
"#;
    let cfg = config(
        data,
        &LoadOptions::default(),
        &[("DIR", "bin"), ("EXE", "python3")],
    )
    .unwrap();
    let runtimes = cfg.plugins()["file"].runtimes();
    assert_eq!(
        runtimes["python"],
        Binding::Path(PathBuf::from("/home/u/bin/python3"))
    );
    assert_eq!(
        runtimes["node"],
        Binding::Resource("runtime.$EXE".to_owned())
    );
}

#[test]
fn runtime_paths_expand_after_overrides() {
    let data = r#"
[plugins.file.runtimes]
python = { path = "$UNSET/python" }

[[override.plugins.file]]
when = { os = "linux" }
runtimes = { python = { path = "$BIN/python3" } }
"#;
    let cfg = config_for(
        data,
        &LoadOptions::default(),
        LINUX_X86_64,
        &[("BIN", "/opt/bin")],
    )
    .unwrap();
    assert_eq!(
        cfg.plugins()["file"].runtimes()["python"],
        Binding::Path(PathBuf::from("/opt/bin/python3"))
    );
}

#[test]
fn inactive_plugin_does_not_expand_runtime_paths() {
    let data = r#"
[plugins.win]
when = { os = "windows" }
runtimes = { python = { path = "$UNSET/python" } }
"#;
    let opts = LoadOptions::default();
    let cfg = config_for(data, &opts, LINUX_X86_64, &[]).unwrap();
    assert!(cfg.plugins().is_empty());
    assert!(matches!(
        config_for(data, &opts, WINDOWS_X86_64, &[]),
        Err(Error::VariableExpansion { .. })
    ));
}

#[test]
fn invalid_plugin_and_capability_names_are_rejected() {
    for name in ["", "a.b", "two words", "a/b", "café"] {
        for data in [
            format!("[plugins.{name:?}]\nenable = false"),
            format!("[[override.plugins.{name:?}]]"),
            format!("[plugins.file.runtimes]\n{name:?} = {{ path = '/bin/tool' }}"),
            format!("[resources.app]\ntype = 'file.link'\nprovides = [{name:?}]"),
        ] {
            let err = config(&data, &LoadOptions::default(), &[]).unwrap_err();
            assert!(matches!(err, Error::Invalid(_)), "{data}: {err:?}");
        }
    }
}

#[test]
fn resource_types_require_two_valid_names() {
    for ty in [
        "",
        "file",
        ".link",
        "file.",
        "a.b.c",
        "bad name.link",
        "file.ä",
    ] {
        for data in [
            format!("[resources.app]\ntype = {ty:?}"),
            format!(
                "[resources.app]\ntype = 'file.link'\n[[override.resources.app]]\ntype = {ty:?}"
            ),
        ] {
            let err = config(&data, &LoadOptions::default(), &[]).unwrap_err();
            assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
        }
    }
}

#[test]
fn overrides_cannot_introduce_invalid_capabilities() {
    for data in [
        "[plugins.file]\n[[override.plugins.file]]\nruntimes = { 'bad.name' = { resource = 'app' } }",
        "[resources.app]\ntype = 'file.link'\n[[override.resources.app]]\nprovides = ['bad.name']",
    ] {
        let err = config(data, &LoadOptions::default(), &[]).unwrap_err();
        assert!(err.to_string().contains("bad.name"), "{err}");
    }
}

#[test]
fn names_are_checked_in_disabled_and_excluded_entries_and_overrides() {
    let plugin = "[plugins.file]\n";
    let resource = "[resources.app]\ntype = 'file.link'\n";
    let plugin_override = "[plugins.file]\n[[override.plugins.file]]\n";
    let resource_override = "[resources.app]\ntype = 'file.link'\n[[override.resources.app]]\n";

    for (entry, name, field, message) in [
        (
            plugin,
            r#"plugin "file""#,
            "runtimes = { 'bad.name' = { path = '/bin/tool' } }",
            r#"invalid capability "bad.name" in runtimes"#,
        ),
        (
            plugin,
            r#"plugin "file""#,
            "runtimes = { python = { resource = '' } }",
            r#"empty resource name for runtime "python""#,
        ),
        (
            resource,
            r#"resource "app""#,
            "provides = ['bad.name']",
            r#"invalid capability "bad.name" in provides"#,
        ),
        (
            resource,
            r#"resource "app""#,
            "depends-on = ['']",
            "empty resource name in depends-on",
        ),
    ] {
        let override_entry = if entry == plugin {
            plugin_override
        } else {
            resource_override
        };
        for state in ["", "enable = false\n", "when = { os = 'windows' }\n"] {
            for (table, prefix) in [(entry, ""), (override_entry, "override for ")] {
                let data = format!("{table}{state}{field}");
                let err = config(&data, &LoadOptions::default(), &[]).unwrap_err();
                assert!(matches!(err, Error::Invalid(_)), "{data}: {err:?}");
                let err = err.to_string();
                assert!(
                    err.contains(&format!(": {prefix}{name} has ")),
                    "{data}: {err}"
                );
                assert!(err.contains(message), "{data}: {err}");
            }
        }
    }
}

#[test]
fn disabled_entries_are_not_expanded() {
    let data = r#"
[plugins.file]
enable = false
path = "$UNSET/file"
runtimes = { python = { path = "" }, node = { path = "${" } }

[resources.app]
type = "file.link"
enable = false
depends-on = ["other"]
provides = ["tool"]
params = { name = "$UNSET", value = nan }

[resources.other]
type = "file.link"
"#;
    let opts = LoadOptions::default();
    let cfg = config(data, &opts, &[]).unwrap();
    let plugin = &cfg.plugins()["file"];
    assert!(!plugin.enable(), "plugin should be kept as disabled");
    assert_eq!(plugin.path(), None);
    assert!(plugin.runtimes().is_empty());
    let app = &cfg.resources()["app"];
    assert!(!app.enable, "resource should be kept as disabled");
    assert!(app.params().is_empty());
    assert_eq!(app.depends_on, ["other"]);
    assert_eq!(app.provides, ["tool"]);

    for entry in ["plugins.file", "resources.app"] {
        let enabled = format!("{data}\n[[override.{entry}]]\nenable = true");
        let err = config(&enabled, &opts, &[]).unwrap_err().to_string();
        assert!(err.contains("UNSET"), "{entry}: {err}");
    }
}

#[test]
fn override_disabling_an_entry_skips_its_expansion() {
    let data = r#"
[plugins.file]
path = "$WIN_ONLY/file"

[resources.app]
type = "file.link"
params = { name = "$WIN_ONLY" }

[[override.plugins.file]]
when = { os = "linux" }
enable = false

[[override.resources.app]]
when = { os = "linux" }
enable = false
"#;
    let opts = LoadOptions::default();
    let cfg = config_for(data, &opts, LINUX_X86_64, &[]).unwrap();
    assert!(!cfg.plugins()["file"].enable());
    assert!(!cfg.resources()["app"].enable);
    assert!(config_for(data, &opts, WINDOWS_X86_64, &[]).is_err());
}

#[test]
fn resource_names_and_references_allow_arbitrary_nonempty_strings() {
    let data = r#"
[plugins.File_2-x.runtimes]
Tool_3-x = { resource = "my.app café" }

[resources."my.app café"]
type = "File_2-x.Install_3-y"
provides = ["Tool_3-x"]
"#;
    let cfg = config(data, &LoadOptions::default(), &[]).unwrap();
    assert!(cfg.resources().contains_key("my.app café"));
}

#[test]
fn plugin_when_filters_by_host() {
    let data = r#"
[plugins.all]

[plugins.unix]
when = { os = ["linux", "macos"] }

[plugins.x86]
when = { arch = "x86_64" }

[plugins.mac-arm]
when = { os = "macos", arch = "aarch64" }
"#;
    let keys = |host| -> Vec<String> {
        config_for(data, &LoadOptions::default(), host, &[])
            .unwrap()
            .plugins()
            .keys()
            .cloned()
            .collect()
    };

    assert_eq!(keys(LINUX_X86_64), ["all", "unix", "x86"]);
    assert_eq!(keys(MACOS_AARCH64), ["all", "mac-arm", "unix"]);
    assert_eq!(keys(WINDOWS_X86_64), ["all", "x86"]);
}

#[test]
fn inactive_plugin_does_not_expand_path() {
    let data = r#"
[plugins.win]
when = { os = "windows" }
path = "$UNSET/win"
"#;
    let cfg = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert!(
        cfg.plugins().is_empty(),
        "non-matching plugin should be excluded"
    );
}

#[test]
fn override_for_unknown_plugin_is_an_error() {
    let data = r#"
[[override.plugins.missing]]
path = "/tmp/missing"
"#;
    match config(data, &LoadOptions::default(), &[]) {
        Err(Error::UnknownOverride { ty, key }) => {
            assert_eq!(ty, "plugin");
            assert_eq!(key, "missing");
        }
        r => panic!("unexpected result: {r:?}"),
    }
}

#[test]
fn override_replaces_plugin_path_and_skips_inactive_overrides() {
    let data = r#"
[plugins.file]
path = "~/default"

[[override.plugins.file]]
when = { os = "windows" }
path = "$UNSET_WINDOWS"

[[override.plugins.file]]
when = { os = "linux" }
path = "~/$SUB"
"#;
    let cfg = config_for(
        data,
        &LoadOptions::default(),
        LINUX_X86_64,
        &[("SUB", "lin")],
    )
    .unwrap();
    assert_eq!(cfg.plugins()["file"].path(), Some(Path::new("/home/u/lin")));
}

#[test]
fn override_on_inactive_plugin_is_ignored() {
    let data = r#"
[plugins.file]
when = { os = "macos" }
path = "$UNSET"

[[override.plugins.file]]
when = { os = "linux" }
path = "/linux/file"
"#;
    let cfg = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert!(
        cfg.plugins().is_empty(),
        "overrides should not resurrect an inactive plugin"
    );
}

#[test]
fn global_override_applies_by_specificity_and_respects_load_options() {
    let data = r#"
jobs = 1
log-level = "warn"
plugin-path = ["~/base"]

[[override.global]]
when = { os = ["linux", "macos"] }
jobs = 2
log-level = "info"
plugin-path = "$EXTRA/unix"

[[override.global]]
when = { os = "linux", arch = "x86_64" }
jobs = 512
log-level = "debug"
plugin-path = ["~/linux"]

[[override.global]]
when = { os = "windows" }
jobs = 8
log-level = "trace"
plugin-path = "$UNSET_WINDOWS"
"#;
    let linux = config_for(
        data,
        &LoadOptions::default(),
        LINUX_X86_64,
        &[("EXTRA", "/opt")],
    )
    .unwrap();
    assert_eq!(linux.jobs(), 512);
    assert_eq!(linux.log_level(), LevelFilter::DEBUG);
    assert_eq!(
        linux.plugin_path(),
        [
            PathBuf::from("/home/u/base"),
            PathBuf::from("/opt/unix"),
            PathBuf::from("/home/u/linux"),
        ]
    );

    let opts = LoadOptions {
        jobs: Some(0),
        log_level: Some(LevelFilter::ERROR),
        plugin_path: Some(vec![PathBuf::from("/cli")]),
        ..LoadOptions::default()
    };
    let with_opts = config_for(data, &opts, LINUX_X86_64, &[]).unwrap();
    assert_eq!(with_opts.jobs(), 0);
    assert_eq!(with_opts.log_level(), LevelFilter::ERROR);
    assert_eq!(with_opts.plugin_path(), [PathBuf::from("/cli")]);
}

#[test]
fn global_override_replacing_plugin_path_is_expanded() {
    let data = r#"
plugin-path = ["~/base"]

[[override.global]]
when = { os = "linux" }
replace = "plugin-path"
plugin-path = ["~/only-linux", "$EXTRA/plugins"]
"#;
    let cfg = config_for(
        data,
        &LoadOptions::default(),
        LINUX_X86_64,
        &[("EXTRA", "/opt")],
    )
    .unwrap();
    assert_eq!(
        cfg.plugin_path(),
        [
            PathBuf::from("/home/u/only-linux"),
            PathBuf::from("/opt/plugins"),
        ]
    );
}

#[test]
fn empty_resource_key_is_invalid() {
    let err = config(
        "[resources.\"\"]\ntype = \"file.link\"\n",
        &LoadOptions::default(),
        &[],
    )
    .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "unexpected: {err:?}");
}

#[test]
fn override_for_unknown_resource_is_an_error() {
    let data = r#"
[[override.resources.missing]]
type = "file.copy"
"#;
    match config(data, &LoadOptions::default(), &[]) {
        Err(Error::UnknownOverride { ty, key }) => {
            assert_eq!(ty, "resource");
            assert_eq!(key, "missing");
        }
        r => panic!("unexpected result: {r:?}"),
    }
}

#[test]
fn params_expand_string_values_and_preserve_json_types() {
    let data = r#"
[resources.app]
type = "file.link"
[resources.app.params]
"$KEY" = "~/${DIR}/$$file"
nested = [{ values = ["$VALUE", 42, true, 1.25, -9223372036854775808] }]
empty = {}
list = []
[resources.other]
type = "file.link"
"#;
    let cfg = config(
        data,
        &LoadOptions::default(),
        &[("DIR", "bin"), ("VALUE", "$UNSET")],
    )
    .unwrap();
    let expected = serde_json::json!({
        "$KEY": "~/bin/$file",
        "nested": [{"values": ["$UNSET", 42, true, 1.25, i64::MIN]}],
        "empty": {},
        "list": [],
    });
    assert_eq!(
        cfg.resources()["app"].params(),
        expected.as_object().unwrap()
    );
    assert!(cfg.resources()["other"].params().is_empty());
}

#[test]
fn params_expand_only_after_host_filtering_and_overrides() {
    let data = r#"
[resources.app]
type = "file.link"
params = { name = "$UNSET", count = 3 }

[[override.resources.app]]
when = { os = "linux" }
params = { name = "$NAME" }

[[override.resources.app]]
when = { os = "windows" }
params = { name = "$UNSET" }

[resources.other]
type = "file.link"
when = { os = "windows" }
params = { name = "$UNSET", value = nan }
"#;
    let cfg = config_for(
        data,
        &LoadOptions::default(),
        LINUX_X86_64,
        &[("NAME", "example")],
    )
    .unwrap();
    let params = cfg.resources()["app"].params();
    assert_eq!(params["name"], "example");
    assert_eq!(params["count"], 3);
    assert!(!cfg.resources().contains_key("other"));
}

#[test]
fn invalid_nested_params_report_the_resource_and_location() {
    for (value, reason) in [
        ("1979-05-27", "dates and times"),
        ("07:32:00", "dates and times"),
        ("1979-05-27T07:32:00Z", "dates and times"),
        ("inf", "non-finite"),
        ("-inf", "non-finite"),
        ("nan", "non-finite"),
        (r#""$UNSET""#, "UNSET"),
    ] {
        let data = format!(
            r#"
[resources.app]
type = "file.link"
params = {{ items = [0, {{ key = {value} }}] }}
"#
        );
        let err = config(&data, &LoadOptions::default(), &[])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(r#"resource "app" params["items"][1]["key"]"#),
            "{err}"
        );
        assert!(err.contains(reason), "{err}");
    }
}

#[test]
fn resources_filter_by_host_and_apply_overrides() {
    let data = r#"
[resources.a]
type = "file.copy"

[resources.b]
type = "file.copy"

[resources.app]
type = "file.link"
depends-on = ["a"]
provides = ["p1"]
params = { k1 = "v1" }

[resources.mac-only]
type = "file.copy"
when = { os = "macos" }

[[override.resources.app]]
when = { os = "linux" }
type = "file.copy"
depends-on = ["b"]
provides = ["p2"]
params = { k2 = "v2" }

[[override.resources.mac-only]]
when = { os = "linux" }
type = "file.link"
"#;
    let linux = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(linux.resources().len(), 3);
    assert!(!linux.resources().contains_key("mac-only"));
    let app = &linux.resources()["app"];
    assert_eq!(app.ty, ("file".to_owned(), "copy".to_owned()));
    assert_eq!(app.depends_on, ["a", "b"]);
    assert_eq!(app.provides, ["p1", "p2"]);
    assert_eq!(app.params["k1"].as_str(), Some("v1"));
    assert_eq!(app.params["k2"].as_str(), Some("v2"));
}

#[test]
fn dependencies_on_excluded_resources_are_errors() {
    let data = r#"
[resources.app]
type = "file.link"
depends-on = ["mac-only"]

[resources.mac-only]
type = "file.copy"
when = { os = "macos" }
"#;
    let opts = LoadOptions::default();
    let err = config_for(data, &opts, LINUX_X86_64, &[]).unwrap_err();
    assert!(matches!(err, Error::Invalid(_)));
    let message = err.to_string();
    assert!(
        message.contains(r#"resource "app" depends on "mac-only""#),
        "{message}"
    );
    assert!(
        message.contains("excluded by `when` on x86_64-linux"),
        "{message}"
    );

    let mac = config_for(data, &opts, MACOS_AARCH64, &[]).unwrap();
    assert_eq!(mac.resources()["app"].depends_on, ["mac-only"]);
}

#[test]
fn dependencies_on_undefined_resources_are_errors() {
    let data = r#"
[resources.app]
type = "file.link"
depends-on = ["missing"]
"#;
    let err = config(data, &LoadOptions::default(), &[]).unwrap_err();
    assert!(matches!(err, Error::Invalid(_)));
    assert!(
        err.to_string()
            .contains(r#"resource "app" depends on undefined resource "missing""#),
        "{err}"
    );
}

#[test]
fn disabled_targets_are_allowed_and_inactive_dependents_are_not_checked() {
    let data = r#"
[resources.app]
type = "file.link"
depends-on = ["disabled"]

[resources.disabled]
type = "file.copy"
enable = false
depends-on = ["missing"]

[resources.mac-only]
type = "file.copy"
when = { os = "macos" }
depends-on = ["missing"]
"#;
    let cfg = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(cfg.resources()["app"].depends_on, ["disabled"]);
}

#[test]
fn only_the_final_dependency_list_is_validated() {
    let data = r#"
[resources.app]
type = "file.link"
depends-on = ["missing"]

[[override.resources.app]]
replace = "depends-on"
depends-on = []
"#;
    let cfg = config(data, &LoadOptions::default(), &[]).unwrap();
    assert_eq!(cfg.resources()["app"].depends_on, Vec::<String>::new());

    let data = format!("{data}\n[[override.resources.app]]\ndepends-on = ['other']");
    let err = config(&data, &LoadOptions::default(), &[]).unwrap_err();
    assert!(err.to_string().contains("other"), "{err}");
}

#[test]
fn enable_defaults_to_true_and_is_overridable() {
    let data = r#"
[plugins.default]

[plugins.off]
enable = false

[plugins.off-unchanged]
enable = false

[plugins.turned-off]

[plugins.turned-on]
enable = false

[[override.plugins.off-unchanged]]
path = "/p"

[[override.plugins.turned-off]]
enable = false

[[override.plugins.turned-on]]
enable = true

[resources.default]
type = "a.b"

[resources.off]
type = "a.b"
enable = false

[resources.off-unchanged]
type = "a.b"
enable = false

[resources.turned-off]
type = "a.b"

[resources.turned-on]
type = "a.b"
enable = false

[[override.resources.off-unchanged]]
provides = ["p"]

[[override.resources.turned-off]]
enable = false

[[override.resources.turned-on]]
enable = true
"#;
    let cfg = config(data, &LoadOptions::default(), &[]).unwrap();
    let expected = [
        ("default", true),
        ("off", false),
        ("off-unchanged", false),
        ("turned-off", false),
        ("turned-on", true),
    ];
    let plugins: Vec<_> = cfg
        .plugins()
        .iter()
        .map(|(k, p)| (k.as_str(), p.enable()))
        .collect();
    let resources: Vec<_> = cfg
        .resources()
        .iter()
        .map(|(k, r)| (k.as_str(), r.enable))
        .collect();
    assert_eq!(plugins, expected);
    assert_eq!(resources, expected);
}

#[test]
fn load_reads_and_resolves_config_file() {
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("reginald.toml");
    std::fs::write(
        &file,
        r#"
log-level = "info"
plugin-path = "~/plugins"

[plugins.file]
path = "$PLUGIN_DIR/file"
"#,
    )
    .unwrap();

    let opts = LoadOptions {
        config_file: Some(file),
        ..LoadOptions::default()
    };
    let cfg = load(
        &opts,
        LINUX_X86_64,
        fake_env(&[("PLUGIN_DIR", "/opt")]),
        Some(Path::new(HOME)),
    )
    .unwrap();
    assert_eq!(cfg.log_level(), LevelFilter::INFO);
    assert_eq!(cfg.plugin_path(), [PathBuf::from("/home/u/plugins")]);
    assert_eq!(cfg.plugins()["file"].path(), Some(Path::new("/opt/file")));
}

#[cfg(not(windows))]
#[test]
fn load_searches_config_file_with_the_given_environment_and_home() {
    let dir = tempfile::TempDir::new().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    for (config_dir, jobs) in [(home.join(".config"), 11), (xdg.clone(), 12)] {
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(config_dir.join("reginald.toml"), format!("jobs = {jobs}\n")).unwrap();
    }

    let load_jobs = |vars: &[(&str, &str)], home_dir| {
        load(
            &LoadOptions::default(),
            LINUX_X86_64,
            fake_env(vars),
            home_dir,
        )
        .unwrap()
        .jobs()
    };
    let vars = [("XDG_CONFIG_HOME", xdg.to_str().unwrap())];
    assert_eq!(load_jobs(&[], Some(&home)), 11);
    assert_eq!(load_jobs(&vars, Some(&home)), 12);
    assert_eq!(load_jobs(&vars, None), 12);
}

#[test]
fn unknown_home_is_an_error_only_if_it_is_used() {
    let without_home = |data: &str| {
        let raw = RawConfig::parse(data, Path::new("reginald.toml"))?;
        let opts = LoadOptions::default();
        Config::new(raw, &opts, LINUX_X86_64, fake_env(&[]), None)
    };

    let cfg = without_home("plugin-path = 'plugins'\n[plugins.file]\npath = '/file'").unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("plugins")]);
    assert!(
        without_home("").is_ok(),
        "default plugin path should not require a home directory"
    );

    for data in [
        "plugin-path = '~/plugins'",
        "[plugins.file]\npath = '~/file'",
        "[plugins.file.runtimes]\npython = { path = '~/python' }",
    ] {
        match without_home(data) {
            Err(Error::VariableExpansion { reason, .. }) => {
                assert_eq!(reason, "home directory is not known", "{data}");
            }
            r => panic!("unexpected result for {data}: {r:?}"),
        }
    }
}
