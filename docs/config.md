# Reginald Configuration

This document is the reference for Reginald's configuration file. The format is
still unstable and may change without notice.

## Overview

A Reginald configuration is a [TOML](https://toml.io) file that describes the
desired state of a machine. It declares the _plugins_ you want to use and the
_resources_ they manage. Each resource represents one thing on the system, such
as a symlink, a package, or a language runtime. Its _type_ identifies which
plugin handles it, and its `params` describe the target state.

```toml
[plugins.file]

[resources.nvim-config]
type = "file.link"

[resources.nvim-config.params]
source = "~/.dotfiles/nvim"
target = "~/.config/nvim"
symbolic = true
```

During a run, Reginald processes every enabled resource in dependency order.
`reginald plan` previews what would change, and `reginald apply` makes those
changes. A configuration is designed to be self-contained: even the language
runtimes that plugins depend on can be installed as resources in the same
configuration file so running it should always produce the same results.

`reginald check` validates the configuration for the current host without
starting any plugins or changing anything. It checks the same things that `plan`
and `apply` check before they start the first plugin, including the plugin
manifests, [variables](#variable-expansion), [runtimes](#runtimes), and
dependency cycles, and lists the resources that would be
[skipped](#enabling-and-disabling). It does not check the contents of resource
`params` or whether the executables of plugins and runtimes exist.

Unknown keys are rejected everywhere in the file except inside resource
`params`, which are validated by the plugin itself.

## Names

| Name                                                    | Allowed characters                                              |
| ------------------------------------------------------- | --------------------------------------------------------------- |
| Plugin names, type names, and [capabilities](#runtimes) | Non-empty; ASCII letters, digits, `-`, and `_`.                 |
| Resource names                                          | Any non-empty string. Letters, digits, and `-` are recommended. |

Resource types are written as `<plugin>.<type>`, such as `file.link`, where
`<plugin>` is the plugin name and `<type>` is one of the resource types declared
in its manifest.

Names are checked in the whole file, including in
[disabled](#enabling-and-disabling) entries and in entries and overrides that do
not match the current host. This covers plugin and resource names, resource
types, the capabilities in `runtimes` and `provides`, and the resource names in
`depends-on` and `runtimes`, which must not be empty. An invalid name is
therefore an error on every machine.

## Locating the file

If `-c FILE` (`--config`) is passed, or `REGINALD_CONFIG_FILE` environment
variable is set to a non-empty value, Reginald reads that value as the
configuration file path. Relative paths are resolved after all `-C` (`--chdir`)
options are applied.

Otherwise, Reginald checks the paths below in order and uses the first readable
file, ignoring any later ones. Any file that cannot be opened due to
insufficient permissions is skipped.

On Linux and Unix, Reginald follows the
[XDG Base Directory Specification](https://specifications.freedesktop.org/basedir-spec/latest/):

1. `$XDG_CONFIG_HOME/reginald/config.toml`
2. `$XDG_CONFIG_HOME/reginald.toml`
3. `reginald/config.toml` and `reginald.toml` inside each directory in
   `$XDG_CONFIG_DIRS`, in order.

`XDG_CONFIG_HOME` defaults to `~/.config` and `XDG_CONFIG_DIRS` defaults to
`/etc/xdg`. Relative paths in these variables are ignored.

On Windows:

1. `%LOCALAPPDATA%\reginald\config.toml`
2. `%APPDATA%\reginald\config.toml`
3. `%PROGRAMDATA%\reginald\config.toml`

These paths are resolved through the Windows Known Folders API and not by
reading the enrironment variables directly.

## Working directory and relative paths

`-C DIR` (`--chdir`) runs Reginald as though it had been started in `DIR`. You
can pass `-C` more than once, and each directory is resolved relative to the
previous one. When `-C` is not given, Reginald falls back to the
`REGINALD_CHDIR` environment variable if it is set and non-empty.

Relative paths in the configuration are resolved against this working directory.
It is also passed to plugins as `base_dir` for resolving relative paths inside
`params` (see [paths](protocol.md#paths)).

## Settings and their precedence

Several top-level settings can be configured via CLI flags, environment
variables, or the configuration file. Global CLI flags may be passed before or
after the subcommand; repeatable flags (`-C`, `-P`, `-v`) accumulate in order.
Other flags may be given only once, counting both sides of the subcommand. The
highest-precedence source that sets a value wins:

1. Command-line flag
2. Environment variable
3. Matching [global overrides](#overrides)
4. Top-level key in the configuration file
5. Built-in default

| Setting       | Flag                      | Environment variable   |
| ------------- | ------------------------- | ---------------------- |
| `log-level`   | `--log-level`, `-q`, `-v` | `REGINALD_LOG_LEVEL`   |
| `plugin-path` | `-P`, `--plugin-path`     | `REGINALD_PLUGIN_PATH` |
| `jobs`        | `-j`, `--jobs`            | `REGINALD_JOBS`        |

`-q` sets the log level to `error`, `-v` to `info`, `-vv` to `debug`, and `-vvv`
to `trace`. `-q`, `-v`, and `--log-level` are mutually exclusive.

An invalid value in one of these environment variables causes an error even if
the subcommand does not use that setting, unless the corresponding CLI flag
overrides it.

## Top-level keys

| Key           | Type               | Default                   | Meaning                                                          |
| ------------- | ------------------ | ------------------------- | ---------------------------------------------------------------- |
| `log-level`   | string             | `"warn"`                  | `off`, `error`, `warn`, `info`, `debug`, or `trace`.             |
| `plugin-path` | string or string[] | see [below](#plugin-path) | Directories to search for plugins, in order of precedence.       |
| `jobs`        | integer            | available parallelism     | Maximum number of plugins working concurrently. `0` is no limit. |
| `plugins`     | table              | `{}`                      | Plugin declarations; see [plugins](#plugins).                    |
| `resources`   | table              | `{}`                      | Resource declarations; see [resources](#resources).              |
| `override`    | table              | `{}`                      | Host-specific overrides; see [overrides](#overrides).            |

### `plugin-path`

Accepts either a single path or a list of paths. `~` and environment variables
are [expanded](#variable-expansion). Setting this to an empty list disables
search paths so plugins are only loaded via an explicit [`path`](#plugins). An
empty path in the list is an error; use `"."` to search the
[working directory](#working-directory-and-relative-paths).

Passing `-P` (which can be repeated) or setting `REGINALD_PLUGIN_PATH`
(separated by `:` on Unix or `;` on Windows) completely replaces `plugin-path`
from the file. Those values are taken as-is without expansion, since your shell
is expected to expand them. Empty entries in `REGINALD_PLUGIN_PATH`, such as one
left by a leading or trailing separator, are skipped. If no entries remain, the
variable is treated as unset.

When nothing sets `plugin-path`, Reginald uses:

- On Linux and Unix: `$XDG_DATA_HOME/reginald/plugins`, followed by
  `reginald/plugins` in each directory of `$XDG_DATA_DIRS`. `XDG_DATA_HOME`
  defaults to `~/.local/share` and `XDG_DATA_DIRS` defaults to
  `/usr/local/share:/usr/share`.
- On Windows: `%LOCALAPPDATA%\reginald\plugins`, followed by
  `%PROGRAMDATA%\reginald\plugins`. Because plugins are installed software, the
  roaming folder is not searched.

### `jobs`

Reginald runs at most one process per plugin and sends it one request at a time,
so `jobs` controls how many plugins can work in parallel. Valid values are
non-negative integers, where `0` means no limit. The default is the available
parallelism reported by the system. If Reginald cannot determine it, the default
is 1.

Only plugins that are working on a resource count towards the limit. A plugin
that has been started can stay running while it waits for its next resource.

## Plugins

Every plugin referenced in the configuration must be declared under `plugins`,
keyed by its name. The table itself can be empty.

```toml
[plugins.file]

[plugins.python]
path = "~/src/reginald-python"
```

| Key        | Type    | Default | Meaning                                                                                      |
| ---------- | ------- | ------- | -------------------------------------------------------------------------------------------- |
| `enable`   | boolean | `true`  | Set to `false` to disable the plugin; see [enabling and disabling](#enabling-and-disabling). |
| `path`     | string  |         | Explicit path to the plugin directory. Skips searching `plugin-path`.                        |
| `runtimes` | table   | `{}`    | Explicit bindings for the plugin's runtimes; see [runtimes](#runtimes).                      |
| `when`     | table   |         | Hosts this entry applies to; see [host conditions](#host-conditions).                        |

Without `path`, Reginald searches each directory in
[`plugin-path`](#plugin-path) for `<name>/plugin.toml` and uses the first match.
With `path`, it looks for `plugin.toml` directly inside that directory instead.
Directories where the file does not exist are skipped, but a file that exists
and cannot be read, or whose existence cannot be determined, for example because
of insufficient permissions, is an error. Reginald does not fall back to a later
directory in that case. `~` and environment variables in `path` are
[expanded](#variable-expansion).

The `name` field in the plugin's manifest must match its key under `plugins`.

## Resources

Resources are declared under `resources`, keyed by their name.

```toml
[resources.dotfiles-bin]
type = "file.link"
depends-on = ["dotfiles"]

[resources.dotfiles-bin.params]
source = "~/.dotfiles/bin"
target = "~/.local/bin"
symbolic = true
```

| Key          | Type     | Default    | Meaning                                                                                        |
| ------------ | -------- | ---------- | ---------------------------------------------------------------------------------------------- |
| `type`       | string   | (required) | `<plugin>.<type>`. Selects the plugin and resource type.                                       |
| `params`     | table    | `{}`       | Desired state passed through to the plugin.                                                    |
| `depends-on` | string[] | `[]`       | Resources that must succeed before this one runs.                                              |
| `provides`   | string[] | `[]`       | Extra capabilities this resource provides beyond those declared by its type.                   |
| `enable`     | boolean  | `true`     | Set to `false` to disable the resource; see [enabling and disabling](#enabling-and-disabling). |
| `when`       | table    |            | Hosts this entry applies to; see [host conditions](#host-conditions).                          |

### `type`

The plugin named before the dot must be declared under `plugins`, and the type
after the dot must exist as a resource in that plugin's manifest. This is not
checked for [disabled](#enabling-and-disabling) resources, and the type cannot
be checked if the plugin is disabled.

### `params`

`params` are owned by the plugin. Reginald does not interpret them beyond two
steps:

- It [expands environment variables](#variable-expansion) in every string value,
  including strings nested inside arrays and tables, but never in table keys. It
  leaves `~` untouched because it cannot tell which strings are paths; plugins
  handle `~` expansion for path fields themselves.
- It converts the values to JSON before sending them to the plugin, so TOML
  dates, times, `inf`, and `nan` are not allowed (see
  [values](protocol.md#values)).

The plugin validates `params` and rejects unknown keys or mismatched types.
Relative paths are resolved against the
[working directory](#working-directory-and-relative-paths).

The `params` of a resource that is known to be
[skipped](#enabling-and-disabling) are neither expanded nor converted.

### `depends-on`

A resource only runs once all of its dependencies have succeeded. If a
dependency fails, everything that depends on it, directly or through other
resources, is skipped. Other resources still run.

Independent resources may run in parallel up to the [`jobs`](#jobs) limit. Ready
resources are started in alphabetical order by name, so setting `jobs = 1`
always runs them in the same order. With a higher limit, a resource whose plugin
is still working on another one waits, and the next ready resource of a free
plugin is started instead.

Plugins can also introduce implicit dependencies through their
[runtimes](#runtimes).

After applying [overrides](#overrides), Reginald checks the dependencies of each
enabled resource on the current host. If a dependency is undefined or its
[`when` condition](#host-conditions) excludes this host, Reginald rejects the
configuration before starting any plugins. Dependency cycles are also errors,
including ones that go through [runtimes](#runtimes) or through resources that
would be skipped. A disabled resource cannot be a part of a cycle because its
own dependencies are not used. If a dependency is
[disabled](#enabling-and-disabling) or skipped for another known reason,
Reginald skips the dependent resource and reports why. This continues through
the whole chain of dependents.

If both resources apply to the same hosts, give them the same `when` condition.
If only the prerequisite is platform-specific, add the dependency in an
override. In this example, the backup runs on every host. On macOS it waits for
Reginald to clone the shortcuts repository into the backup directory.

```toml
[resources.shortcuts]
type = "git.clone"
when = { os = "macos" }
params = { url = "https://example.com/shortcuts.git", path = "~/Documents/shortcuts" }

[resources.nightly-backup]
type = "backup.job"
params = { source = "~/Documents", schedule = "daily" }

[[override.resources.nightly-backup]]
when = { os = "macos" }
depends-on = ["shortcuts"]
```

### `provides`

Lists extra [capabilities](#runtimes) that this resource provides, in addition
to any declared for its type in the plugin manifest. This is useful for generic
resource types that can install many different things: for instance, a resource
that installs Node.js through a system package manager would set
`provides = ["node"]`.

## Runtimes

Some plugins are written in interpreted languages like Python or invoke external
programs to do their work. Those dependencies are called _capabilities_: a
capability is a name such as `python` that maps to an executable on the system.
A plugin lists the capabilities it needs under
[`requires`](manifest.md#requires) in its manifest, and its `command` can launch
with one using placeholder syntax like `{python}`.

Before starting a plugin, Reginald resolves each required capability in order:

1. If the plugin's `runtimes` table binds the capability, use that binding.
2. Otherwise, if exactly one enabled resource on this host provides the
   capability, use that resource.
3. Otherwise, fail with an error.

This is checked before anything runs, for every plugin that handles at least one
enabled resource on this host. A skipped resource still counts as a provider in
the second step, but what the type of a resource provides is not known if its
plugin is [disabled](#enabling-and-disabling).

Reginald never searches `PATH` for capabilities, since doing so would make runs
depend on whatever happens to be installed on the machine. If you want to use an
existing system executable, bind it explicitly with `path`.

Each runtime binding is a table with a single key:

| Key        | Meaning                                                                                                                       |
| ---------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `path`     | Path to the executable. `~` and environment variables are [expanded](#variable-expansion). Must exist when the plugin starts. |
| `resource` | Name of a resource that provides the capability. Must be enabled and match the current host.                                  |

When resolving a plugin's runtimes, Reginald warns about bindings for
capabilities the plugin does not require. It ignores those bindings without
expanding their paths or looking up their resources. The binding's structure and
[names](#names) are still checked when the config is read.

`reginald list` reads plugin manifests without resolving runtimes, so it doesn't
check binding targets or expand runtime paths. Use `reginald check` for that.

When a capability comes from a resource, every resource managed by that plugin
automatically depends on the providing resource (and transitively on its
dependencies). If the providing resource is skipped, so are the resources that
depend on it. The providing resource reports the executable's path when it is
planned or applied (see [plan](protocol.md#plan)). During `reginald plan`, if
that resource has not been applied yet and its path is not yet known, resources
handled by the dependent plugin are reported as unknown until `apply`.

A plugin cannot require a capability that it provides itself. This also applies
to capabilities added with [`provides`](#provides) on an enabled resource, even
if the plugin binds the capability to a path or a different resource.

For example, suppose the `python` plugin's manifest says its `install` resource
type provides `python`, and the `backup` plugin is written in Python:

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

Because `backup` requires `python` and only one resource provides it, Reginald
applies `python` first and launches `backup` with the newly installed
interpreter. You do not even need to know which language `backup` is written in.
If you later add a second resource that provides `python`, resolve the ambiguity
by binding one explicitly:

```toml
[plugins.backup.runtimes]
python = { resource = "python" }
```

## Host conditions

`when` restricts a plugin, resource, or override to specific hosts. It accepts
two optional keys, `arch` and `os`, each taking either a single value or a list
of values. A host matches if it satisfies every key present. Omitting a key
matches all values for that field, while an empty list is an error.

| Key    | Values                      |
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

If an entry's `when` condition does not match the current host, Reginald
excludes it and skips expansion of its paths and variables. An enabled resource
cannot [depend](#depends-on) on an excluded one.

## Overrides

Overrides let you tailor settings, plugins, or resources for particular hosts.
They are defined as arrays of tables under `override`:

- `[[override.global]]` overrides top-level settings.
- `[[override.plugins.<name>]]` overrides the plugin `<name>`.
- `[[override.resources.<name>]]` overrides the resource `<name>`.

```toml
[resources.nvim-config]
type = "file.link"
params = { source = "~/.dotfiles/nvim", target = "~/.config/nvim" }

[[override.resources.nvim-config]]
when = { os = "windows" }
params = { target = '%LOCALAPPDATA%\nvim' }
```

An override accepts the same keys as the target it modifies, plus `when` and
`replace`. Every key is optional, and omitting `when` makes the override apply
to all hosts.

| Override    | Keys                                                 |
| ----------- | ---------------------------------------------------- |
| `global`    | `log-level`, `plugin-path`, `jobs`                   |
| `plugins`   | `enable`, `path`, `runtimes`                         |
| `resources` | `type`, `params`, `depends-on`, `provides`, `enable` |

### Order

Overrides whose `when` does not match the current host are skipped. The
remaining ones are applied from least specific to most specific, so narrower
rules win. Specificity is determined by how many hosts a `when` clause matches:
`{ os = "linux" }` is more specific than `{ os = ["linux", "macos"] }`, and
`{ os = "linux", arch = "x86_64" }` is more specific than both. Ties are broken
by file order.

Overrides targeting an entry whose own `when` excludes the current host are
ignored. Targeting an entry that is not defined anywhere in the file is always
an error even if the override itself does not match the current host.

### Merging

Scalar values (strings, booleans, and integers, such as `type`, `path`,
`enable`, and `log-level`) simply replace the previous value.

Lists and tables are merged by default:

- Lists (`plugin-path`, `depends-on`, `provides`) have the new items appended.
- Tables (`runtimes`, `params`) gain any new keys and overwrite existing ones.
  Merging is shallow, so a nested table inside `params` is replaced as a whole.

Use `replace` to overwrite mergeable keys instead of merging them. Set it to
`true` to replace all mergeable keys in the override, or pass a single key name
or list of key names. `false` and `[]` preserve the default merging behavior.

```toml
[[override.global]]
when = { os = "windows" }
replace = "plugin-path"
plugin-path = ['C:\reginald\plugins']
```

## Enabling and disabling

Both `when` and `enable = false` prevent an entry from running, but they have
different semantics. An entry excluded by `when` is treated as if it does not
exist on that host; a disabled entry still exists in the configuration, it is
just not used.

| Situation                                                                 | Result                                 |
| ------------------------------------------------------------------------- | -------------------------------------- |
| `depends-on` names a resource excluded by `when` on this host             | Error.                                 |
| `depends-on` names a disabled or skipped resource                         | The dependent is skipped and reported. |
| A resource's plugin is disabled                                           | The resource is skipped and reported.  |
| A resource's plugin is not declared or is excluded by `when` on this host | Error.                                 |
| A required runtime is bound to a disabled or excluded resource            | Error.                                 |
| A resource that provides a runtime for a plugin is skipped                | The plugin's resources are skipped.    |

The resource rules above apply to enabled resources. The dependencies and the
plugin of a disabled resource are not checked. Reginald resolves
[runtimes](#runtimes) only for enabled plugins that handle at least one enabled
resource on this host.

Reginald does not look up disabled plugins on disk so their manifests do not
need to exist. It also does not expand or check the paths of a disabled plugin,
so they may refer to variables that are not set. The same applies to the
`params` of every resource that is known to be skipped before the run starts:
one that is disabled, whose plugin is disabled, or that depends on such a
resource directly, through other resources, or through a [runtime](#runtimes).
[Names](#names) are still checked.

## Variable expansion

Reginald expands variables in certain fields before using them:

| Value                        | Environment variables | `~` |
| ---------------------------- | --------------------- | --- |
| `plugin-path`                | yes                   | yes |
| `plugins.<name>.path`        | yes                   | yes |
| `runtimes` `path` bindings   | yes                   | yes |
| strings in resource `params` | yes                   | no  |

Environment variables can be written as `$NAME` or `${NAME}`, and on Windows
also as `%NAME%`. `$NAME` consumes the longest run of ASCII letters, digits, and
`_`. Write `$$` for a literal `$`, and on Windows `%%` for a literal `%`. On
Linux and macOS, `%` is treated as a regular character.

Referencing an unset variable is an error rather than expanding to an empty
string. Empty variable names, unterminated `${` or `%` sequences, and (inside
`params`) variables whose values are not valid Unicode are also errors. A
variable can be set to an empty value, but a path that is empty after expansion
is an error.

`~` expands to the user's home directory when it makes up the entire value or is
immediately followed by a path separator. `~user` syntax is not supported. Using
`~` is an error if the home directory cannot be determined or is not an absolute
path.

Expansion runs after overrides are applied, and only for entries that match the
current host and are not [disabled](#enabling-and-disabling). Resource `params`
are expanded last, and only if the resource is not known to be
[skipped](#enabling-and-disabling).

Because strings in `params` are expanded too, escape a literal `$` as `$$` (and
on Windows, a literal `%` as `%%`).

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
