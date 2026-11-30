use super::*;

pub(super) fn fake_env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| OsString::from(v))
    }
}

fn config(data: &str, opts: &LoadOptions, vars: &[(&str, &str)]) -> Result<Config> {
    Config::new(data, Path::new("reginald.toml"), opts, fake_env(vars))
}

const DEBUG_FILE: &str = r#"log-level = "debug""#;

#[test]
fn log_level_defaults_to_warn() {
    assert_eq!(
        config("", &LoadOptions::default(), &[]).unwrap().log_level,
        LevelFilter::Warn
    );
}

#[test]
fn log_level_is_read_from_file() {
    assert_eq!(
        config(DEBUG_FILE, &LoadOptions::default(), &[])
            .unwrap()
            .log_level,
        LevelFilter::Debug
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
        log_level: Some(LevelFilter::Info),
        ..LoadOptions::default()
    };
    assert_eq!(
        config(DEBUG_FILE, &opts, &[]).unwrap().log_level,
        LevelFilter::Info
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
