use std::{env, ffi::OsString, path::PathBuf, result};

use clap::{
    ArgAction, Args, FromArgMatches, Subcommand, ValueEnum,
    builder::{PossibleValuesParser, TypedValueParser},
    value_parser,
};
use reginald::{config::LoadOptions, log_level};
use thiserror::Error;
use tracing::{info, level_filters::LevelFilter};

type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("failed to parse {name}: {reason}")]
    EnvironmentVariable { name: &'static str, reason: String },
}

#[derive(Debug)]
pub struct Cli {
    pub command: Option<Command>,
    pub options: Options,
}

impl Cli {
    pub fn command() -> clap::Command {
        with_options(Command::augment_subcommands(clap::Command::new(env!(
            "CARGO_PKG_NAME"
        ))))
    }

    pub fn parse() -> Self {
        Self::try_parse_from(env::args_os()).unwrap_or_else(|e| e.exit())
    }

    fn try_parse_from<I, T>(args: I) -> clap::error::Result<Self>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let (options, command) = parse_with(Self::command(), args)?;
        Ok(Self { command, options })
    }
}

#[derive(Args, Debug)]
pub struct Options {
    /// Path to the config file. Resolved after applying `--chdir`. Default is
    /// to search from the default paths.
    #[arg(short, long = "config", value_name = "FILE")]
    pub config_file: Option<PathBuf>,

    /// Maximum number of plugins working concurrently. 0 means unlimited.
    #[arg(short, long, value_name = "N")]
    pub jobs: Option<usize>,

    /// Set the log level.
    #[arg(long, value_name = "LEVEL", value_parser = level_filter_parser(), conflicts_with_all = ["quiet", "verbose"])]
    pub log_level: Option<LevelFilter>,

    /// Search for plugins in this directory. Can be specified multiple times.
    #[arg(short = 'P', long, value_name = "PATH", action = ArgAction::Append)]
    pub plugin_path: Option<Vec<PathBuf>>,

    /// Only log errors.
    #[arg(short, long, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Log more information. Specify up to three times to increase the
    /// verbosity.
    #[arg(short, long, action = ArgAction::Count)]
    pub verbose: u8,

    /// Print Reginald version information.
    #[arg(short = 'V', long)]
    pub version: bool,

    /// Change directory. Can be repeated, with each path relative to the
    /// previous one.
    #[arg(short = 'C', long = "chdir", value_name = "DIR", action = ArgAction::Append)]
    pub working_directories: Vec<PathBuf>,
}

impl Options {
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

        // Empty values are rejected by Clap.
        let plugin_path = self.plugin_path.clone().or_else(|| plugin_path_env(&var));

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
    /// Check the configuration without running any plugins.
    Check,
    /// List the enabled plugins.
    #[command(aliases = ["ls"])]
    List(ListArgs),
    /// Preview the changes that would be applied.
    Plan,
}

#[derive(Args, Debug)]
pub struct ListArgs {
    /// Output format.
    #[arg(long, value_name = "FORMAT", value_enum, default_value_t)]
    pub format: ListFormat,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum ListFormat {
    /// A summary line followed by one tab-separated line per plugin.
    #[default]
    Text,
    /// A JSON array of objects with `name`, `path` and `description`.
    Json,
}

/// Adds [`Options`] to `cmd` and to each of its subcommands.
///
/// Clap's `global = true` overwrites values across a subcommand instead of
/// combining them and it skips conflict and requirement checks between the two
/// levels (clap-rs/clap#1204, #1546, #6562). Instead, the options are defined
/// on every level, and [`parse_with`] moves the ones given before the
/// subcommand to after it, so a single Clap parse sees and validates all of
/// them together.
fn with_options(cmd: clap::Command) -> clap::Command {
    Options::augment_args(cmd).mut_subcommands(Options::augment_args)
}

/// Parses `args` with `cmd`, which must be built with [`with_options`].
///
/// When a subcommand is given, the arguments are reordered from
/// `<bin> <root options> <subcommand> <rest>` to
/// `<bin> <subcommand> <root options> <rest>` and parsed once. The tokens are
/// moved unchanged, and every Clap rule, including the subcommand's own options
/// and positionals, applies across both sides of the subcommand. Errors are
/// reported with the real binary name and the subcommand's usage.
///
/// The moved tokens keep their meaning only if the definitions allow it. For
/// example, a subcommand positional with `allow_hyphen_values` could capture
/// them. The tests check `cmd` for these cases.
fn parse_with<S, I, T>(cmd: clap::Command, args: I) -> clap::error::Result<(Options, Option<S>)>
where
    S: FromArgMatches,
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if let Some(moved) = subcommand_index(&cmd, &args).and_then(|i| args.get_mut(1..=i)) {
        moved.rotate_right(1);
    }

    let mut matches = cmd.try_get_matches_from(args)?;
    let options = match matches.subcommand() {
        Some((_, sub)) => Options::from_arg_matches(sub)?,
        None => Options::from_arg_matches(&matches)?,
    };
    let command = if matches.subcommand_name().is_some() {
        Some(S::from_arg_matches_mut(&mut matches)?)
    } else {
        None
    };
    Ok((options, command))
}

/// Returns the index of the subcommand token in `args` when options are given
/// before it and they can be moved after it.
///
/// The root options are parsed with the real definitions, and everything from
/// the first non-option token onward is captured raw, so the split matches what
/// Clap itself would do. Whenever the split is not certain, for example because
/// the root options fail to parse, the token is not a known subcommand, or a
/// `--` comes before it, this returns `None` and the arguments are parsed as
/// given, which yields Clap's own error or help output.
fn subcommand_index(cmd: &clap::Command, args: &[OsString]) -> Option<usize> {
    let splitter = clap::Command::new(env!("CARGO_PKG_NAME"))
        .args(cmd.get_arguments().cloned())
        .allow_external_subcommands(true)
        .external_subcommand_value_parser(value_parser!(OsString));
    let matches = splitter.try_get_matches_from(args).ok()?;
    let (name, sub) = matches.subcommand()?;
    let rest = sub.get_raw("").map_or(0, |raw| raw.len());
    let index = args.len().checked_sub(rest + 1)?;

    let root = args.get(1..index)?;
    let known = cmd.find_subcommand(name).is_some();
    let is_name = args.get(index).is_some_and(|arg| arg == name);
    (known && is_name && !root.is_empty() && !root.iter().any(|arg| arg == "--")).then_some(index)
}

/// Returns the directories in `REGINALD_PLUGIN_PATH`, or `None` if it has no
/// non-empty entries.
///
/// Empty entries are skipped because they are usually left over from joining
/// the variable with an unset one in a shell. Keeping them would silently mean
/// the working directory.
fn plugin_path_env(var: impl Fn(&str) -> Option<OsString>) -> Option<Vec<PathBuf>> {
    const NAME: &str = "REGINALD_PLUGIN_PATH";

    let value = var(NAME).filter(|v| !v.is_empty())?;
    let mut paths: Vec<_> = env::split_paths(&value).collect();
    let len = paths.len();
    paths.retain(|p| !p.as_os_str().is_empty());
    if paths.len() < len {
        info!(value = %value.display(), "skipped empty entries in {NAME}");
    }

    (!paths.is_empty()).then_some(paths)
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
        cli(args).options.load_options(fake_env(vars))
    }

    fn working_dirs(args: &[&str], vars: &[(&str, &str)]) -> Vec<PathBuf> {
        cli(args).options.working_directories(fake_env(vars))
    }

    /// Checks that `cmd` meets the assumptions of [`parse_with`]: the options
    /// given before the subcommand are moved after it unchanged, so each of them
    /// must consume exactly the same tokens in either position.
    fn assert_options_are_movable(cmd: &clap::Command) {
        cmd.clone().debug_assert();
        for arg in cmd.get_arguments() {
            let id = arg.get_id();
            assert!(
                !arg.is_positional(),
                "global option `{id}` must not be positional, so the first non-option \
                 token is always the subcommand"
            );
            assert!(
                arg.get_num_args()
                    .is_none_or(|r| r.min_values() == r.max_values()),
                "global option `{id}` must take a fixed number of values, so it takes \
                 the same tokens after the subcommand"
            );
        }
        for sub in cmd.get_subcommands() {
            let name = sub.get_name();
            assert!(
                sub.get_short_flag().is_none() && sub.get_long_flag().is_none(),
                "subcommand `{name}` must not be invoked as a flag"
            );
            // Clap would take a moved `-j2` as a value of such a positional.
            assert!(
                sub.get_positionals()
                    .all(|arg| !arg.is_allow_hyphen_values_set() || arg.is_last_set()),
                "positionals of `{name}` must not allow hyphen values unless they are `last`"
            );
        }
    }

    #[test]
    fn command_definition_is_valid() {
        assert_options_are_movable(&Cli::command());
    }

    /// Subcommands covering the kinds of arguments that interact with the
    /// global options, so that [`parse_with`] is tested against them before
    /// the real subcommands need them.
    #[derive(Debug, Subcommand)]
    enum Fixture {
        Positional {
            target: String,
            rest: Vec<String>,
            #[arg(long)]
            force: bool,
        },
        Required {
            #[arg(long)]
            name: String,
        },
        Conflicts {
            #[arg(long, conflicts_with = "quiet")]
            force: bool,
        },
        Requires {
            #[arg(long, requires = "jobs")]
            parallel: bool,
        },
        Trailing {
            #[arg(trailing_var_arg = true)]
            args: Vec<String>,
        },
    }

    fn fixture_command() -> clap::Command {
        with_options(Fixture::augment_subcommands(clap::Command::new("reginald")))
    }

    fn fixture(args: &[&str]) -> clap::error::Result<(Options, Fixture)> {
        let (options, command) = parse_with(
            fixture_command(),
            std::iter::once("reginald").chain(args.iter().copied()),
        )?;
        Ok((options, command.expect("fixture tests pass a subcommand")))
    }

    fn fixture_error(args: &[&str]) -> clap::error::ErrorKind {
        fixture(args).unwrap_err().kind()
    }

    #[test]
    fn fixture_definition_is_valid() {
        assert_options_are_movable(&fixture_command());
    }

    #[test]
    fn subcommand_positionals_combine_with_global_options() {
        let (options, command) = fixture(&[
            "-v",
            "-C",
            "a",
            "positional",
            "t",
            "r1",
            "--force",
            "r2",
            "-C",
            "b",
            "-v",
        ])
        .unwrap();
        let Fixture::Positional {
            target,
            rest,
            force,
        } = command
        else {
            panic!("expected Positional, got {command:?}");
        };
        assert_eq!(target, "t");
        assert_eq!(rest, ["r1", "r2"]);
        assert!(force);
        assert_eq!(options.working_directories, ["a", "b"].map(PathBuf::from));
        assert_eq!(options.verbose, 2);
    }

    #[test]
    fn subcommand_positionals_keep_escaped_values() {
        let (options, command) = fixture(&["-v", "positional", "-v", "--", "-t", "-v"]).unwrap();
        let Fixture::Positional { target, rest, .. } = command else {
            panic!("expected Positional, got {command:?}");
        };
        assert_eq!(target, "-t");
        assert_eq!(rest, ["-v"]);
        assert_eq!(options.verbose, 2);
    }

    #[test]
    fn required_subcommand_options_work_with_global_options() {
        let (options, command) = fixture(&["-v", "required", "--name", "n", "-v"]).unwrap();
        assert!(matches!(command, Fixture::Required { name } if name == "n"));
        assert_eq!(options.verbose, 2);
        assert_eq!(
            fixture_error(&["-v", "required", "-v"]),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn subcommand_options_conflict_with_global_options_on_either_side() {
        for args in [
            &["-q", "conflicts", "--force"][..],
            &["conflicts", "--force", "-q"],
            &["-v", "conflicts", "-q", "--force"],
        ] {
            assert_eq!(
                fixture_error(args),
                clap::error::ErrorKind::ArgumentConflict,
                "{args:?}"
            );
        }
        let (_, command) = fixture(&["-v", "conflicts", "--force"]).unwrap();
        assert!(matches!(command, Fixture::Conflicts { force: true }));
    }

    #[test]
    fn subcommand_options_can_require_global_options_on_either_side() {
        for args in [
            &["-j2", "requires", "--parallel"][..],
            &["requires", "--parallel", "-j2"],
            &["-v", "requires", "-j2", "--parallel"],
        ] {
            let (options, command) = fixture(args).unwrap();
            assert!(
                matches!(command, Fixture::Requires { parallel: true }),
                "{args:?}"
            );
            assert_eq!(options.jobs, Some(2), "{args:?}");
        }
        assert_eq!(
            fixture_error(&["-v", "requires", "--parallel"]),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn global_options_are_not_captured_by_trailing_arguments() {
        let (options, command) = fixture(&["-v", "trailing", "x", "-v", "--jobs=2"]).unwrap();
        let Fixture::Trailing { args } = command else {
            panic!("expected Trailing, got {command:?}");
        };
        assert_eq!(args, ["x", "-v", "--jobs=2"]);
        assert_eq!(options.verbose, 1);
        assert_eq!(options.jobs, None);
    }

    #[test]
    fn attached_short_options_are_not_captured_by_trailing_arguments() {
        let (options, command) = fixture(&["-vj2", "-Ca", "trailing", "x", "-vj3"]).unwrap();
        assert!(matches!(command, Fixture::Trailing { args } if args == ["x", "-vj3"]));
        assert_eq!(options.verbose, 1);
        assert_eq!(options.jobs, Some(2));
        assert_eq!(options.working_directories, [PathBuf::from("a")]);
    }

    #[test]
    fn root_level_errors_and_help_are_reported_as_given() {
        for (args, kind) in [
            (&["--", "list"][..], clap::error::ErrorKind::UnknownArgument),
            (&["-v", "lsit"], clap::error::ErrorKind::InvalidSubcommand),
            (
                &["--bogus", "list"],
                clap::error::ErrorKind::UnknownArgument,
            ),
            (
                &["--format", "json", "list"],
                clap::error::ErrorKind::UnknownArgument,
            ),
            (
                &["-j", "x", "list"],
                clap::error::ErrorKind::ValueValidation,
            ),
            (&["-v", "--help"], clap::error::ErrorKind::DisplayHelp),
            (&["-v", "help", "list"], clap::error::ErrorKind::DisplayHelp),
            (
                &["-v", "list", "--help"],
                clap::error::ErrorKind::DisplayHelp,
            ),
        ] {
            let err = Cli::try_parse_from(std::iter::once("reginald").chain(args.iter().copied()))
                .unwrap_err();
            assert_eq!(err.kind(), kind, "{args:?}");
        }
    }

    #[test]
    fn list_format_defaults_to_text() {
        let parsed = cli(&["list"]);
        assert!(matches!(
            parsed.command,
            Some(Command::List(ListArgs {
                format: ListFormat::Text
            }))
        ));
    }

    #[test]
    fn list_format_combines_with_global_options() {
        for args in [
            &["list", "--format", "json"][..],
            &["-v", "ls", "--format=json", "-C", "a"],
            &["-C", "a", "list", "-v", "--format", "json"],
        ] {
            let parsed = cli(args);
            assert!(
                matches!(
                    parsed.command,
                    Some(Command::List(ListArgs {
                        format: ListFormat::Json
                    }))
                ),
                "{args:?}"
            );
        }
        assert!(Cli::try_parse_from(["reginald", "list", "--format", "yaml"]).is_err());
    }

    #[test]
    fn cross_level_errors_use_subcommand_usage_and_bin_name() {
        for (args, usage) in [
            (
                &["rgl", "-vvv", "list", "-V", "-q"][..],
                "Usage: rgl list --verbose... --version",
            ),
            (
                &["rgl", "-j2", "apply", "--jobs=3"],
                "Usage: rgl apply [OPTIONS]",
            ),
            (
                &["/usr/local/bin/rgl", "--log-level=info", "ls", "-v"],
                "Usage: rgl list --log-level <LEVEL>",
            ),
        ] {
            let err = Cli::try_parse_from(args).unwrap_err().render().to_string();
            assert!(
                err.lines().any(|line| line == usage),
                "{args:?} should print `{usage}`, got:\n{err}"
            );
        }
    }

    /// Each `-C` is relative to the previous one, so all of them must be kept
    /// in order. Added as a way to catch any changes in the dependencies that
    /// would break our assumptions in the future.
    #[test]
    fn chdir_flags_keep_their_order() {
        let cli = cli(&["-C", "a", "-C", "b"]);
        assert_eq!(
            cli.options.working_directories,
            [PathBuf::from("a"), "b".into()]
        );
    }

    #[test]
    fn repeatable_flags_accumulate_across_subcommands() {
        for command in ["apply", "check", "list", "ls", "plan"] {
            let args = [
                "-C",
                "a",
                "-P",
                "first",
                "-v",
                command,
                "--chdir=b",
                "-C",
                "c",
                "--plugin-path",
                "second",
                "-vv",
            ];
            let parsed = cli(&args);
            assert_eq!(
                parsed.options.working_directories,
                ["a", "b", "c"].map(PathBuf::from)
            );
            let opts = parsed.options.load_options(|_| None).unwrap();
            assert_eq!(
                opts.plugin_path,
                Some(vec!["first".into(), "second".into()])
            );
            assert_eq!(opts.log_level, Some(LevelFilter::TRACE));
        }
    }

    #[test]
    fn single_side_options_work_with_subcommands() {
        for args in [&["-C", "a", "-v", "plan"][..], &["plan", "-C", "a", "-v"]] {
            let parsed = cli(args);
            assert!(
                matches!(parsed.command, Some(Command::Plan)),
                "{args:?} should parse Plan"
            );
            assert_eq!(parsed.options.working_directories, [PathBuf::from("a")]);
            assert_eq!(parsed.options.verbose, 1);
        }
    }

    #[test]
    fn option_values_can_match_subcommand_names() {
        let parsed = cli(&["-c", "list", "-v", "ls", "-v", "-P", "plan", "-j2"]);
        assert!(
            matches!(parsed.command, Some(Command::List(_))),
            "`ls` should parse to Command::List"
        );
        let opts = parsed.options.load_options(|_| None).unwrap();
        assert_eq!(opts.config_file, Some("list".into()));
        assert_eq!(opts.plugin_path, Some(vec!["plan".into()]));
        assert_eq!(opts.log_level, Some(LevelFilter::DEBUG));
        assert_eq!(opts.jobs, Some(2));
    }

    #[test]
    fn moved_options_preserve_special_values() {
        let parsed = cli(&["--chdir=-first", "-c", "a=b", "list", "--chdir=-second"]);
        assert_eq!(
            parsed.options.working_directories,
            ["-first", "-second"].map(PathBuf::from)
        );
        assert_eq!(parsed.options.config_file, Some("a=b".into()));
    }

    #[cfg(unix)]
    #[test]
    fn moved_options_preserve_non_unicode_values() {
        use std::os::unix::ffi::OsStringExt;

        let raw_before = OsString::from_vec(b"dir-\xff-before".to_vec());
        let raw_after = OsString::from_vec(b"dir-\xfe-after".to_vec());
        let parsed = Cli::try_parse_from([
            OsString::from("reginald"),
            OsString::from("-C"),
            raw_before.clone(),
            OsString::from("list"),
            OsString::from("-C"),
            raw_after.clone(),
        ])
        .unwrap();
        assert_eq!(
            parsed.options.working_directories,
            [PathBuf::from(raw_before), PathBuf::from(raw_after)]
        );
    }

    #[test]
    fn version_and_verbose_combine_across_subcommands() {
        for args in [&["-V", "list", "-v"][..], &["-v", "list", "-V"]] {
            let parsed = cli(args);
            assert!(parsed.options.version, "{args:?} should set version");
            assert_eq!(parsed.options.verbose, 1);
        }
    }

    #[test]
    fn global_flags_reject_conflicts_across_subcommands() {
        for args in [
            &["-q", "list", "-v"][..],
            &["-v", "ls", "-q"],
            &["--log-level", "warn", "apply", "-v"],
            &["-v", "plan", "--log-level=debug"],
            &["--log-level=info", "plan", "--quiet"],
            &["--quiet", "list", "--log-level", "off"],
            &["--config", "list", "ls", "-c", "other"],
            &["-j2", "apply", "--jobs=3"],
            &["--log-level=info", "list", "--log-level=debug"],
            &["-q", "plan", "--quiet"],
            &["-V", "list", "--version"],
        ] {
            let err = Cli::try_parse_from(std::iter::once("reginald").chain(args.iter().copied()))
                .unwrap_err();
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{args:?}"
            );
        }
    }

    #[test]
    fn log_level_flag_is_parsed() {
        let cli = cli(&["--log-level", "debug"]);
        assert_eq!(cli.options.log_level, Some(LevelFilter::DEBUG));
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
        let err = cli(&[]).options.load_options(var).unwrap_err();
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
    fn empty_plugin_path_env_entries_are_skipped() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        for (value, expected) in [
            (sep.to_owned(), None),
            (format!("{sep}{sep}"), None),
            (format!("{sep}a"), Some(vec![PathBuf::from("a")])),
            (format!("a{sep}"), Some(vec![PathBuf::from("a")])),
            (
                format!("a{sep}{sep}."),
                Some(vec![PathBuf::from("a"), PathBuf::from(".")]),
            ),
        ] {
            let vars = [("REGINALD_PLUGIN_PATH", value.as_str())];
            let opts = load_options(&[], &vars).unwrap();
            assert_eq!(opts.plugin_path, expected, "{value:?}");
        }
    }

    #[test]
    fn empty_plugin_path_flag_is_rejected() {
        let err = Cli::try_parse_from(["reginald", "-P", ""]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidValue);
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
            matches!(cli(&["list"]).command, Some(Command::List(_))),
            "`list` should parse to Command::List"
        );
        assert!(
            matches!(cli(&["ls"]).command, Some(Command::List(_))),
            "`ls` alias should parse to Command::List"
        );
        let apply = cli(&["apply", "-j", "4"]);
        assert!(matches!(apply.command, Some(Command::Apply)));
        assert_eq!(apply.options.jobs, Some(4));
        assert!(matches!(cli(&["check"]).command, Some(Command::Check)));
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
        for command in ["apply", "check", "list", "plan"] {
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
            .options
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
