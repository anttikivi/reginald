use std::{fmt::Write as _, fs};

use tempfile::TempDir;

use super::*;
use crate::{
    host::{Arch, Os},
    version,
};

const HOST: Host = Host::new(Arch::X86_64, Os::Linux);

pub(super) fn write_manifest(dir: &Path, content: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(MANIFEST_FILE_NAME);
    fs::write(&path, content).unwrap();
    path
}

pub(super) fn valid_manifest(name: &str, command: &str, description: Option<&str>) -> String {
    let mut s = format!(
        r#"
manifest = 0
name = "{name}"
version = "0.1.0"
protocols = [{proto}]
command = ["{command}"]
resources = {{ item = {{}} }}
"#,
        proto = version::PLUGIN_PROTOCOL
    );
    if let Some(desc) = description {
        let _ = writeln!(s, "description = \"{desc}\"");
    }
    s
}

fn plugin_cfg(path: Option<PathBuf>) -> config::Plugin {
    config::Plugin::new(true, path, BTreeMap::new())
}

#[test]
fn program_resolves_absolute_capability_and_local_commands() {
    let dir = Path::new("plugins/file");
    let requires = ["python".to_owned()];
    let abs = if cfg!(windows) {
        r"C:\bin\tool.exe"
    } else {
        "/usr/bin/tool"
    };

    assert_eq!(
        Program::new(&[abs.to_owned()], &requires, dir),
        Ok(Program::Absolute(PathBuf::from(abs)))
    );
    assert_eq!(
        Program::new(
            &["{python}".to_owned(), "main.py".to_owned()],
            &requires,
            dir
        ),
        Ok(Program::Capability("python".to_owned()))
    );
    assert_eq!(
        Program::new(&["./run".to_owned()], &requires, dir),
        Ok(Program::Local(dir.join("run")))
    );
    assert_eq!(
        Program::new(&["./bin/./run".to_owned()], &requires, dir),
        Ok(Program::Local(dir.join("bin").join("run")))
    );
    assert_eq!(
        Program::new(&["./a/../run".to_owned()], &requires, dir),
        Ok(Program::Local(dir.join("run")))
    );
    assert_eq!(
        Program::new(&["./run".to_owned()], &requires, Path::new("")),
        Ok(Program::Local(Path::new(".").join("run")))
    );
}

#[test]
fn windows_exe_candidate_follows_command() {
    let dir = Path::new("plugins/file");

    assert_eq!(
        windows_exe_candidate(&dir.join("file")),
        Some(dir.join("file.exe"))
    );
    assert_eq!(
        windows_exe_candidate(&dir.join("tool-1.2")),
        Some(dir.join("tool-1.2.exe"))
    );
    assert_eq!(
        windows_exe_candidate(&dir.join("file.cmd")),
        Some(dir.join("file.cmd.exe"))
    );
    assert_eq!(windows_exe_candidate(&dir.join("file.exe")), None);
    assert_eq!(windows_exe_candidate(&dir.join("file.EXE")), None);
}

#[test]
fn program_rejects_empty_and_invalid_commands() {
    let dir = Path::new("plugins/file");
    let requires = ["ruby".to_owned()];
    assert_eq!(
        Program::new(&[], &requires, dir),
        Err("no command".to_owned())
    );

    for bad in [
        "tool",
        "../tool",
        "{unclosed",
        "unopened}",
        "{}",
        "{a}{b}",
        "{a.b}",
        "{python}",
        "./",
        "./.",
        "././.",
        "./..",
        "./../tool",
        "./../file/tool",
        "./a/../../tool",
        "./a/..",
        "./a/b/..",
        "./tool/",
        "./tool/.",
        "./bin/./.",
        ".//etc/passwd",
    ] {
        assert!(
            Program::new(&[bad.to_owned()], &requires, dir).is_err(),
            "{bad:?} should be rejected"
        );
    }
}

#[test]
fn program_accepts_local_commands_inside_the_plugin_directory() {
    let dir = TempDir::new().unwrap();
    let plugin_dir = dir.path().join("file");
    fs::create_dir_all(plugin_dir.join("bin")).unwrap();
    fs::write(plugin_dir.join("bin").join("tool"), "").unwrap();

    for cmd in ["./bin/tool", "./bin/missing", "./missing/tool"] {
        let rel = cmd.strip_prefix("./").unwrap();
        assert_eq!(
            Program::new(&[cmd.to_owned()], &[], &plugin_dir),
            Ok(Program::Local(plugin_dir.join(rel))),
            "{cmd:?} should be accepted"
        );
    }
}

#[cfg(unix)]
#[test]
fn program_rejects_local_commands_that_leave_the_plugin_directory_through_links() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let plugin_dir = dir.path().join("file");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::create_dir_all(outside.join("inner")).unwrap();
    fs::write(outside.join("tool"), "").unwrap();
    fs::write(plugin_dir.join("real"), "").unwrap();

    symlink(&outside, plugin_dir.join("bin")).unwrap();
    symlink(outside.join("tool"), plugin_dir.join("tool")).unwrap();
    symlink(dir.path().join("nowhere"), plugin_dir.join("dangling")).unwrap();
    symlink(plugin_dir.join("real"), plugin_dir.join("alias")).unwrap();

    for bad in [
        "./bin/tool",
        "./bin/missing",
        "./bin/inner/missing",
        "./tool",
        "./dangling",
    ] {
        assert!(
            Program::new(&[bad.to_owned()], &[], &plugin_dir).is_err(),
            "{bad:?} should be rejected"
        );
    }

    assert_eq!(
        Program::new(&["./alias".to_owned()], &[], &plugin_dir),
        Ok(Program::Local(plugin_dir.join("alias"))),
        "a link that stays in the plugin directory should be accepted"
    );

    // The plugin directory itself may be a link.
    let linked_dir = dir.path().join("linked");
    symlink(&plugin_dir, &linked_dir).unwrap();
    assert_eq!(
        Program::new(&["./real".to_owned()], &[], &linked_dir),
        Ok(Program::Local(linked_dir.join("real")))
    );

    // On Windows, `Command` tries `<path>.exe` before `<path>`, so an escaping
    // or dangling `.exe` link next to a valid file must fail the check too.
    symlink(outside.join("tool"), plugin_dir.join("real.exe")).unwrap();
    symlink(dir.path().join("nowhere"), plugin_dir.join("other.exe")).unwrap();
    symlink(plugin_dir.join("real"), plugin_dir.join("alias.exe")).unwrap();

    for bad in ["real", "other"] {
        let exe = windows_exe_candidate(&plugin_dir.join(bad)).unwrap();
        assert!(
            check_inside(&exe, &plugin_dir).is_err(),
            "{bad:?} .exe candidate should be rejected"
        );
    }
    let ok_exe = windows_exe_candidate(&plugin_dir.join("alias")).unwrap();
    assert!(
        check_inside(&ok_exe, &plugin_dir).is_ok(),
        "an in-directory .exe link should be accepted"
    );

    // Non-`NotFound` errors when resolving `plugin_dir` must not silently pass.
    let loop_a = dir.path().join("loop_a");
    let loop_b = dir.path().join("loop_b");
    symlink(&loop_b, &loop_a).unwrap();
    symlink(&loop_a, &loop_b).unwrap();
    assert!(
        Program::new(&["./real".to_owned()], &[], &loop_a).is_err(),
        "a symlink loop for the plugin directory should be rejected"
    );
}

#[test]
fn collect_rejects_invalid_plugin_names() {
    for bad in ["", "a/b", "a.b", "a b", "café"] {
        let plugins = BTreeMap::from([(bad.to_owned(), plugin_cfg(None))]);
        match collect(&plugins, &[], HOST) {
            Err(Error::Name(name)) => assert_eq!(name, bad),
            r => panic!("unexpected result for {bad:?}: {r:?}"),
        }
    }
}

#[test]
fn collect_skips_disabled_plugins() {
    let dir = TempDir::new().unwrap();
    write_manifest(
        &dir.path().join("file"),
        &valid_manifest("file", "./file", None),
    );

    let disabled = || config::Plugin::new(false, None, BTreeMap::new());
    let plugins = BTreeMap::from([
        ("file".to_owned(), plugin_cfg(None)),
        ("missing".to_owned(), disabled()),
    ]);
    let found = collect(&plugins, &[dir.path().to_path_buf()], HOST).unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "file");

    let invalid = BTreeMap::from([("a/b".to_owned(), disabled())]);
    assert!(
        matches!(collect(&invalid, &[], HOST), Err(Error::Name(_))),
        "disabled plugins should still need a valid name"
    );
}

#[test]
fn collect_searches_paths_in_order_of_precedence() {
    let dir = TempDir::new().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");

    write_manifest(
        &first.join("my_plugin-1"),
        &valid_manifest("my_plugin-1", "./first-bin", Some("from first")),
    );
    write_manifest(
        &second.join("my_plugin-1"),
        &valid_manifest("my_plugin-1", "./second-bin", Some("from second")),
    );

    let plugins = BTreeMap::from([("my_plugin-1".to_owned(), plugin_cfg(None))]);
    let found = collect(&plugins, &[first.clone(), second], HOST).unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, first.join("my_plugin-1"));
    assert_eq!(found[0].description.as_deref(), Some("from first"));
    assert_eq!(
        found[0].program,
        Program::Local(first.join("my_plugin-1").join("first-bin"))
    );
}

#[test]
fn collect_uses_explicit_plugin_path_instead_of_search_paths() {
    let dir = TempDir::new().unwrap();
    let search_dir = dir.path().join("search");
    let explicit_dir = dir.path().join("custom");

    write_manifest(
        &search_dir.join("file"),
        &valid_manifest("file", "./search-bin", Some("from search")),
    );
    write_manifest(
        &explicit_dir,
        &format!(
            "{}requires = [\"python\"]\n",
            valid_manifest("file", "{python}", Some("from explicit"))
        ),
    );

    let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(Some(explicit_dir.clone())))]);
    let found = collect(&plugins, &[search_dir], HOST).unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, explicit_dir);
    assert_eq!(found[0].description.as_deref(), Some("from explicit"));
    assert_eq!(found[0].program, Program::Capability("python".to_owned()));
}

#[test]
fn collect_reports_all_searched_paths_when_not_found() {
    let dir = TempDir::new().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");

    let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
    match collect(&plugins, &[a.clone(), b.clone()], HOST) {
        Err(Error::PluginNotFound { name, searched }) => {
            assert_eq!(name, "file");
            assert_eq!(searched, [a.join("file"), b.join("file")]);
        }
        r => panic!("unexpected result: {r:?}"),
    }

    let explicit = dir.path().join("explicit");
    let explicit_plugins =
        BTreeMap::from([("file".to_owned(), plugin_cfg(Some(explicit.clone())))]);
    match collect(&explicit_plugins, &[a], HOST) {
        Err(Error::PluginNotFound { name, searched }) => {
            assert_eq!(name, "file");
            assert_eq!(searched, [explicit]);
        }
        r => panic!("unexpected result: {r:?}"),
    }
}

#[test]
fn collect_rejects_manifest_with_mismatched_name() {
    let dir = TempDir::new().unwrap();
    let plugin_dir = dir.path().join("file");
    write_manifest(&plugin_dir, &valid_manifest("other", "./file", None));

    let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
    match collect(&plugins, &[dir.path().to_path_buf()], HOST) {
        Err(Error::Manifest { path, .. }) => {
            assert_eq!(path, plugin_dir.join(MANIFEST_FILE_NAME));
        }
        r => panic!("unexpected result: {r:?}"),
    }
}

#[test]
fn collect_rejects_manifest_with_invalid_command() {
    let dir = TempDir::new().unwrap();
    let plugin_dir = dir.path().join("file");
    write_manifest(&plugin_dir, &valid_manifest("file", "bare-cmd", None));

    let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
    assert!(
        matches!(
            collect(&plugins, &[dir.path().to_path_buf()], HOST),
            Err(Error::Manifest { .. })
        ),
        "invalid command in manifest should be rejected"
    );

    write_manifest(&plugin_dir, &valid_manifest("file", "{python}", None));
    match collect(&plugins, &[dir.path().to_path_buf()], HOST) {
        Err(Error::Manifest { path, .. }) => {
            assert_eq!(path, plugin_dir.join(MANIFEST_FILE_NAME));
        }
        r => panic!("unexpected result: {r:?}"),
    }
}

#[test]
fn collect_rejects_plugin_that_does_not_support_host_os() {
    let dir = TempDir::new().unwrap();
    write_manifest(
        &dir.path().join("file"),
        &format!(
            "{}os = [\"macos\", \"windows\"]\n",
            valid_manifest("file", "./file", None)
        ),
    );

    let plugins = BTreeMap::from([("file".to_owned(), plugin_cfg(None))]);
    match collect(&plugins, &[dir.path().to_path_buf()], HOST) {
        Err(Error::UnsupportedOs { name, os }) => {
            assert_eq!(name, "file");
            assert_eq!(os, Os::Linux);
        }
        r => panic!("unexpected result: {r:?}"),
    }
}
