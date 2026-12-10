# Reginald Plugin Manifest

Version 0 of the manifest format is unstable and may change without notice.

The key words MUST, MUST NOT, SHOULD, and MAY are used as described in
[RFC 2119](https://www.rfc-editor.org/rfc/rfc2119).

## Overview

Every plugin MUST have a manifest file. It MUST be a [TOML](https://toml.io)
file named `plugin.toml` inside the plugin directory, telling Reginald what the
plugin is, which resource types it handles, and how to start it.

The wire protocol between Reginald and a running plugin is specified in
[`protocol.md`](protocol.md). User configuration for plugins and resources is
documented in [`config.md`](config.md).

## Plugin directory

A plugin lives in a directory containing `plugin.toml` alongside whatever else
it needs to run, such as an executable, scripts, or data files. Reginald locates
the plugin either at the explicit `path` given in the configuration or by
searching the plugin path in order for the first `<name>/plugin.toml` (see
[plugins](config.md#plugins)).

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

Reginald starts each plugin with its plugin directory as the working directory.
A plugin MUST NOT write to its own directory, since it may be read-only or
shared across users.

## Format

The manifest is a TOML document. Unknown keys are rejected; new keys are only
introduced in new manifest versions.

| Key           | Type               | Required | Meaning                                                       |
| ------------- | ------------------ | -------- | ------------------------------------------------------------- |
| `manifest`    | integer            | yes      | Manifest format version. This document specifies version `0`. |
| `name`        | string             | yes      | Plugin name.                                                  |
| `version`     | string             | yes      | Plugin version.                                               |
| `description` | string             | no       | Short description shown by `reginald list`.                   |
| `protocols`   | integer[]          | yes      | Protocol versions the plugin supports.                        |
| `os`          | string or string[] | no       | Operating systems the plugin supports. Default: all.          |
| `requires`    | string[]           | no       | Capabilities the plugin needs. Default: none.                 |
| `command`     | string[]           | yes      | Command used to launch the plugin.                            |
| `resources`   | table              | no       | Resource types the plugin provides. Default: none.            |

### `manifest`

Reginald checks `manifest` before anything else and rejects any version it does
not recognize. Every other key in the file is interpreted according to this
version.

### `name`

A non-empty string containing only ASCII letters, digits, `-`, and `_`. It MUST
match the plugin's key in the user's configuration, and the plugin MUST report
the same name during the [handshake](protocol.md#handshake). This name also
serves as the prefix for the plugin's resource types in configuration, as in
`file.link`.

When a plugin is discovered through the plugin path, its directory name MUST
match its plugin name. When loaded via an explicit `path`, the directory can
have any name.

### `version`

The plugin's own version. It SHOULD follow
[Semantic Versioning](https://semver.org). Reginald displays it to the user and
does not yet compare versions.

### `protocols`

The [protocol](protocol.md) versions the plugin supports. Reginald refuses to
load a plugin unless `protocols` includes at least one version it speaks. This
is checked again during the handshake when the plugin selects the version to
use.

### `os`

The operating systems the plugin runs on: `linux`, `macos`, or `windows`, given
as a single string or a list. Enabling the plugin on any other OS fails before
anything runs. The user can restrict a plugin and its resources to matching
hosts with `when` (see [host conditions](config.md#host-conditions)).

### `requires`

The [capabilities](config.md#runtimes) the plugin needs, such as the interpreter
it runs under or external programs it invokes. Capability names use ASCII
letters, digits, `-`, and `_`.

A capability MUST NOT be listed more than once.

Before starting the plugin, Reginald resolves each required capability to the
absolute path of an executable, using either the user's runtime bindings or the
resource that provides it. Those paths are passed to the plugin as `runtimes` in
the [handshake](protocol.md#handshake). A plugin SHOULD use these paths rather
than searching `PATH` so the configuration controls which executables are used.

### `command`

The executable to run and its arguments. It MUST NOT be empty. The first element
specifies the program and takes one of three forms:

| Form          | Example          | Meaning                                                                       |
| ------------- | ---------------- | ----------------------------------------------------------------------------- |
| `./<path>`    | `"./file"`       | A file inside the plugin directory. The path MUST NOT leave that directory.   |
| `{<name>}`    | `"{python}"`     | The resolved executable for a capability. `<name>` MUST appear in `requires`. |
| absolute path | `"/usr/bin/env"` | A program elsewhere on the system. Discouraged; see below.                    |

Any other form, such as a bare executable name, is an error. A `./<path>`
program MUST NOT end in `/`, `/.`, or `/..`, and it MUST NOT escape the plugin
directory, whether through `..` components or a symbolic link pointing outside
it.

On Windows, unless a `./<path>` program already ends in `.exe`, Reginald runs
`<path>.exe` if that file exists and falls back to the path as written. This
lets `"./file"` run `file.exe` on Windows and `file` everywhere else so one
manifest works across operating systems. `.exe` is appended to the full name,
meaning `./tool-1.2` looks for `tool-1.2.exe`. Both the path as written and
`<path>.exe` MUST stay inside the plugin directory.

The remaining elements are passed directly as arguments, with no variable
expansion and no shell interpretation. Because the plugin starts with its own
directory as the working directory, a relative argument like `main.py` refers to
a file inside the plugin directory.

Hardcoding an absolute path ties a plugin to a specific machine's layout,
working against the goal of letting the configuration decide what is installed.
Plugins SHOULD use `./<path>` or a capability instead.

### `resources`

A table of resource types handled by the plugin, keyed by type name. Type names
use ASCII letters, digits, `-`, and `_`, and omit the plugin prefix: the `link`
type in the `file` plugin becomes `file.link` in user configuration. The plugin
MUST report the same set of types in the [handshake](protocol.md#handshake).

Each type is a table with the following keys:

| Key           | Type     | Default | Meaning                                               |
| ------------- | -------- | ------- | ----------------------------------------------------- |
| `description` | string   |         | Short description of the type, shown to the user.     |
| `provides`    | string[] | `[]`    | Capabilities provided by every resource of this type. |

Use `provides` for types that always install the same thing, like an `install`
resource type in a `python` plugin that always provides `python`. Generic
resource types that can install many different things leave `provides` empty so
users can declare capabilities on the resource itself (see
[`provides`](config.md#provides)). Either way, whenever a resource provides a
capability, the plugin MUST report the executable's path in its `plan` and
`apply` results (see [plan](protocol.md#plan)).

A plugin that provides a capability MUST NOT require that same capability. Each
capability MUST be provided by at most one resource type and MUST appear at most
once in a type's `provides` list.

## Checks

When loading a manifest, Reginald verifies that:

- The file is valid TOML with no unknown keys, and `manifest` is a supported
  version.
- `name` is valid and matches the plugin's key in the configuration.
- `protocols` includes at least one version Reginald speaks.
- `command` is non-empty and its first element uses one of the allowed forms.
  Any `./<path>` program stays within the plugin directory (including after
  following symbolic links that exist at load time), and any `{<name>}`
  capability is listed in `requires`.
- Names in `requires`, `resources`, and `provides` are valid; no capability is
  listed twice in `requires` or provided by more than one resource type; and no
  capability is both required and provided.

## Examples

A compiled plugin where the `file` executable sits next to the manifest:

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

A plugin written in Python. Users get Python from whichever resource provides
it, without needing to know what language the plugin uses:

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

A plugin that installs Python for other plugins to run on. Because it cannot
require Python itself, it ships as a compiled binary:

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
`target/plugins`) or into `--out-dir` if given. Pass `--release` for release
builds. For Rust plugins (those with a `Cargo.toml`), it installs the manifest
and the binary named in `command`, which must therefore use the `./<name>` form.
Any other plugin directory is copied as-is.
