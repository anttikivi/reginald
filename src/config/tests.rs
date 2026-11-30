use clap::Parser;

use super::*;

pub(super) fn fake_env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| OsString::from(v))
    }
}

fn config(data: &str, args: &[&str], vars: &[(&str, &str)]) -> Result<Config> {
    Config::new(data, Path::new("reginald.toml"), &cli(args), fake_env(vars))
}

fn cli(args: &[&str]) -> Cli {
    Cli::try_parse_from(std::iter::once("reginald").chain(args.iter().copied())).unwrap()
}

fn working_dirs(args: &[&str], vars: &[(&str, &str)]) -> Vec<PathBuf> {
    working_directories(&cli(args), fake_env(vars))
}

fn cfg_file(args: &[&str], vars: &[(&str, &str)]) -> Option<PathBuf> {
    config_file(&cli(args), fake_env(vars))
}

#[test]
fn defaults_without_flags_or_env() {
    assert_eq!(working_dirs(&[], &[]), Vec::<PathBuf>::new());
    assert_eq!(cfg_file(&[], &[]), None);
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
        cfg_file(&["-c", "flag.toml"], &vars),
        Some("flag.toml".into())
    );
}

#[test]
fn config_file_env_is_used_without_flag() {
    let vars = [("REGINALD_CONFIG_FILE", "env.toml")];
    assert_eq!(cfg_file(&[], &vars), Some("env.toml".into()));
}

#[test]
fn empty_env_values_are_ignored() {
    let vars = [("REGINALD_CHDIR", ""), ("REGINALD_CONFIG_FILE", "")];
    assert_eq!(working_dirs(&[], &vars), Vec::<PathBuf>::new());
    assert_eq!(cfg_file(&[], &vars), None);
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
    assert_eq!(
        dirs,
        paths::default_plugin_path(fake_env(&vars), env::home_dir())
    );
    assert_eq!(dirs.first(), Some(&PathBuf::from("/xdg/reginald/plugins")));
}

#[cfg(windows)]
#[test]
fn plugin_path_default_to_platform_dirs() {
    let dirs = plugin_path("", &[], &[]);
    assert_eq!(dirs, paths::default_plugin_path(known_folder::path));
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
