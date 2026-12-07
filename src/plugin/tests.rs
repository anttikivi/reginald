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
    let abs = if cfg!(windows) {
        r"C:\bin\tool.exe"
    } else {
        "/usr/bin/tool"
    };

    assert_eq!(
        Program::new(&[abs.to_owned()], dir),
        Ok(Program::Absolute(PathBuf::from(abs)))
    );
    assert_eq!(
        Program::new(&["{python}".to_owned(), "main.py".to_owned()], dir),
        Ok(Program::Capability("python".to_owned()))
    );
    assert_eq!(
        Program::new(&["./run".to_owned()], dir),
        Ok(Program::Local(dir.join("run")))
    );
}

#[test]
fn program_rejects_empty_and_invalid_commands() {
    let dir = Path::new("plugins/file");
    assert_eq!(Program::new(&[], dir), Err("no command".to_owned()));

    for bad in ["tool", "../tool", "{unclosed", "unopened}"] {
        assert!(
            Program::new(&[bad.to_owned()], dir).is_err(),
            "{bad:?} should be rejected"
        );
    }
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
        &valid_manifest("file", "{python}", Some("from explicit")),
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
    assert!(
        matches!(
            collect(&plugins, &[dir.path().to_path_buf()], HOST),
            Err(Error::Manifest { .. })
        ),
        "mismatched manifest name should be rejected"
    );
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
