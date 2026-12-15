use std::{env, ffi::OsString, path::PathBuf, result};

use clap::{
    ArgAction, Parser, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use reginald::{config::LoadOptions, log_level};
use thiserror::Error;
use tracing::level_filters::LevelFilter;

type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("failed to parse {name}: {reason}")]
    EnvironmentVariable { name: &'static str, reason: String },
}

#[derive(Debug, Parser)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Path to the config file. Resolved after applying `--chdir`. Default is
    /// to search from the default paths.
    #[arg(short, long = "config", global = true, value_name = "FILE")]
    pub config_file: Option<PathBuf>,

    /// Maximum number of plugins running concurrently. 0 means unlimited.
    #[arg(short, long, global = true, value_name = "N")]
    pub jobs: Option<usize>,

    /// Set the log level.
    #[arg(long, global = true, value_name = "LEVEL", value_parser = level_filter_parser(), conflicts_with_all = ["quiet", "verbose"])]
    pub log_level: Option<LevelFilter>,

    /// Search for plugin from this path. Can be specified multiple times.
    #[arg(short = 'P', long, global = true, value_name = "PATH", action = ArgAction::Append)]
    pub plugin_path: Option<Vec<PathBuf>>,

    /// Only log errors.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Log more information. Specify up to three times to increase the
    /// verbosity.
    #[arg(short, long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Print Reginald version information.
    #[arg(short = 'V', long, global = true)]
    pub version: bool,

    /// Run as if the process was started from the given directory.
    #[arg(short = 'C', long = "chdir", global = true, value_name = "DIR", action = ArgAction::Append)]
    pub working_directories: Vec<PathBuf>,
}

impl Cli {
    pub fn load_options(&self, var: impl Fn(&str) -> Option<OsString>) -> Result<LoadOptions> {
        let config_file = self.config_file.clone().or_else(|| {
            var("REGINALD_CONFIG_FILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        });

        let mut jobs = self.jobs;
        if jobs.is_none() {
            jobs = parse_env(&var, "REGINALD_JOBS", |s| {
                s.parse::<usize>()
                    .map_err(|e| format!("invalid value \"{s}\": {e}"))
            })?;
        }

        let mut level_filter = if self.quiet {
            Some(LevelFilter::ERROR)
        } else {
            match self.verbose {
                0 => self.log_level,
                1 => Some(LevelFilter::INFO),
                2 => Some(LevelFilter::DEBUG),
                _ => Some(LevelFilter::TRACE),
            }
        };

        if level_filter.is_none() {
            level_filter = parse_env(&var, "REGINALD_LOG_LEVEL", log_level::parse)?;
        }

        let plugin_path = self.plugin_path.clone().or_else(|| {
            var("REGINALD_PLUGIN_PATH")
                .filter(|v| !v.is_empty())
                .map(|v| env::split_paths(&v).collect())
        });

        Ok(LoadOptions {
            config_file,
            jobs,
            log_level: level_filter,
            plugin_path,
        })
    }

    /// Returns the directories to change into, in order: the `-C` flags, or
    /// `REGINALD_CHDIR` if none were given.
    pub fn working_directories(&self, var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        if !self.working_directories.is_empty() {
            return self.working_directories.clone();
        }
        var("REGINALD_CHDIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .into_iter()
            .collect()
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Apply the configuration.
    Apply,
    /// List the enabled plugins.
    #[command(aliases = ["ls"])]
    List,
    /// Preview the changes that would be applied.
    Plan,
}

fn parse_env<T>(
    var: impl Fn(&str) -> Option<OsString>,
    name: &'static str,
    parse: impl FnOnce(&str) -> result::Result<T, String>,
) -> Result<Option<T>> {
    let Some(s) = var(name).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };

    #[expect(
        clippy::unnecessary_debug_formatting,
        reason = "`Debug` escapes the invalid bytes, `display` would hide them"
    )]
    let s = s.to_str().ok_or_else(|| Error::EnvironmentVariable {
        name,
        reason: format!("value {s:?} is not valid Unicode"),
    })?;

    parse(s)
        .map(Some)
        .map_err(|reason| Error::EnvironmentVariable { name, reason })
}

fn level_filter_parser() -> impl TypedValueParser<Value = LevelFilter> {
    PossibleValuesParser::new(log_level::NAMES).try_map(|s| log_level::parse(&s))
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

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

    fn load_options(args: &[&str], vars: &[(&str, &str)]) -> Result<LoadOptions> {
        cli(args).load_options(fake_env(vars))
    }

    fn working_dirs(args: &[&str], vars: &[(&str, &str)]) -> Vec<PathBuf> {
        cli(args).working_directories(fake_env(vars))
    }

    #[test]
    fn command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    /// Each `-C` is relative to the previous one, so all of them must be kept
    /// in order. Added as a way to catch any changes in the dependencies that
    /// would break our assumptions in the future.
    #[test]
    fn chdir_flags_keep_their_order() {
        let cli = cli(&["-C", "a", "-C", "b"]);
        assert_eq!(cli.working_directories, [PathBuf::from("a"), "b".into()]);
    }

    #[test]
    fn log_level_flag_is_parsed() {
        let cli = cli(&["--log-level", "debug"]);
        assert_eq!(cli.log_level, Some(LevelFilter::DEBUG));
    }

    #[test]
    fn log_level_flag_is_case_sensitive() {
        assert!(
            Cli::try_parse_from(["reginald", "--log-level", "DEBUG"]).is_err(),
            "uppercase log level flag should be rejected"
        );
    }

    #[test]
    fn defaults_without_flags_or_env() {
        let opts = load_options(&[], &[]).unwrap();
        assert_eq!(working_dirs(&[], &[]), Vec::<PathBuf>::new());
        assert_eq!(opts.config_file, None);
        assert_eq!(opts.jobs, None);
        assert_eq!(opts.log_level, None);
        assert_eq!(opts.plugin_path, None);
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
        let opts = load_options(&["-c", "flag.toml"], &vars).unwrap();
        assert_eq!(opts.config_file, Some("flag.toml".into()));
    }

    #[test]
    fn config_file_env_is_used_without_flag() {
        let vars = [("REGINALD_CONFIG_FILE", "env.toml")];
        let opts = load_options(&[], &vars).unwrap();
        assert_eq!(opts.config_file, Some("env.toml".into()));
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let vars = [
            ("REGINALD_CHDIR", ""),
            ("REGINALD_CONFIG_FILE", ""),
            ("REGINALD_JOBS", ""),
            ("REGINALD_LOG_LEVEL", ""),
            ("REGINALD_PLUGIN_PATH", ""),
        ];
        let opts = load_options(&[], &vars).unwrap();
        assert_eq!(working_dirs(&[], &vars), Vec::<PathBuf>::new());
        assert_eq!(opts.config_file, None);
        assert_eq!(opts.jobs, None);
        assert_eq!(opts.log_level, None);
        assert_eq!(opts.plugin_path, None);
    }

    #[test]
    fn log_level_env_is_used_without_flag() {
        let opts = load_options(&[], &[("REGINALD_LOG_LEVEL", "info")]).unwrap();
        assert_eq!(opts.log_level, Some(LevelFilter::INFO));
    }

    #[test]
    fn log_level_flags_override_env() {
        let vars = [("REGINALD_LOG_LEVEL", "off")];
        for (args, level) in [
            (&["--log-level", "info"][..], LevelFilter::INFO),
            (&["-q"], LevelFilter::ERROR),
            (&["-v"], LevelFilter::INFO),
            (&["-vv"], LevelFilter::DEBUG),
            (&["-vvv"], LevelFilter::TRACE),
        ] {
            let opts = load_options(args, &vars).unwrap();
            assert_eq!(opts.log_level, Some(level), "{args:?}");
        }
    }

    #[test]
    fn verbose_count_saturates_at_trace() {
        let opts = load_options(&["-vvvvv"], &[]).unwrap();
        assert_eq!(opts.log_level, Some(LevelFilter::TRACE));
    }

    #[test]
    fn invalid_log_level_env_is_an_error() {
        let err = load_options(&[], &[("REGINALD_LOG_LEVEL", "loud")]).unwrap_err();
        assert!(
            matches!(
                err,
                Error::EnvironmentVariable {
                    name: "REGINALD_LOG_LEVEL",
                    ..
                }
            ),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn invalid_log_level_env_is_ignored_when_flag_is_given() {
        let vars = [("REGINALD_LOG_LEVEL", "loud")];
        let opts = load_options(&["-v"], &vars).unwrap();
        assert_eq!(opts.log_level, Some(LevelFilter::INFO));
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_log_level_env_is_an_error() {
        use std::os::unix::ffi::OsStringExt;

        let var = |name: &str| {
            (name == "REGINALD_LOG_LEVEL").then(|| OsString::from_vec(b"de\xffbug".to_vec()))
        };
        let err = cli(&[]).load_options(var).unwrap_err();
        assert!(
            matches!(
                err,
                Error::EnvironmentVariable {
                    name: "REGINALD_LOG_LEVEL",
                    ..
                }
            ),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn plugin_path_env_is_used_without_flag() {
        let opts = load_options(&[], &[("REGINALD_PLUGIN_PATH", "env")]).unwrap();
        assert_eq!(opts.plugin_path, Some(vec![PathBuf::from("env")]));
    }

    #[test]
    fn plugin_path_env_is_split_at_path_separators() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let value = format!("a{sep}b");
        let vars = [("REGINALD_PLUGIN_PATH", value.as_str())];
        let opts = load_options(&[], &vars).unwrap();
        assert_eq!(
            opts.plugin_path,
            Some(vec![PathBuf::from("a"), PathBuf::from("b")])
        );
    }

    #[test]
    fn plugin_path_flag_overrides_env() {
        let vars = [("REGINALD_PLUGIN_PATH", "env")];
        let opts = load_options(&["-P", "flag"], &vars).unwrap();
        assert_eq!(opts.plugin_path, Some(vec![PathBuf::from("flag")]));
    }

    #[test]
    fn plugin_path_flag_can_be_repeated() {
        let opts = load_options(&["-P", "a", "--plugin-path", "b"], &[]).unwrap();
        assert_eq!(
            opts.plugin_path,
            Some(vec![PathBuf::from("a"), PathBuf::from("b")])
        );
    }

    #[test]
    fn subcommands_and_aliases_are_parsed() {
        assert!(
            matches!(cli(&["list"]).command, Some(Command::List)),
            "`list` should parse to Command::List"
        );
        assert!(
            matches!(cli(&["ls"]).command, Some(Command::List)),
            "`ls` alias should parse to Command::List"
        );
        let apply = cli(&["apply", "-j", "4"]);
        assert!(matches!(apply.command, Some(Command::Apply)));
        assert_eq!(apply.jobs, Some(4));
        assert!(matches!(cli(&["plan"]).command, Some(Command::Plan)));
    }

    #[test]
    fn jobs_flag_is_global_and_overrides_invalid_env() {
        let vars = [("REGINALD_JOBS", "invalid")];
        assert_eq!(
            load_options(&["-j", "0", "apply"], &vars).unwrap().jobs,
            Some(0)
        );
        assert_eq!(
            load_options(&["list", "--jobs", "256"], &vars)
                .unwrap()
                .jobs,
            Some(256)
        );
        assert!(Cli::try_parse_from(["reginald", "apply", "-j", "-1"]).is_err());
    }

    #[test]
    fn jobs_env_is_checked_for_every_subcommand() {
        for command in ["apply", "list", "plan"] {
            let opts = load_options(&[command], &[("REGINALD_JOBS", "512")]).unwrap();
            assert_eq!(opts.jobs, Some(512));
            let overflow = format!("{}0", usize::MAX);
            for value in ["-1", &overflow, "invalid"] {
                assert!(matches!(
                    load_options(&[command], &[("REGINALD_JOBS", value)]),
                    Err(Error::EnvironmentVariable {
                        name: "REGINALD_JOBS",
                        ..
                    })
                ));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_jobs_env_is_an_error() {
        use std::os::unix::ffi::OsStringExt;

        let result = cli(&["apply"])
            .load_options(|name| (name == "REGINALD_JOBS").then(|| OsString::from_vec(vec![0xff])));
        assert!(matches!(
            result,
            Err(Error::EnvironmentVariable {
                name: "REGINALD_JOBS",
                ..
            })
        ));
    }

    #[test]
    fn conflicting_verbosity_flags_are_rejected() {
        for args in [
            &["reginald", "-q", "-v"][..],
            &["reginald", "--log-level", "info", "-v"],
            &["reginald", "--log-level", "info", "-q"],
        ] {
            assert!(
                Cli::try_parse_from(args).is_err(),
                "conflicting flags {args:?} should be rejected"
            );
        }
    }
}
