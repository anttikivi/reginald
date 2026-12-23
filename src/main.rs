mod cli;
mod logger;

use std::{
    env,
    fmt::{Display, Write as _},
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
};

use reginald::{
    config,
    host::Host,
    plugin::{self, Plugin},
    resolve::{self, ExecutionPlan, Resource},
    version,
};
use serde::Serialize;
use thiserror::Error;
use tracing::{debug, info, warn};

use crate::cli::{Cli, Command, ListFormat};

const HOST: Host = Host::current();

#[derive(Debug, Error)]
enum Error {
    #[error("failed to change current directory to \"{path}\"")]
    Chdir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Cli(#[from] cli::Error),
    #[error(transparent)]
    Core(#[from] reginald::Error),
    #[error("failed to write the output as JSON")]
    Json(#[source] serde_json::Error),
    #[error("subcommand \"{0}\" is not yet implemented")]
    Unimplemented(String),
    #[error("failed to write")]
    Write(#[source] io::Error),
}

impl Error {
    #[expect(
        clippy::match_same_arms,
        reason = "exit codes are assigned per error kind and only happen to match"
    )]
    fn exit_code(&self) -> ExitCode {
        match self {
            Self::Chdir { path: _, source: _ } => ExitCode::from(2),
            Self::Cli(_) => ExitCode::from(2),
            Self::Core(reginald::Error::Config(config::Error::Read { path: _, source: _ })) => {
                ExitCode::FAILURE
            }
            Self::Core(reginald::Error::Config(_)) => ExitCode::from(2),
            Self::Core(reginald::Error::Plugin(_)) => ExitCode::FAILURE,
            Self::Core(reginald::Error::Resolve(_)) => ExitCode::from(2),
            Self::Json(_) => ExitCode::FAILURE,
            Self::Unimplemented(_) => ExitCode::FAILURE,
            Self::Write(e) if e.kind() == ErrorKind::BrokenPipe => ExitCode::SUCCESS,
            Self::Write(_) => ExitCode::FAILURE,
        }
    }
}

impl From<config::Error> for Error {
    fn from(e: config::Error) -> Self {
        Self::Core(e.into())
    }
}

impl From<plugin::Error> for Error {
    fn from(e: plugin::Error) -> Self {
        Self::Core(e.into())
    }
}

impl From<resolve::Error> for Error {
    fn from(e: resolve::Error) -> Self {
        Self::Core(e.into())
    }
}

fn main() -> ExitCode {
    logger::init();
    let result = run();
    logger::finish_buffering();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.exit_code() == ExitCode::SUCCESS => e.exit_code(),
        Err(e) => {
            report(&e);
            e.exit_code()
        }
    }
}

fn run() -> Result<(), Error> {
    let Cli { command, options } = Cli::parse();

    debug!(?command, ?options, "parsed arguments");

    let load_options = options.load_options(|name| env::var_os(name))?;

    // Set the level early so that the buffered messages are printed at the
    // requested level even if reading the config file fails.
    if let Some(level) = load_options.log_level {
        logger::set_level(level);
    }

    if options.version {
        return version::print(options.verbose > 0).map_err(Error::Write);
    }

    for wd in options.working_directories(|s| env::var_os(s)) {
        debug!(path = %wd.display(), "changing directory");
        env::set_current_dir(&wd).map_err(|e| Error::Chdir {
            path: wd.clone(),
            source: e,
        })?;
    }

    info!(version = version::VERSION, "running reginald");

    match env::current_dir() {
        Ok(p) => info!(path = %p.display(), "current directory"),
        Err(e) => warn!(error = %e, "failed to read the current directory"),
    }

    if let Some(date) = version::COMMIT_DATE {
        debug!(date, "commit date");
    }

    if let Some(hash) = version::COMMIT_HASH {
        debug!(hash, "commit");
    }

    debug!(version = version::PLUGIN_PROTOCOL, "plugin protocol");

    let Some(command) = command else {
        Cli::command().print_help().map_err(Error::Write)?;
        return Ok(());
    };

    // A relative `HOME` would make `~` depend on the current directory.
    let home = env::home_dir().filter(|p| p.is_absolute());
    let config = config::load(&load_options, HOST, |s| env::var_os(s), home.as_deref())?;

    debug!(
        jobs = config.jobs(),
        plugins = config.plugins().len(),
        resources = config.resources().len(),
        "loaded config"
    );

    logger::set_level(config.log_level());
    logger::finish_buffering();

    let plugins = plugin::collect(config.plugins(), config.plugin_path(), HOST)?;

    debug!(?plugins, "collected plugins");

    let execution_plan = || resolve::resolve(&config, &plugins, |s| env::var_os(s));

    match command {
        Command::Apply => {
            execution_plan()?;
            return Err(Error::Unimplemented("apply".into()));
        }
        Command::Check => print(check_report(&execution_plan()?))?,
        Command::List(args) => match args.format {
            ListFormat::Text => print_plugins(&plugins)?,
            ListFormat::Json => print_plugins_json(&plugins)?,
        },
        Command::Plan => {
            execution_plan()?;
            return Err(Error::Unimplemented("plan".into()));
        }
    }

    Ok(())
}

/// Returns a summary line for a valid configuration followed by a line for each
/// skipped resource.
fn check_report(plan: &ExecutionPlan) -> String {
    let skipped: Vec<_> = plan
        .resources()
        .iter()
        .filter_map(|(name, resource)| match resource {
            Resource::Runnable(_) => None,
            Resource::Skipped(reason) => Some((name, reason)),
        })
        .collect();
    let runnable = plan.resources().len() - skipped.len();
    let noun = if runnable == 1 {
        "resource"
    } else {
        "resources"
    };

    let mut s = format!(
        "configuration is valid: {runnable} {noun} to run, {} skipped\n",
        skipped.len()
    );
    for (name, reason) in skipped {
        let _ = writeln!(s, "skipping {name:?}: {reason}");
    }
    s
}

fn print_plugins(plugins: &[Plugin]) -> Result<(), Error> {
    if plugins.len() == 1 {
        print_line("loaded 1 plugin")?;
    } else {
        print_line(format!("loaded {} plugins", plugins.len()))?;
    }
    let mut s = String::new();
    for plugin in plugins {
        s.push_str(format!("{}\t{}", plugin.name(), plugin.path().display()).as_str());
        if let Some(d) = plugin.description() {
            s.push_str(format!("\t{d}").as_str());
        }
        s.push('\n');
    }
    print(s)
}

fn print_plugins_json(plugins: &[Plugin]) -> Result<(), Error> {
    #[derive(Serialize)]
    struct Entry<'a> {
        name: &'a str,
        path: &'a Path,
        description: Option<&'a str>,
    }

    let entries: Vec<_> = plugins
        .iter()
        .map(|p| Entry {
            name: p.name(),
            path: p.path(),
            description: p.description(),
        })
        .collect();
    print_line(serde_json::to_string_pretty(&entries).map_err(Error::Json)?)
}

fn report(e: &dyn std::error::Error) {
    let mut line = e.to_string();
    let mut cur = e.source();
    while let Some(source) = cur {
        let _ = write!(line, ": {source}");
        cur = source.source();
    }
    eprintln!("{line}");
}

fn print(msg: impl Display) -> Result<(), Error> {
    write!(io::stdout().lock(), "{msg}").map_err(Error::Write)
}

fn print_line(msg: impl Display) -> Result<(), Error> {
    writeln!(io::stdout().lock(), "{msg}").map_err(Error::Write)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use reginald::config::LoadOptions;
    use tempfile::TempDir;

    use super::*;

    fn report_for(data: &str) -> String {
        let dir = TempDir::new().unwrap();
        let plugin_dir = dir.path().join("file");
        fs::create_dir(&plugin_dir).unwrap();
        let manifest = format!(
            r#"
manifest = 0
name = "file"
version = "0.1.0"
protocols = [{}]
command = ["./file"]
resources = {{ link = {{}} }}
"#,
            version::PLUGIN_PROTOCOL
        );
        fs::write(plugin_dir.join("plugin.toml"), manifest).unwrap();
        let config_file = dir.path().join("reginald.toml");
        fs::write(&config_file, data).unwrap();

        let opts = LoadOptions {
            config_file: Some(config_file),
            plugin_path: Some(vec![dir.path().to_path_buf()]),
            ..LoadOptions::default()
        };
        let config = config::load(&opts, HOST, |_| None, None).unwrap();
        let plugins = plugin::collect(config.plugins(), config.plugin_path(), HOST).unwrap();
        check_report(&resolve::resolve(&config, &plugins, |_| None).unwrap())
    }

    #[test]
    fn check_reports_runnable_and_skipped_resources() {
        assert_eq!(
            report_for(""),
            "configuration is valid: 0 resources to run, 0 skipped\n"
        );
        assert_eq!(
            report_for(
                r#"
[plugins.file]

[resources.a]
type = "file.link"
depends-on = ["off"]

[resources.b]
type = "file.link"

[resources.off]
type = "file.link"
enable = false
"#
            ),
            r#"configuration is valid: 1 resource to run, 2 skipped
skipping "a": dependency "off" is skipped
skipping "off": resource is disabled
"#
        );
    }
}
