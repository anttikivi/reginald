# Reginald Plugin Protocol, Version 0 (draft)

Version 0 of the Reginald plugin protocol is unstable and may change without
notice.

The key words MUST, MUST NOT, SHOULD and MAY are used as described in
[RFC 2119](https://www.rfc-editor.org/rfc/rfc2119).

## Overview

A plugin is an executable that Reginald (the _core_) starts as a child process.
The core and the plugin exchange
[JSON-RPC 2.0](https://www.jsonrpc.org/specification) messages over the plugin's
standard input and output. Any language that can read lines from standard input
and write lines to standard output can implement a plugin.

The core owns the configuration, the ordering of resources, and all decisions. A
plugin only knows how to inspect and change one kind of thing on the system (for
example files, packages, or services).

This document covers the wire protocol. The plugin manifest, which tells the
core how to find and start a plugin, is specified in
[`manifest.md`](manifest.md). The user's configuration is specified in
[`config.md`](config.md).

## Transport

- The core writes requests to the plugin's standard input and reads responses
  from its standard output.
- Standard output carries protocol messages and nothing else. The plugin MUST
  NOT write anything else to standard output, and MUST NOT write anything to
  standard output before it has received `handshake`.
- Both sides MUST flush after each message. Otherwise buffering can leave both
  processes waiting for each other.
- A plugin that starts child processes (a package manager, say) MUST NOT let
  them inherit standard input or standard output. A child that reads standard
  input would consume protocol messages. The plugin MUST capture the output of
  its children and forward it as `log` notifications, or redirect it to standard
  error.
- Standard error is free-form text for humans. The core passes it through to its
  own log as is, and MUST keep reading it for as long as the plugin runs, so
  that the plugin never blocks on a full pipe. Printing to standard error is
  generally discouraged.
- When standard input reaches end of file, the plugin MUST finish the request it
  is handling, if any, and then SHOULD exit.

### Framing

Each message is one JSON object, encoded as UTF-8, serialized without any
newline character (`0x0A`) inside it, and terminated by a single `\n`. JSON
escapes newlines inside strings as `\n`, so compact serialization always
satisfies this.

```text
{"jsonrpc":"2.0","id":1,"method":"handshake","params":{...}}\n
```

- A receiver SHOULD ignore a trailing `\r` before `\n` and MUST ignore empty
  lines.
- A plugin answers a line that is not valid JSON with a parse error (`-32700`)
  with `id` set to `null`, and then continues with the next line. When the core
  receives an error whose `id` is `null`, the outstanding request counts as
  failed.
- The core never sends responses. If the plugin sends a line that is not valid
  JSON, a message that is not allowed by this document, or a response whose `id`
  is neither `null` nor the id of the outstanding request, the core kills the
  plugin and the outstanding request counts as failed.
- JSON-RPC batch messages (arrays) are not supported. Every message MUST be an
  object.

## Messages

The protocol uses a subset of JSON-RPC 2.0. `jsonrpc` MUST always be `"2.0"`.

**Request** (core to plugin). `id` is an integer; the core numbers its requests
from 1. `params` is an object and MAY be omitted, in which case it means `{}`.
Arrays are not allowed as `params`.

```json
{ "jsonrpc": "2.0", "id": 1, "method": "plan", "params": {} }
```

**Response** (plugin to core). `id` is the id of the request. Exactly one of
`result` or `error` MUST be present. `result` MAY be `null`: a present `null` is
not the same as an absent member, and implementations MUST NOT treat them alike.

```json
{"jsonrpc":"2.0","id":1,"result":{}}
{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"permission denied: /etc/hosts"}}
```

**Error.** `code` (integer) and `message` (string, for humans) are required.
`data` (any JSON value) is optional.

**Notification** (either direction). Same as a request without `id`. The
receiver MUST NOT respond.

### Direction and ordering

- The core sends requests and notifications. The plugin sends responses and
  notifications. In version 0 a plugin MUST NOT send requests.
- The core runs at most one process of each plugin. It sends one request at a
  time to a process and waits for its response before the next one. Requests to
  different plugins MAY run in parallel. The plugin MAY send notifications at
  any time while a request is outstanding.
- There is no cancellation. The core MAY set a timeout, but SHOULD NOT set one
  for `apply` by default, as installing a package can take long. A plugin that
  does not respond in time is killed and the request counts as failed.
- The core MUST start plugins so that an interrupt from the terminal (Ctrl-C) is
  not delivered to them directly, for example in their own process group. When
  the core is interrupted, it stops sending new requests, waits for the
  outstanding ones, and shuts the plugins down. A second interrupt MAY kill
  them.
- A plugin MUST NOT prompt on the terminal, and MUST run its child processes
  non-interactively.
- A request with an unknown method gets error `-32601`. An unknown notification
  is ignored.
- Receivers MUST ignore unknown members in messages, `params` and `result`
  objects, so fields can be added without breaking older peers. (Resource
  `params` are user configuration and are handled differently, see
  [resources](#resources).)

### Errors

The standard JSON-RPC codes are used as is: `-32700` parse error, `-32600`
invalid request, `-32601` method not found, `-32602` invalid params and `-32603`
internal error. Reginald adds these in the implementation-defined range:

| code     | name              | meaning                                                                  |
| -------- | ----------------- | ------------------------------------------------------------------------ |
| `-32000` | failed            | The plugin tried and could not do it. The core stops the dependents.     |
| `-32001` | unsupported       | This system cannot do it (wrong OS, missing tool). The core MAY skip it. |
| `-32002` | permission_denied | The plugin lacks the privileges to do it.                                |
| `-32003` | incompatible      | The plugin speaks none of the offered protocol versions.                 |
| `-32004` | invalid_resource  | The resource's `params` are invalid. This is a user configuration error. |

`-32602` is only for a malformed request, meaning a bug in the core. Problems in
the user's resource `params` are always `-32004`.

## Lifecycle

1. The core starts the plugin when the first resource that needs it is reached.
   Before that, it resolves every capability in the manifest's `requires`. A
   capability that comes from a resource is known once that resource has been
   applied, or in a run that only plans, once its `plan` reported the location
   (see [runtimes](config.md#runtimes)). The command comes from the manifest,
   and the working directory is the plugin directory.
2. The core sends `handshake`. The plugin responds.
3. The core sends any number of `plan` and `apply` requests.
4. The core sends `shutdown`. The plugin responds with `null` and exits with
   status 0. If it does not exit within a grace period chosen by the core, the
   core kills it. If the plugin exits at any other time, the core treats the
   outstanding request as failed.

## Methods

### Handshake

Request `handshake`, core to plugin. Always the first message.

Params:

| field       | type               | meaning                                                                                                                                                 |
| ----------- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `protocols` | unsigned integer[] | Protocol versions the core can speak. In this version, `[0]`.                                                                                           |
| `core`      | string             | The core's version.                                                                                                                                     |
| `system`    | object             | `os` (`linux`, `macos` or `windows`), `arch` (`aarch64` or `x86_64`) and `elevated` (boolean, true when running with administrator or root privileges). |
| `base_dir`  | string             | Absolute path of the current run's base directory, i.e. working directory.                                                                              |
| `runtimes`  | object             | The resolved capabilities: each name in the manifest's `requires`, mapped to the absolute path of an executable. `{}` if it has none.                   |

Result:

| field       | type             | meaning                                                         |
| ----------- | ---------------- | --------------------------------------------------------------- |
| `protocol`  | unsigned integer | The version the plugin will speak, taken from `protocols`.      |
| `name`      | string           | The plugin name. MUST match the manifest.                       |
| `version`   | string           | The plugin version.                                             |
| `resources` | string[]         | The resource types the plugin handles. MUST match the manifest. |

If the plugin speaks none of the offered versions, it responds with error
`-32003` (incompatible). If `name` or `resources` do not match the manifest, the
core refuses to use the plugin. Resource types are written without the plugin
prefix (`link`, not `file.link`), both here and in the manifest. `resources` is
compared as a set, so the order does not matter.

`base_dir` and the paths in `runtimes` are JSON strings, so the core MUST fail
with a clear error if a path is not valid UTF-8. It MUST NOT convert it lossily.

A plugin SHOULD use the paths in `runtimes` instead of looking the programs up
from `PATH`, so that the user's configuration decides which programs are used.

### Plan

Request `plan`, core to plugin. Read-only: it MUST NOT change the system. The
plugin inspects the system and reports what `apply` would do.

Params:

| field      | type     | meaning                                                                                                              |
| ---------- | -------- | -------------------------------------------------------------------------------------------------------------------- |
| `type`     | string   | One of the resource types from `handshake`, without the plugin prefix.                                               |
| `name`     | string   | The name of this resource, unique in the configuration.                                                              |
| `params`   | object   | The resource's desired state, see [resources](#resources). Values may be any JSON type except `null`.                |
| `provides` | string[] | The capabilities this resource provides: those of its type in the manifest and those the user listed. Usually empty. |

Result:

| field      | type     | meaning                                                                                      |
| ---------- | -------- | -------------------------------------------------------------------------------------------- |
| `changes`  | object[] | What `apply` would change. Empty when the resource is satisfied.                             |
| `provides` | object   | The capabilities from `provides` whose location is known, mapped to their executable's path. |

Each change is an object with `op` (`"create"`, `"update"` or `"remove"`) and
`summary` (a one-line description for humans). The core displays an unknown `op`
as given and counts it as a change.

`provides` MAY be omitted when the params have no `provides`. When `changes` is
empty, `provides` MUST map every capability in the params' `provides` to the
absolute path of an executable. When there are changes, the plugin SHOULD
include the capabilities whose location is already known and will not change,
and MUST leave out the rest, since it cannot know where `apply` will put them.
The core reports the resources that need a missing capability as unknown until
apply.

For example, planning a Python installation that is already in place:

```text
-> {"jsonrpc":"2.0","id":2,"method":"plan","params":{"type":"install","name":"python","params":{"version":"3.13"},"provides":["python"]}}
<- {"jsonrpc":"2.0","id":2,"result":{"changes":[],"provides":{"python":"/home/me/.local/share/reginald-python/3.13/bin/python3"}}}
```

A resource can depend on others that have not been applied yet, so `plan` may
see a system that is not ready for it. If a dependency has pending or unknown
changes and `plan` fails, or if the plugin cannot be started because its runtime
is provided by a resource that has not been applied yet, the core reports the
resource as unknown until apply instead of failed. Error `-32004`
(invalid_resource) is always reported as an error, because applying the
dependencies does not fix it.

### Apply

Request `apply`, core to plugin. Same params as `plan`. The plugin makes the
system match the desired state.

Result: the same fields as for `plan`. `changes` lists the changes that were
actually made, and is empty when nothing needed to be done. `provides` MUST map
every capability in the params' `provides` to the absolute path of an
executable, whether or not anything changed. If it cannot, the plugin responds
with an error instead: `-32004` (invalid_resource) if the resource does not
provide the capability at all, `-32000` (failed) otherwise. The core treats a
missing or relative path as a failed `apply`.

`apply` MUST be idempotent:

- `apply` MUST check the current state itself. It MUST NOT assume an earlier
  `plan` is still accurate, and the core MAY call it without one.
- When the resource is already satisfied, `apply` MUST NOT modify the system and
  MUST return empty `changes`.
- After a successful `apply`, a `plan` with the same params MUST return empty
  `changes`.
- If `apply` fails halfway, the plugin SHOULD leave the system in a state from
  which running `apply` again converges. If it made changes before failing, the
  error's `data` SHOULD be `{"changes": [...]}`, listing them in the same form
  as the result.

### Shutdown

Request `shutdown`, core to plugin. No params. The plugin responds with `null`,
then exits with status 0.

### Log

Notification `log`, plugin to core. The core treats an unknown `level` as
`info`.

| field     | type   | meaning                                              |
| --------- | ------ | ---------------------------------------------------- |
| `level`   | string | `error`, `warn`, `info`, `debug` or `trace`.         |
| `message` | string | The message. The core prints it with its own logger. |

## Resources

The core expands variables in resource `params` (see [values](#values)) and does
not interpret them otherwise. The plugin validates them. Unlike protocol
messages, unknown keys in resource `params` SHOULD be rejected, because they are
usually typos in the user's configuration. A plugin responds to invalid `params`
with error `-32004` and a `message` that names the offending field. It MUST NOT
silently coerce a value to another type.

### Values

The user writes `params` in TOML and the core converts them to JSON:

- Strings, integers, floats, booleans, arrays and tables become the
  corresponding JSON values.
- JSON has no dates, times or non-finite floats (`inf`, `nan`). The core rejects
  them with an error before starting the plugin.
- Integers are signed 64-bit, written without a fraction or an exponent. A
  plugin MUST NOT round an integer its JSON parser cannot represent exactly. It
  MUST reject it as invalid instead.
- The core expands environment variables in all string values, including those
  in nested arrays and tables, but not in keys. The syntax is in
  [variable expansion](config.md#variable-expansion). The core does not expand
  `~`, as it does not know which strings are paths.

### Paths

- A plugin MUST expand `~` to the user's home directory at the start of a path,
  when it is the whole path or is followed by a path separator. This comes
  before resolving relative paths.
- A plugin MUST resolve relative filesystem paths in `params` against
  `base_dir`, and MUST NOT rely on its working directory for this.
- This applies only to fields that mean a path on this system, and only where
  that is what the path is relative to. A relative symlink target, for example,
  is meaningful as written and resolves from the link's directory.
- A child process that receives user-supplied relative paths SHOULD be started
  with `base_dir` as its working directory.
- On Windows, a plugin SHOULD reject the half-relative forms `C:foo` and `\foo`.

## Not in version 0

These are left out on purpose, to keep the first version small. Later versions
may add them.

- Cancelling a request.
- Requests from the plugin to the core.
- Several processes of one plugin.
- Removing resources that were deleted from the configuration. The core keeps no
  state between runs, so it does not know about them.
- Capabilities that depend on `params` without the user listing them in
  `provides`. This would need a request that asks the plugin what a resource
  provides before anything is planned.
- Capabilities other than executables, such as libraries or directories.

## Example session

```text
-> {"jsonrpc":"2.0","id":1,"method":"handshake","params":{"protocols":[0],"core":"0.1.0","system":{"os":"linux","arch":"x86_64","elevated":false},"base_dir":"/home/me/dots","runtimes":{}}}
<- {"jsonrpc":"2.0","id":1,"result":{"protocol":0,"name":"file","version":"0.1.0","resources":["link"]}}
-> {"jsonrpc":"2.0","id":2,"method":"plan","params":{"type":"link","name":"nvim-config","params":{"symbolic":true,"force":true,"source":"~/.dotfiles/nvim","target":"~/.config/nvim"},"provides":[]}}
<- {"jsonrpc":"2.0","id":2,"result":{"changes":[{"op":"create","summary":"symbolic link /home/me/.config/nvim -> /home/me/.dotfiles/nvim"}]}}
-> {"jsonrpc":"2.0","id":3,"method":"apply","params":{"type":"link","name":"nvim-config","params":{"symbolic":true,"force":true,"source":"~/.dotfiles/nvim","target":"~/.config/nvim"},"provides":[]}}
<- {"jsonrpc":"2.0","method":"log","params":{"level":"info","message":"creating symbolic link"}}
<- {"jsonrpc":"2.0","id":3,"result":{"changes":[{"op":"create","summary":"symbolic link /home/me/.config/nvim -> /home/me/.dotfiles/nvim"}]}}
-> {"jsonrpc":"2.0","id":4,"method":"shutdown"}
<- {"jsonrpc":"2.0","id":4,"result":null}
```
