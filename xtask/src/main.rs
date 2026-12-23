#![expect(clippy::exit, clippy::unwrap_used, reason = "dev tooling")]

use std::{
    env, fs,
    path::{self, Path, PathBuf},
    process::{self, Command, Stdio},
};

use serde::Deserialize;

const REUSE: &str = "--from=reuse[charset-normalizer]==6.3.0";
const TAPLO_VERSION: &str = "0.10.0";

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct PluginManifest {
    command: Vec<String>,
}

/// The subset of a cargo JSON message (`--message-format=json`) used here.
#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    target: Option<CargoTarget>,
    executable: Option<PathBuf>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
}

/// The subset of `cargo metadata` output used here.
#[derive(Deserialize)]
struct CargoMetadata {
    target_directory: PathBuf,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("xtask: {e}");
        process::exit(1)
    }
}

fn run() -> Result {
    let mut it = env::args().skip(1);
    match it.next().as_deref() {
        Some("plugins") => {
            let mut release = false;
            let mut out_dir = None;
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--release" => release = true,
                    "--out-dir" => {
                        out_dir = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())));
                    }
                    _ => match arg.strip_prefix("--out-dir=") {
                        Some(dir) => out_dir = Some(PathBuf::from(dir)),
                        None => usage(),
                    },
                }
            }
            plugins(release, out_dir)
        }
        Some("reuse") if it.next().is_none() => {
            sh(Command::new("uvx").args(["--exclude-newer", "3 days", REUSE, "reuse", "lint"]))
        }
        Some("taplo") => sh(Command::new(taplo()?).args(it)),
        _ => usage(),
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: cargo xtask <plugins [--release] [--out-dir <DIR>] | reuse | taplo fmt [--check]>"
    );
    process::exit(2)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Cache the formatter by version without changing the user's Cargo
/// installation.
fn taplo() -> Result<PathBuf> {
    let root = target_dir()?
        .join("tools")
        .join(format!("taplo-{TAPLO_VERSION}"));
    let bin = root
        .join("bin")
        .join(format!("taplo{}", env::consts::EXE_SUFFIX));
    if !bin.is_file() {
        sh(cargo()
            .args([
                "install",
                "taplo-cli",
                "--version",
                TAPLO_VERSION,
                "--locked",
                "--no-default-features",
                "--debug",
                "--root",
            ])
            .arg(root))?;
    }
    Ok(bin)
}

/// Builds the plugins and installs each into its own directory under `out_dir`
/// or under `<target dir>/plugins` if `out_dir` is `None`.
///
/// Only the directories of the plugins in this repository are replaced, so
/// `out_dir` can be a plugin search path that has other plugins in it, too.
fn plugins(release: bool, out_dir: Option<PathBuf>) -> Result {
    let root = repo_root();
    let plugins_dir = root.join("plugins");
    let out_dir = match out_dir {
        Some(dir) => path::absolute(dir)?,
        None => target_dir()?.join("plugins"),
    };

    if out_dir.exists() && fs::canonicalize(&out_dir)? == fs::canonicalize(&plugins_dir)? {
        return Err(format!(
            "refusing to install over the plugin sources in {}",
            plugins_dir.display()
        )
        .into());
    }

    for entry in fs::read_dir(&plugins_dir)? {
        let entry = entry?;
        let src_dir = entry.path();
        if !src_dir.is_dir() || !src_dir.join("plugin.toml").is_file() {
            continue;
        }

        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let dst_dir = out_dir.join(&name);

        let manifest_path = src_dir.join("Cargo.toml");
        if manifest_path.is_file() {
            // Compiled plugin: only the binary named by the manifest's
            // `command` and the manifest itself are installed. Copy any other
            // files a compiled plugin needs at runtime here once such plugins
            // exist.
            let bin = plugin_bin_name(&src_dir.join("plugin.toml"))?;
            // Build before touching the old installation so that a failed build
            // leaves it in place.
            let built_bin = cargo_build_bin(&manifest_path, &bin, release)?;
            let file_name = built_bin
                .file_name()
                .ok_or_else(|| format!("cargo reported a bad executable path for `{bin}`"))?;
            replace_dir(&dst_dir)?;
            fs::copy(&built_bin, dst_dir.join(file_name))?;
            fs::copy(src_dir.join("plugin.toml"), dst_dir.join("plugin.toml"))?;
        } else {
            // Interpreted / script plugin: copy its files directly.
            replace_dir(&dst_dir)?;
            copy_dir(&src_dir, &dst_dir)?;
        }

        eprintln!("plugin `{name_str}` -> {}", dst_dir.display());
    }

    Ok(())
}

/// Removes `dir` if it exists and creates it again empty, so files a previous
/// version of the plugin installed do not linger.
fn replace_dir(dir: &Path) -> Result {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)?;
    Ok(())
}

/// Returns the cargo that invoked the xtask, falling back to the one in `PATH`.
fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// Returns the workspace's target directory as cargo resolves it, honoring
/// `CARGO_TARGET_DIR`, `build.target-dir`, and the other ways to set it.
fn target_dir() -> Result<PathBuf> {
    let output = cargo()
        .args(["metadata", "--format-version=1", "--no-deps", "--locked"])
        .current_dir(repo_root())
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(format!("`cargo metadata` failed with {}", output.status).into());
    }
    let metadata: CargoMetadata = serde_json::from_slice(&output.stdout)?;
    Ok(metadata.target_directory)
}

/// Returns the name of the binary a compiled plugin's manifest runs. The
/// manifest's command must point to a file in the plugin directory (`./name`).
fn plugin_bin_name(manifest: &Path) -> Result<String> {
    let manifest_display = manifest.display();
    let parsed: PluginManifest = toml::from_str(&fs::read_to_string(manifest)?)
        .map_err(|e| format!("failed to parse {manifest_display}: {e}"))?;
    let program = parsed
        .command
        .first()
        .ok_or_else(|| format!("{manifest_display}: `command` is empty"))?;
    program
        .strip_prefix("./")
        .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "{manifest_display}: compiled plugins must use a local command \
                 like `./name`, got `{program}`"
            )
            .into()
        })
}

/// Builds `bin` from the package at `manifest_path` and returns the path of the
/// produced executable as reported by cargo, so the target directory, target
/// triple, and profile directory are always where cargo put them.
fn cargo_build_bin(manifest_path: &Path, bin: &str, release: bool) -> Result<PathBuf> {
    let mut cmd = cargo();
    cmd.args([
        "build",
        "--locked",
        "--message-format=json-render-diagnostics",
    ])
    .arg("--manifest-path")
    .arg(manifest_path)
    .args(["--bin", bin]);
    if release {
        cmd.arg("--release");
    }
    eprintln!(
        "+ cargo build --locked --manifest-path {} --bin {bin}{}",
        manifest_path.display(),
        if release { " --release" } else { "" }
    );

    let output = cmd
        .current_dir(repo_root())
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(format!("`cargo build` failed with {}", output.status).into());
    }

    let mut executable = None;
    for line in String::from_utf8(output.stdout)?.lines() {
        let message: CargoMessage = serde_json::from_str(line)?;
        if message.reason == "compiler-artifact"
            && message.target.is_some_and(|t| t.name == bin)
            && let Some(path) = message.executable
        {
            executable = Some(path);
        }
    }
    executable.ok_or_else(|| format!("cargo did not report an executable for `{bin}`").into())
}

fn copy_dir(src: &Path, dst: &Path) -> Result {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn sh(command: &mut Command) -> Result {
    eprintln!("+ {command:?}");
    let status = command.current_dir(repo_root()).status()?;
    if !status.success() {
        let prog = command.get_program().to_string_lossy();
        return Err(format!("`{prog}` failed with {status}").into());
    }
    Ok(())
}
