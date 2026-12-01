use super::*;

pub(super) fn fake_env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| OsString::from(v))
    }
}

const HOME: &str = "/home/u";

const LINUX_X86_64: Host = Host {
    arch: Arch::X86_64,
    os: Os::Linux,
};
const MACOS_AARCH64: Host = Host {
    arch: Arch::Aarch64,
    os: Os::Macos,
};
const WINDOWS_X86_64: Host = Host {
    arch: Arch::X86_64,
    os: Os::Windows,
};

fn config_for(data: &str, opts: &LoadOptions, host: Host, vars: &[(&str, &str)]) -> Result<Config> {
    let raw = RawConfig::parse(data, Path::new("reginald.toml"))?;
    Config::new(raw, opts, host, fake_env(vars), Path::new(HOME))
}

fn config(data: &str, opts: &LoadOptions, vars: &[(&str, &str)]) -> Result<Config> {
    config_for(data, opts, LINUX_X86_64, vars)
}

const DEBUG_FILE: &str = r#"log-level = "debug""#;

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
fn invalid_log_level_in_file_is_a_parse_error() {
    for data in [r#"log-level = "loud""#, r#"log-level = "DEBUG""#] {
        let err = config(data, &LoadOptions::default(), &[]).unwrap_err();
        assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
    }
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
        paths::default_plugin_path(fake_env(&vars), env::home_dir())
    );
    assert_eq!(dirs.first(), Some(&PathBuf::from("/xdg/reginald/plugins")));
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
fn plugin_path_load_option_overrides_file() {
    let opts = LoadOptions {
        plugin_path: Some(vec![PathBuf::from("opt")]),
        ..LoadOptions::default()
    };
    let cfg = config(PLUGIN_PATH_FILE, &opts, &[]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("opt")]);
}

#[test]
fn single_plugin_path_string_is_read_from_file() {
    let cfg = config(r#"plugin-path = "file""#, &LoadOptions::default(), &[]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("file")]);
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
fn invalid_plugin_path_type_is_a_parse_error() {
    let err = config("plugin-path = 42", &LoadOptions::default(), &[]).unwrap_err();
    assert!(matches!(err, Error::Parse { .. }), "unexpected: {err:?}");
}

#[test]
fn unknown_top_level_field_is_a_parse_error() {
    let err = config("unknown = true", &LoadOptions::default(), &[]).unwrap_err();
    assert!(matches!(err, Error::Parse { .. }), "unexpected: {err:?}");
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
fn empty_plugin_key_is_invalid() {
    let err = config("[plugins.\"\"]\n", &LoadOptions::default(), &[]).unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "unexpected: {err:?}");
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
fn when_rejects_invalid_conditions() {
    let cases = [
        "[plugins.a]\nwhen = { os = [] }",
        "[plugins.a]\nwhen = { arch = [] }",
        "[plugins.a]\nwhen = { os = \"bsd\" }",
        "[plugins.a]\nwhen = { arch = \"riscv64\" }",
        "[plugins.a]\nwhen = { extra = \"x\" }",
    ];
    for data in cases {
        let err = config(data, &LoadOptions::default(), &[]).unwrap_err();
        assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
    }
}

#[test]
fn when_listing_all_values_has_full_size() {
    let data = r#"
[plugins.file]
path = "base"

[[override.plugins.file]]
when = { os = "linux" }
path = "linux"

[[override.plugins.file]]
when = { os = ["linux", "macos", "windows"], arch = ["aarch64", "x86_64"] }
path = "all-explicit"
"#;
    let linux = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(linux.plugins()["file"].path(), Some(Path::new("linux")));

    let mac = config_for(data, &LoadOptions::default(), MACOS_AARCH64, &[]).unwrap();
    assert_eq!(
        mac.plugins()["file"].path(),
        Some(Path::new("all-explicit"))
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
fn overrides_apply_from_least_to_most_specific() {
    let data = r#"
[plugins.file]

[[override.plugins.file]]
when = { os = "linux", arch = "x86_64" }
path = "exact"

[[override.plugins.file]]
when = { os = "linux" }
path = "os-only"

[[override.plugins.file]]
when = { arch = "x86_64" }
path = "arch-only"

[[override.plugins.file]]
when = { os = ["linux", "macos"] }
path = "two-os"

[[override.plugins.file]]
path = "unconditional"
"#;
    let exact = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(exact.plugins()["file"].path(), Some(Path::new("exact")));

    let linux_arm = Host {
        arch: Arch::Aarch64,
        os: Os::Linux,
    };
    let os_only = config_for(data, &LoadOptions::default(), linux_arm, &[]).unwrap();
    assert_eq!(os_only.plugins()["file"].path(), Some(Path::new("os-only")));

    let win = config_for(data, &LoadOptions::default(), WINDOWS_X86_64, &[]).unwrap();
    assert_eq!(win.plugins()["file"].path(), Some(Path::new("arch-only")));

    let mac = config_for(data, &LoadOptions::default(), MACOS_AARCH64, &[]).unwrap();
    assert_eq!(mac.plugins()["file"].path(), Some(Path::new("two-os")));

    let win_arm = Host {
        arch: Arch::Aarch64,
        os: Os::Windows,
    };
    let fallback = config_for(data, &LoadOptions::default(), win_arm, &[]).unwrap();
    assert_eq!(
        fallback.plugins()["file"].path(),
        Some(Path::new("unconditional"))
    );
}

#[test]
fn overrides_with_equal_specificity_apply_in_file_order() {
    let data = r#"
[plugins.file]

[[override.plugins.file]]
when = { os = "linux" }
path = "first"

[[override.plugins.file]]
when = { os = "linux" }
path = "second"
"#;
    let cfg = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(cfg.plugins()["file"].path(), Some(Path::new("second")));
}

#[test]
fn override_merges_and_replaces_runtimes() {
    let data = r#"
[plugins.file]
path = "base"

[plugins.file.runtimes]
a = { path = "/a" }
b = { path = "/b-old" }

[[override.plugins.file]]
when = { os = ["linux", "macos"] }
runtimes = { b = { path = "/b-new" }, c = { resource = "r.c" } }

[[override.plugins.file]]
when = { os = "linux", arch = "x86_64" }
replace = true
runtimes = { d = { path = "/d" } }

[[override.plugins.file]]
when = { os = "macos" }
replace = true
"#;
    let mac = config_for(data, &LoadOptions::default(), MACOS_AARCH64, &[]).unwrap();
    let mac_plugin = &mac.plugins()["file"];
    assert_eq!(mac_plugin.path(), Some(Path::new("base")));
    assert_eq!(
        mac_plugin.runtimes(),
        &BTreeMap::from([
            ("a".to_owned(), Binding::Path(PathBuf::from("/a"))),
            ("b".to_owned(), Binding::Path(PathBuf::from("/b-new"))),
            ("c".to_owned(), Binding::Resource("r.c".to_owned())),
        ])
    );

    let linux = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    let linux_plugin = &linux.plugins()["file"];
    assert_eq!(linux_plugin.path(), Some(Path::new("base")));
    assert_eq!(
        linux_plugin.runtimes(),
        &BTreeMap::from([("d".to_owned(), Binding::Path(PathBuf::from("/d")))])
    );
}

#[test]
fn override_plugin_replace_accepts_field_name_list_and_false() {
    let data = r#"
[plugins.file]
[plugins.file.runtimes]
a = { path = "/a" }

[[override.plugins.file]]
when = { os = "linux" }
replace = false
runtimes = { b = { path = "/b" } }

[[override.plugins.file]]
when = { os = "macos" }
replace = "runtimes"
runtimes = { c = { path = "/c" } }

[[override.plugins.file]]
when = { os = "windows" }
replace = ["runtimes"]
runtimes = { d = { path = "/d" } }
"#;
    let linux = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(
        linux.plugins()["file"].runtimes(),
        &BTreeMap::from([
            ("a".to_owned(), Binding::Path(PathBuf::from("/a"))),
            ("b".to_owned(), Binding::Path(PathBuf::from("/b"))),
        ])
    );

    let mac = config_for(data, &LoadOptions::default(), MACOS_AARCH64, &[]).unwrap();
    assert_eq!(
        mac.plugins()["file"].runtimes(),
        &BTreeMap::from([("c".to_owned(), Binding::Path(PathBuf::from("/c")))])
    );

    let win = config_for(data, &LoadOptions::default(), WINDOWS_X86_64, &[]).unwrap();
    assert_eq!(
        win.plugins()["file"].runtimes(),
        &BTreeMap::from([("d".to_owned(), Binding::Path(PathBuf::from("/d")))])
    );
}

#[test]
fn global_override_applies_by_specificity_and_respects_load_options() {
    let data = r#"
log-level = "warn"
plugin-path = ["~/base"]

[[override.global]]
when = { os = ["linux", "macos"] }
log-level = "info"
plugin-path = "$EXTRA/unix"

[[override.global]]
when = { os = "linux", arch = "x86_64" }
log-level = "debug"
plugin-path = ["~/linux"]

[[override.global]]
when = { os = "windows" }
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
        log_level: Some(LevelFilter::ERROR),
        plugin_path: Some(vec![PathBuf::from("/cli")]),
        ..LoadOptions::default()
    };
    let with_opts = config_for(data, &opts, LINUX_X86_64, &[]).unwrap();
    assert_eq!(with_opts.log_level(), LevelFilter::ERROR);
    assert_eq!(with_opts.plugin_path(), [PathBuf::from("/cli")]);
}

#[test]
fn global_override_replaces_or_sets_plugin_path() {
    let data = r#"
plugin-path = ["~/base"]

[[override.global]]
when = { os = "linux" }
replace = "plugin-path"
plugin-path = "~/only-linux"

[[override.global]]
when = { os = "macos" }
replace = ["plugin-path"]
plugin-path = []

[[override.global]]
when = { os = "windows" }
replace = []
plugin-path = "~/extra"
"#;
    let linux = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(linux.plugin_path(), [PathBuf::from("/home/u/only-linux")]);

    let mac = config_for(data, &LoadOptions::default(), MACOS_AARCH64, &[]).unwrap();
    assert_eq!(mac.plugin_path(), Vec::<PathBuf>::new());

    let win = config_for(data, &LoadOptions::default(), WINDOWS_X86_64, &[]).unwrap();
    assert_eq!(
        win.plugin_path(),
        [
            PathBuf::from("/home/u/base"),
            PathBuf::from("/home/u/extra"),
        ]
    );

    let no_base = r#"
[[override.global]]
when = { os = "linux" }
plugin-path = "~/from-override"
"#;
    let cfg = config_for(no_base, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    assert_eq!(cfg.plugin_path(), [PathBuf::from("/home/u/from-override")]);
}

#[test]
fn resource_override_supports_per_field_replace_and_type() {
    let data = r#"
[resources.app]
type = "file.link"
depends-on = ["a"]
provides = ["p1"]
params = { k1 = "v1", k2 = "old" }

[[override.resources.app]]
when = { os = "linux" }
replace = "depends-on"
depends-on = ["b"]
provides = ["p2"]
params = { k2 = "new", k3 = "v3" }
type = "file.copy"

[[override.resources.app]]
when = { os = "macos" }
replace = ["depends-on", "provides"]
depends-on = ["m"]
provides = ["pm"]
params = { k3 = "mac" }

[[override.resources.app]]
when = { os = "windows" }
replace = true
depends-on = ["w"]
provides = ["pw"]
params = { only = "win" }
"#;
    let linux = config_for(data, &LoadOptions::default(), LINUX_X86_64, &[]).unwrap();
    let linux_app = &linux.resources()["app"];
    assert_eq!(linux_app.ty, ("file".to_owned(), "copy".to_owned()));
    assert_eq!(linux_app.depends_on, ["b"]);
    assert_eq!(linux_app.provides, ["p1", "p2"]);
    assert_eq!(linux_app.params["k1"].as_str(), Some("v1"));
    assert_eq!(linux_app.params["k2"].as_str(), Some("new"));
    assert_eq!(linux_app.params["k3"].as_str(), Some("v3"));

    let mac = config_for(data, &LoadOptions::default(), MACOS_AARCH64, &[]).unwrap();
    let mac_app = &mac.resources()["app"];
    assert_eq!(mac_app.ty, ("file".to_owned(), "link".to_owned()));
    assert_eq!(mac_app.depends_on, ["m"]);
    assert_eq!(mac_app.provides, ["pm"]);
    assert_eq!(mac_app.params["k1"].as_str(), Some("v1"));
    assert_eq!(mac_app.params["k2"].as_str(), Some("old"));
    assert_eq!(mac_app.params["k3"].as_str(), Some("mac"));

    let win = config_for(data, &LoadOptions::default(), WINDOWS_X86_64, &[]).unwrap();
    let win_app = &win.resources()["app"];
    assert_eq!(win_app.depends_on, ["w"]);
    assert_eq!(win_app.provides, ["pw"]);
    assert_eq!(win_app.params.len(), 1);
    assert_eq!(win_app.params["only"].as_str(), Some("win"));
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
        let err = config(data, &LoadOptions::default(), &[]).unwrap_err();
        assert!(matches!(err, Error::Parse { .. }), "{data}: {err:?}");
    }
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
        Path::new(HOME),
    )
    .unwrap();
    assert_eq!(cfg.log_level(), LevelFilter::INFO);
    assert_eq!(cfg.plugin_path(), [PathBuf::from("/home/u/plugins")]);
    assert_eq!(cfg.plugins()["file"].path(), Some(Path::new("/opt/file")));
}
