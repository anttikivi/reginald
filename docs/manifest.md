# Reginald Plugin Manifest

Version 0 of the manifest format is unstable and may change without notice.

The key words MUST, MUST NOT, SHOULD and MAY are used as described in
[RFC 2119](https://www.rfc-editor.org/rfc/rfc2119).

## Overview

Every plugin has a manifest, a [TOML](https://toml.io) file named `plugin.toml`
in the plugin directory. It tells the core what the plugin is, which resource
types it handles, and how to start it. The core reads the manifests of all
enabled plugins before it starts any of them, so it can check the configuration
and order the resources without running plugin code.

How the core and a running plugin talk to each other is specified in
[`protocol.md`](protocol.md). How the user configures plugins and resources is
specified in [`config.md`](config.md).

## Plugin directory

A plugin is a directory that contains `plugin.toml` and whatever the plugin
needs at run time: an executable, scripts, or data files. The core finds the
directory as described in [plugins](config.md#plugins): either the `path` the
user gave, or the first subdirectory matching the plugin's name in the first
directory of the plugin path where `<name>/plugin.toml` exists.

```text
~/.local/share/reginald/plugins/
├── file/
│   ├── plugin.toml
│   └── file
└── backup/
    ├── plugin.toml
    ├── main.py
    └── backup/
        └── ...
```

The plugin directory is the working directory of the plugin process. A plugin
MUST NOT write to its own directory, since it may be shared by several users or
be read-only.

## Format

The manifest is a TOML document. Unknown keys are an error. New keys are added
in new manifest versions.

| key           | type               | required | meaning                                                           |
| ------------- | ------------------ | -------- | ----------------------------------------------------------------- |
| `manifest`    | integer            | yes      | The manifest format version. This document specifies version `0`. |
| `name`        | string             | yes      | The plugin name.                                                  |
| `version`     | string             | yes      | The plugin version.                                               |
| `description` | string             | no       | A short description, shown by `reginald list`.                    |
| `protocols`   | integer[]          | yes      | The protocol versions the plugin can speak.                       |
| `os`          | string or string[] | no       | The operating systems the plugin supports. Default: all of them.  |
| `requires`    | string[]           | no       | The capabilities the plugin needs. Default: none.                 |
| `command`     | string[]           | yes      | How to start the plugin.                                          |
| `resources`   | table              | no       | The resource types the plugin handles. Default: none.             |

### `manifest`

The core reads `manifest` before anything else, and rejects a manifest with a
version it does not know. Every other key is interpreted according to this
version.

### `name`

ASCII letters, digits, `-` and `_`, not empty. It MUST match the key of the
plugin in the user's configuration, and the plugin MUST report the same name in
the [handshake](protocol.md#handshake). The name is also the prefix of the
plugin's resource types in the configuration, as in `file.link`.

A plugin found through the plugin path is in a directory with the plugin's name.
With an explicit `path`, the directory can have any name.

### `version`

The plugin's own version. It SHOULD follow
[Semantic Versioning](https://semver.org). The core shows it to the user and
does not currently compare it.

### `protocols`

The [protocol](protocol.md) versions the plugin can speak. The core refuses to
load a plugin whose `protocols` does not contain a version the core speaks. This
is checked again in the handshake, where the plugin chooses the version.

### `os`

The operating systems the plugin can run on: `linux`, `macos` or `windows`, or a
list of them. Enabling the plugin on any other host is an error, reported before
anything runs. Users limit the plugin and its resources to the right hosts with
`when`, see [host conditions](config.md#host-conditions).

### `requires`

The [capabilities](config.md#runtimes) the plugin needs, such as the interpreter
it runs on or programs it calls while it works. Names use ASCII letters, digits,
`-` and `_`.

A capability MUST NOT be listed more than once.

Before it starts the plugin, the core resolves each capability to the absolute
path of an executable, using the user's bindings or the resource that provides
it. The plugin receives the paths in the [handshake](protocol.md#handshake) as
`runtimes`. A plugin SHOULD use these paths instead of looking programs up from
`PATH`, so that the configuration decides which programs are used.

### `command`

The program to run and its arguments. It MUST NOT be empty. The first element is
the program, in one of three forms:

| form          | example          | meaning                                                                       |
| ------------- | ---------------- | ----------------------------------------------------------------------------- |
| `./<path>`    | `"./file"`       | A file in the plugin directory. The path MUST NOT leave the plugin directory. |
| `{<name>}`    | `"{python}"`     | The executable resolved for a capability. `<name>` MUST be in `requires`.     |
| absolute path | `"/usr/bin/env"` | A program elsewhere on the system. Discouraged, see below.                    |

Anything else, such as a bare program name, is an error. A `./<path>` program
MUST NOT end in `/` or `/.`, and it MUST NOT leave the plugin directory, neither
with `..` nor through a symbolic link that points outside of it.

On Windows, the core adds `.exe` to a `./<path>` program unless it already ends
in `.exe`, `.com`, `.bat`, or `.cmd`, so the same manifest works on every
operating system. The core adds `.exe` to the whole name, so `./tool-1.2`
becomes `./tool-1.2.exe`.

The rest of the elements are passed to the program as arguments as they are.
They are not expanded, and the core does not run them through a shell. Since the
plugin runs in its own directory, a relative argument such as `main.py` refers
to a file in the plugin directory.

An absolute path ties the plugin to how one machine is set up, which goes
against the idea that the configuration decides what is installed. Plugins
SHOULD use `./<path>` or a capability instead.

### `resources`

The resource types the plugin handles as a table keyed by the type name. Type
names use ASCII letters, digits, `-` and `_`, and are written without the plugin
prefix: the type `link` of the plugin `file` is `file.link` in the
configuration. The plugin MUST report the same set of types in the
[handshake](protocol.md#handshake).

Each type is a table with these keys:

| key           | type     | default | meaning                                                     |
| ------------- | -------- | ------- | ----------------------------------------------------------- |
| `description` | string   |         | A short description of the type, shown to the user.         |
| `provides`    | string[] | `[]`    | The capabilities that every resource of this type provides. |

`provides` is for types that always install the same thing, like an `install`
type in a `python` plugin that installs Python. Types that can install many
different things leave it empty, and the user lists the capabilities in their
config's resource's own [`provides`](config.md#provides). Either way, when a
resource provides a capability, the plugin MUST report the location of its
executable in the results of `plan` and `apply`, see [plan](protocol.md#plan).

A plugin that provides a capability MUST NOT require the same capability. Each
capability MUST be provided by at most one resource type, and listed at most
once in its `provides`.

## Checks

When it loads a manifest, the core checks that:

- The file is valid TOML, has no unknown keys, and `manifest` is a version the
  core knows.
- `name` is valid and matches the key in the configuration.
- `protocols` contains a version the core speaks.
- `command` is not empty, and its first element has one of the allowed forms. A
  `./<path>` program stays inside the plugin directory, also after following the
  symbolic links that exist when the manifest is loaded, and a capability is
  listed in `requires`.
- Names in `requires`, `resources`, and `provides` are valid, no capability is
  listed twice in `requires` or provided by more than one resource type, and no
  capability is both required and provided.

Any failure is an error that names the manifest file. Whether the executable
exists is checked when the plugin is started.

## Examples

A compiled plugin. The `file` executable is next to the manifest:

```toml
manifest = 0
name = "file"
version = "0.1.0"
description = "Manage files, directories, and links"
protocols = [0]
command = ["./file"]

[resources.link]
description = "A symbolic or hard link"

[resources.directory]
description = "A directory"
```

A plugin written in Python. Its users get Python from whichever resource
provides it, without knowing that the plugin needs it:

```toml
manifest = 0
name = "backup"
version = "1.2.0"
protocols = [0]
requires = ["python"]
command = ["{python}", "main.py"]

[resources.job]
description = "A scheduled backup job"
```

A plugin that installs Python, so that other plugins can run on it. It cannot
require Python itself, so it is a compiled program:

```toml
manifest = 0
name = "python"
version = "0.3.0"
protocols = [0]
os = ["linux", "macos"]
command = ["./reginald-python"]

[resources.install]
description = "A Python installation"
provides = ["python"]
```

## Installing plugins during development

`cargo xtask plugins` builds the plugins in this repository and installs each
into its own directory under `plugins` in Cargo's target directory (usually
`target/plugins`), or under `--out-dir`. `--release` builds them in release
mode. For a plugin with a `Cargo.toml`, it installs the manifest and the binary
that `command` names, which therefore has to have the form `./<name>`. Any other
plugin directory is copied as it is.
