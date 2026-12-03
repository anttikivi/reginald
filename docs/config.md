# Reginald Configuration

This document is the reference for the user's configuration file. The
configuration format is unstable and may change without notice.

## Overview

The configuration file is a [TOML](https://toml.io) file that describes the
desired state of a machine. It lists the _plugins_ Reginald uses and the
_resources_ it manages with them. A resource is one thing on the system, such as
a symbolic link, a package, or an installed programming language. Its _type_
says which plugin handles it, and its `params` describe the state the plugin
should bring it to.

```toml
[plugins.file]

[resources.nvim-config]
type = "file.link"

[resources.nvim-config.params]
source = "~/.dotfiles/nvim"
target = "~/.config/nvim"
symbolic = true
```

A run handles every enabled resource in dependency order. `reginald plan` shows
what would change and `reginald apply` makes the changes. A configuration is
meant to describe a complete run: everything a run needs, including the
programming languages the plugins are written in, can be installed by resources
in the same file, so the same file gives the same result on a new machine and on
one that is already set up.

Unknown keys are an error everywhere in the file, except inside resource
`params` which belong to the plugin.

## Names

| name                                                    | allowed characters                                             |
| ------------------------------------------------------- | -------------------------------------------------------------- |
| Plugin names, type names, and [capabilities](#runtimes) | ASCII letters, digits, `-` and `_`. Not empty.                 |
| Resource names                                          | Any non-empty string. Letters, digits and `-` are recommended. |

A resource type is written as `<plugin>.<type>`, for example `file.link`, where
`<plugin>` is the name of the plugin and `<type>` is one of the types in its
manifest.

## Locating the file

If `-c FILE` (`--config`) is given, or otherwise `REGINALD_CONFIG_FILE` is set
and not empty, Reginald reads that file and fails if it does not exist. A
relative path is resolved after `-C` has been applied.

Otherwise Reginald searches the following paths in order and uses the first one
it can read. Later files are ignored. A file that exists but cannot be opened
because of missing permissions is skipped with a warning. Any other read error
stops the run.

On Linux and macOS, following the
[XDG Base Directory Specification](https://specifications.freedesktop.org/basedir-spec/latest/):

1. `$XDG_CONFIG_HOME/reginald/config.toml`
2. `$XDG_CONFIG_HOME/reginald.toml`
3. For each directory in `$XDG_CONFIG_DIRS`, `reginald/config.toml` and
   `reginald.toml` in it.

`XDG_CONFIG_HOME` defaults to `~/.config` and `XDG_CONFIG_DIRS` to `/etc/xdg`.
As the specification requires, relative values in these variables are ignored.

On Windows:

1. `%LOCALAPPDATA%\reginald\config.toml`
2. `%APPDATA%\reginald\config.toml`
3. `%PROGRAMDATA%\reginald\config.toml`

The folders are looked up with the Windows Known Folders API, not from the
environment variables.

## Working directory and relative paths

`-C DIR` (`--chdir`) makes Reginald run as if it was started in `DIR`. It can be
given more than once, and each one is relative to the previous one. Without
`-C`, `REGINALD_CHDIR` is used if it is set and not empty.

Relative paths in the configuration are resolved against the working directory.
The working directory is also the `base_dir` that plugins resolve relative paths
in `params` against, see [paths](protocol.md#paths).

## Settings and their precedence

Some settings can be given on the command line, in the environment, and in the
file. The first source in the following order that sets a value wins:

1. Command-line flag.
2. Environment variable.
3. [Global overrides](#overrides) that match the host.
4. The top level of the file.
5. The default.

| setting       | flag                      | environment variable   |
| ------------- | ------------------------- | ---------------------- |
| `log-level`   | `--log-level`, `-q`, `-v` | `REGINALD_LOG_LEVEL`   |
| `plugin-path` | `-P`, `--plugin-path`     | `REGINALD_PLUGIN_PATH` |
| `jobs`        | `-j`, `--jobs`            | `REGINALD_JOBS`        |

`-q` sets the level to `error`. `-v` sets it to `info`, `-vv` to `debug` and
`-vvv` to `trace`. `-q`, `-v` and `--log-level` cannot be combined.

An invalid value in one of these environment variables is an error, even when
the command does not use the setting. It is ignored when the matching flag is
given.

## Top-level keys

| key           | type               | default                   | meaning                                                      |
| ------------- | ------------------ | ------------------------- | ------------------------------------------------------------ |
| `log-level`   | string             | `"warn"`                  | `off`, `error`, `warn`, `info`, `debug` or `trace`.          |
| `plugin-path` | string or string[] | see [below](#plugin-path) | Directories to search for plugins, in order of precedence.   |
| `jobs`        | integer            | number of logical CPUs    | How many plugins may work at the same time. `0` is no limit. |
| `plugins`     | table              | `{}`                      | The plugins, see [plugins](#plugins).                        |
| `resources`   | table              | `{}`                      | The resources, see [resources](#resources).                  |
| `override`    | table              | `{}`                      | Host-specific changes, see [overrides](#overrides).          |

### `plugin-path`

A single path or a list of paths. `~` and environment variables are
[expanded](#variable-expansion). An empty list means that plugins are only found
through their [`path`](#plugins).

`-P` (repeatable) or `REGINALD_PLUGIN_PATH` (a list separated by `:`, or `;` on
Windows) replaces the paths from the file completely. Their values are used as
given, without expansion, since your shell should have already expanded them.

When nothing sets it, the plugin path is:

- On Linux and macOS: `$XDG_DATA_HOME/reginald/plugins`, followed by
  `reginald/plugins` in each directory of `$XDG_DATA_DIRS`. `XDG_DATA_HOME`
  defaults to `~/.local/share` and `XDG_DATA_DIRS` to
  `/usr/local/share:/usr/share`.
- On Windows: `%LOCALAPPDATA%\reginald\plugins` followed by
  `%PROGRAMDATA%\reginald\plugins`. Plugins are installed software, so the
  roaming folder is not searched.

### `jobs`

The core runs at most one process of each plugin and sends it one request at a
time, so `jobs` limits how many plugins work at the same time. An integer from
`0` to `255`. `0` means no limit.

## Plugins

Every plugin that the configuration uses is listed under `plugins`, keyed by its
name. The entry can be empty.

```toml
[plugins.file]

[plugins.python]
path = "~/src/reginald-python"
```

| key        | type    | default | meaning                                                                             |
| ---------- | ------- | ------- | ----------------------------------------------------------------------------------- |
| `enable`   | boolean | `true`  | `false` disables the plugin, see [enabling and disabling](#enabling-and-disabling). |
| `path`     | string  |         | The plugin directory. If given, the plugin path is not searched.                    |
| `runtimes` | table   | `{}`    | Bindings for the plugin's runtimes, see [runtimes](#runtimes).                      |
| `when`     | table   |         | The hosts the entry applies to, see [host conditions](#host-conditions).            |

Without `path`, Reginald looks for `<name>/plugin.toml` in each directory of the
[plugin path](#plugin-path) and uses the first one it finds. With `path`, it
only looks for `plugin.toml` directly in that directory. `~` and environment
variables in `path` are [expanded](#variable-expansion).

The `name` in the manifest must match the key of the entry.

## Resources

Resources are listed under `resources`, keyed by their name.

```toml
[resources.dotfiles-bin]
type = "file.link"
depends-on = ["dotfiles"]

[resources.dotfiles-bin.params]
source = "~/.dotfiles/bin"
target = "~/.local/bin"
symbolic = true
```

| key          | type     | default    | meaning                                                                               |
| ------------ | -------- | ---------- | ------------------------------------------------------------------------------------- |
| `type`       | string   | (required) | `<plugin>.<type>`. Selects the plugin and the kind of resource.                       |
| `params`     | table    | `{}`       | The desired state, passed to the plugin.                                              |
| `depends-on` | string[] | `[]`       | Names of resources that must be handled before this one.                              |
| `provides`   | string[] | `[]`       | Capabilities this resource provides, in addition to those of its type.                |
| `enable`     | boolean  | `true`     | `false` disables the resource, see [enabling and disabling](#enabling-and-disabling). |
| `when`       | table    |            | The hosts the entry applies to, see [host conditions](#host-conditions).              |

### `type`

The plugin named in `type` must be listed under `plugins`, and the type must be
one of the types in its manifest.

### `params`

`params` belong to the plugin. Reginald does not interpret them, apart from two
things:

- It [expands environment variables](#variable-expansion) in every string,
  including strings in nested arrays and tables, but not in keys. It does not
  expand `~`, because it does not know which strings are paths. The plugin
  expands `~` in the fields that are paths.
- It converts the values to JSON for the plugin. Dates, times, `inf`, and `nan`
  may not be used. See [values](protocol.md#values).

The plugin validates `params`, and rejects unknown keys and values of the wrong
type. Relative paths are resolved against the
[working directory](#working-directory-and-relative-paths).

### `depends-on`

A resource is handled only after every resource it depends on has been handled
successfully. If a dependency fails, its dependents are skipped. Resources that
do not depend on each other may run in parallel, up to [`jobs`](#jobs). The core
starts the resources that are ready to run in the order of their names, so runs
with `jobs = 1` always go in the same order.

Plugins add dependencies of their own through their [runtimes](#runtimes).

A dependency on a resource that is not defined anywhere in the file is an error.
For dependencies on resources that do not apply to the host or are disabled, see
[enabling and disabling](#enabling-and-disabling). A dependency cycle is an
error.

### `provides`

The [capabilities](#runtimes) the resource provides. A resource provides the
capabilities that the manifest declares for its type, plus the ones listed here.
Listing them here is needed for types that can install many different things.
For example, a resource that installs Node.js with a general installer like the
system package manager would have `provides = ["node"]`.

## Runtimes

A plugin can be written in a language that needs a runtime, such as Python, or
call other programs while it works. These needs are called _capabilities_. A
capability is a name, like `python`, that stands for an executable on the
system. A plugin declares the capabilities it needs in its manifest with
[`requires`](manifest.md#requires), and its `command` can start with one of
them, like `{python}`.

Reginald finds the executable for each capability before it starts the plugin:

1. If the plugin's `runtimes` binds the capability, the binding is used.
2. Otherwise, if exactly one enabled resource on this host provides the
   capability, that resource is used.
3. Otherwise it is an error.

Reginald never looks a capability up from `PATH`, because the result would
depend on what happens to be installed. To use an executable that is already on
the system, bind it with `path`.

A binding is a table with exactly one key:

| key        | meaning                                                                                                                      |
| ---------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `path`     | The executable to use. `~` and environment variables are [expanded](#variable-expansion). Must exist when the plugin starts. |
| `resource` | The name of a resource that provides the capability.                                                                         |

When a capability comes from a resource, every resource handled by the plugin
depends on that resource, and so on that resource's own dependencies. The
resource reports the location of the executable when it is planned or applied
(see [plan](protocol.md#plan)). When a run only plans and the resource has not
been applied yet, the location is not known, and the resources of the plugin
that needs it are reported as unknown until apply.

The plugin that provides a capability cannot require it itself. The first
plugins in such a chain have to be self-contained, for example compiled
programs.

Example: the `python` plugin's manifest declares that its `install` type
provides `python`, and the `backup` plugin is written in Python:

```toml
[plugins.python]
[plugins.backup]

[resources.python]
type = "python.install"
params = { version = "3.13" }

[resources.nightly-backup]
type = "backup.job"
params = { source = "~/Documents", schedule = "daily" }
```

`backup` needs `python` and exactly one resource provides it, so Reginald
applies `python` first and then starts `backup` with the Python it installed.
The user does not need to know which language `backup` is written in. If the
configuration later gets a second resource that provides `python`, the user
picks one:

```toml
[plugins.backup.runtimes]
python = { resource = "python" }
```

## Host conditions

`when` limits an entry or an override to some hosts. It has two optional keys,
`os` and `arch`, each a name or a list of names. A host matches if it matches
every key that is present. A missing key matches every value, and an empty list
is an error.

| key    | values                      |
| ------ | --------------------------- |
| `os`   | `linux`, `macos`, `windows` |
| `arch` | `aarch64`, `x86_64`         |

```toml
[plugins.homebrew]
when = { os = ["linux", "macos"] }

[resources.rosetta]
type = "macos.rosetta"
when = { os = "macos", arch = "aarch64" }
```

An entry whose `when` does not match the host is removed before anything else
happens, as if it were not in the file. Its paths are not expanded either, so a
variable that only exists on another operating system does not cause an error.

## Overrides

Overrides change entries for some hosts. They are arrays of tables under
`override`:

- `[[override.global]]` changes the top-level settings.
- `[[override.plugins.<name>]]` changes the plugin `<name>`.
- `[[override.resources.<name>]]` changes the resource `<name>`.

```toml
[resources.nvim-config]
type = "file.link"
params = { source = "~/.dotfiles/nvim", target = "~/.config/nvim" }

[[override.resources.nvim-config]]
when = { os = "windows" }
params = { target = '%LOCALAPPDATA%\nvim' }
```

An override has the same keys as what it changes, plus `when` and `replace`.
Every key is optional, and an override without `when` applies to every host.

| override    | keys                                                 |
| ----------- | ---------------------------------------------------- |
| `global`    | `log-level`, `plugin-path`, `jobs`                   |
| `plugins`   | `enable`, `path`, `runtimes`                         |
| `resources` | `type`, `params`, `depends-on`, `provides`, `enable` |

### Order

Overrides whose `when` does not match the host are ignored. The rest are applied
from the least specific to the most specific, so a more specific override wins.
Specificity is the number of hosts the `when` matches: `{ os = "linux" }` is
more specific than `{ os = ["linux", "macos"] }`, and
`{ os = "linux", arch = "x86_64" }` is more specific than both. Overrides that
are equally specific are applied in the order they appear in the file.

Overrides for an entry whose own `when` does not match the host are ignored. An
override for an entry that is not defined anywhere in the file is an error, even
if the override does not match the host, because it is most likely a typo.

### Merging

Values that are a single thing (strings, booleans and integers, like `type`,
`path`, `enable` and `log-level`) replace the old value.

Lists and tables are merged by default:

- Lists (`plugin-path`, `depends-on`, `provides`) are appended to.
- Tables (`runtimes`, `params`) get the new keys, and keys that already exist
  are replaced. The merge is shallow: a nested table in `params` is replaced as
  a whole.

`replace` makes the override replace instead of merge. It is `true` for every
mergeable key, a key name, or a list of key names. `false` and `[]` mean the
default.

```toml
[[override.global]]
when = { os = "windows" }
replace = "plugin-path"
plugin-path = ['C:\reginald\plugins']
```

## Enabling and disabling

`when` and `enable = false` both stop an entry from being used, but they mean
different things. An entry that does not match the host does not exist on that
host. A disabled entry exists but is not used.

| situation                                                            | result                                  |
| -------------------------------------------------------------------- | --------------------------------------- |
| `depends-on` names a resource that does not match the host           | The dependency is ignored on this host. |
| `depends-on` names a disabled resource                               | The dependent is skipped and reported.  |
| A resource's plugin is disabled                                      | The resource is skipped and reported.   |
| A resource's plugin is not listed or does not match the host         | Error.                                  |
| A runtime binding names a disabled resource, or one not on this host | Error.                                  |

A disabled plugin is not searched for, so its manifest does not need to exist.

## Variable expansion

Some values are expanded before they are used:

| value                        | environment variables | `~` |
| ---------------------------- | --------------------- | --- |
| `plugin-path`                | yes                   | yes |
| `plugins.<name>.path`        | yes                   | yes |
| `runtimes` `path` bindings   | yes                   | yes |
| strings in resource `params` | yes                   | no  |

Environment variables are written as `$NAME` or `${NAME}`, and on Windows also
as `%NAME%`. `$NAME` takes the longest run of ASCII letters, digits and `_`.
`$$` is a literal `$`, and on Windows `%%` is a literal `%`. On Linux and macOS,
`%` has no special meaning.

Referring to a variable that is not set is an error, not an empty string. So is
an empty name, an unterminated `${` or `%`, and in `params` a variable whose
value is not valid Unicode.

`~` is replaced with the user's home directory when it is the whole value or is
followed by a path separator. `~user` is not supported.

Expansion happens after overrides have been applied and only for the entries
that match the host.

Because `params` strings are expanded too, a literal `$` in them must be written
as `$$`, and on Windows a literal `%` as `%%`.

## Complete example

```toml
log-level = "info"
plugin-path = ["~/src/reginald-plugins", "$DOTFILES/plugins"]

[plugins.git]
[plugins.file]
[plugins.python]
[plugins.backup]

[resources.dotfiles]
type = "git.clone"
params = { url = "https://example.com/me/dotfiles.git", path = "~/.dotfiles" }

[resources.nvim-config]
type = "file.link"
depends-on = ["dotfiles"]
params = { source = "~/.dotfiles/nvim", target = "~/.config/nvim" }

[resources.python]
type = "python.install"
params = { version = "3.13" }

[resources.nightly-backup]
type = "backup.job"
params = { source = "~/Documents", schedule = "daily" }

[[override.global]]
when = { os = "windows" }
replace = "plugin-path"
plugin-path = ['%LOCALAPPDATA%\reginald\plugins']

[[override.resources.nvim-config]]
when = { os = "windows" }
params = { target = '%LOCALAPPDATA%\nvim' }
```
