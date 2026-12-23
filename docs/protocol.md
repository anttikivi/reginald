# Reginald Plugin Protocol

Version 0 (draft). Version 0 of the Reginald plugin protocol is unstable and may
change without notice.

The key words MUST, MUST NOT, SHOULD, SHOULD NOT, and MAY are used as described
in [RFC 2119](https://www.rfc-editor.org/rfc/rfc2119).

## Overview

A plugin is an executable launched by Reginald as a child process. Reginald and
the plugin communicate using
[JSON-RPC 2.0](https://www.jsonrpc.org/specification) messages over the plugin's
standard input and standard output, so plugins can be written in any language
capable of reading and writing lines on stdin and stdout.

Reginald owns the configuration, resource ordering, and execution decisions. A
plugin is only responsible for inspecting and managing one kind of thing on the
system, such as files, packages, or services.

This document specifies the wire protocol. The plugin manifest format is
specified in [`manifest.md`](manifest.md), and the user configuration format is
documented in [`config.md`](config.md).

## Transport

- Reginald writes requests to the plugin's standard input and reads responses
  from its standard output.
- Standard output is reserved exclusively for protocol messages. A plugin MUST
  NOT write anything else to standard output, and MUST NOT write to it before
  receiving `handshake`.
- Both sides MUST flush after every message.
- If a plugin spawns child processes (such as a package manager), it MUST NOT
  let them inherit standard input or standard output. Instead, the plugin MUST
  capture its children's output and either forward it via `log` notifications or
  redirect it to standard error.
- Standard error is free-form text for humans. Reginald forwards it to its own
  log as-is and MUST keep draining it for as long as the plugin runs so the
  plugin never blocks on a full pipe. Writing to standard error is generally
  discouraged; prefer `log` notifications.
- When standard input reaches EOF, the plugin MUST finish any in-flight request
  and then SHOULD exit.

### Framing

Each message is a single UTF-8 JSON object containing no literal newline
(`0x0A`) bytes, terminated by a single `\n`. Because JSON escapes newlines
inside strings as `\n`, compact serialization always satisfies this.

```text
{"jsonrpc":"2.0","id":1,"method":"handshake","params":{...}}\n
```

- A receiver SHOULD tolerate a trailing `\r` before `\n` and MUST ignore empty
  lines.
- If a plugin receives a line that is not valid JSON, it replies with a parse
  error (`-32700`) whose `id` is `null` and moves on to the next line. When
  Reginald receives an error with `id: null`, it treats the outstanding request
  as failed.
- Reginald never sends responses. If a plugin writes invalid JSON, sends a
  message disallowed by this specification, or replies with an `id` that is
  neither `null` nor the outstanding request's ID, Reginald kills the plugin and
  marks the outstanding request as failed.
- JSON-RPC batch messages (arrays) are not supported. Every message MUST be a
  JSON object.

## Messages

The protocol uses a subset of JSON-RPC 2.0, where `jsonrpc` MUST always be
`"2.0"`.

**Request** (Reginald to plugin): `id` is an integer, numbered starting from 1
by Reginald. `params` is an object and MAY be omitted, which is equivalent to
`{}`. An arrays is not allowed as `params`.

```json
{ "jsonrpc": "2.0", "id": 1, "method": "plan", "params": {} }
```

**Response** (plugin to Reginald): `id` matches the request's id. Exactly one of
`result` or `error` MUST be present. `result` MAY be `null`. A present `null` is
distinct from an omitted member, and implementations MUST NOT treat them as the
same.

```json
{"jsonrpc":"2.0","id":1,"result":{}}
{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"permission denied: /etc/hosts"}}
```

**Error**: `code` (integer) and `message` (human-readable string) are required;
`data` (any JSON value) is optional.

**Notification** (either direction): formatted like a request without an `id`.
The receiver MUST NOT respond.

### Direction and ordering

- Reginald sends requests and notifications. The plugin sends responses and
  notifications. In version 0, a plugin MUST NOT send requests.
- Reginald runs at most one process per plugin, sending one request at a time
  and waiting for its response before sending the next. Requests to different
  plugins MAY run concurrently. A plugin MAY emit notifications at any time
  while a request is in flight.
- Requests cannot be cancelled. Reginald MAY enforce a timeout, but SHOULD NOT
  set one on `apply` by default since operations like package installation can
  take a long time. If a plugin fails to respond before a timeout expires,
  Reginald kills it and marks the request as failed.
- Reginald MUST start plugins in a way that prevents terminal interrupts
  (Ctrl-C) from being delivered to them directly, such as in their own process
  group. When interrupted, Reginald stops dispatching new requests, waits for
  in-flight requests to finish, and shuts the plugins down cleanly. A second
  interrupt MAY kill them immediately.
- A plugin MUST NOT prompt on the terminal and MUST run child processes
  non-interactively.
- A request for an unknown method returns error `-32601`. Unknown notifications
  are ignored.
- Receivers MUST ignore unknown fields in protocol messages, `params`, and
  `result` objects so new fields can be added without breaking older peers.
  (Resource `params` come from user configuration and follow different rules;
  see [resources](#resources).)

### Errors

Standard JSON-RPC error codes keep their usual meanings: `-32700` parse error,
`-32600` invalid request, `-32601` method not found, `-32602` invalid params,
and `-32603` internal error. Reginald defines the following codes in the
implementation-defined range:

| Code     | Name              | Meaning                                                                                  |
| -------- | ----------------- | ---------------------------------------------------------------------------------------- |
| `-32000` | failed            | The operation failed. Reginald skips dependent resources.                                |
| `-32001` | unsupported       | This system cannot perform the operation (wrong OS, missing tool). Reginald MAY skip it. |
| `-32002` | permission_denied | The plugin lacks the required privileges.                                                |
| `-32003` | incompatible      | The plugin supports none of the offered protocol versions.                               |
| `-32004` | invalid_resource  | The resource's `params` are invalid (a user configuration error).                        |

Reserve `-32602` for malformed protocol requests, which indicate a bug in
Reginald. Problems in user-provided resource `params` always use `-32004`.

## Lifecycle

1. Reginald starts a plugin lazily when execution reaches the first resource
   that needs it. Before launching it, Reginald resolves every capability in the
   manifest's `requires`. A capability provided by another resource becomes
   known once that resource has been applied (or, during a plan-only run, once
   its `plan` reports the location; see [runtimes](config.md#runtimes)). The
   plugin is launched using `command` from its manifest with its plugin
   directory as the working directory.
2. Reginald sends `handshake` and waits for the plugin's response.
3. Reginald sends any number of `plan` and `apply` requests.
4. Reginald sends `shutdown`. The plugin responds with `null` and exits with
   status 0. If it does not exit within Reginald's grace period, Reginald kills
   it. If a plugin exits unexpectedly at any other point, Reginald treats any
   outstanding request as failed.

## Methods

### Handshake

Request `handshake`, Reginald to plugin. Always the first message sent.

Params:

| Field       | Type               | Meaning                                                                                                                                                   |
| ----------- | ------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `protocols` | unsigned integer[] | Protocol versions Reginald supports. For this version, `[0]`.                                                                                             |
| `reginald`  | string             | Reginald's version string.                                                                                                                                |
| `system`    | object             | `os` (`linux`, `macos`, or `windows`), `arch` (`aarch64` or `x86_64`), and `elevated` (boolean, true when running with root or administrator privileges). |
| `base_dir`  | string             | Absolute path to the current run's working directory.                                                                                                     |
| `runtimes`  | object             | Resolved capabilities: each name in the manifest's `requires`, mapped to an executable's absolute path (`{}` if none).                                    |

Result:

| Field       | Type             | Meaning                                                        |
| ----------- | ---------------- | -------------------------------------------------------------- |
| `protocol`  | unsigned integer | Protocol version chosen by the plugin from `protocols`.        |
| `name`      | string           | Plugin name. MUST match the manifest.                          |
| `version`   | string           | Plugin version.                                                |
| `resources` | string[]         | Resource types handled by the plugin. MUST match the manifest. |

If the plugin does not support any of the offered versions, it responds with
error `-32003` (`incompatible`). If `name` or `resources` do not match the
manifest, Reginald refuses to use the plugin. Resource types omit the plugin
prefix (`link`, not `file.link`) both here and in the manifest. `resources` is
compared as a set, so ordering does not matter.

Because `base_dir` and the paths in `runtimes` are encoded as JSON strings,
Reginald MUST fail with a clear error if any path is not valid UTF-8 and MUST
NOT convert it lossily.

A plugin SHOULD use the paths provided in `runtimes` instead of looking up
programs on `PATH`, so the user's configuration controls which executables are
used.

### Plan

Request `plan`, Reginald to plugin. Read-only: it MUST NOT modify the system.
The plugin inspects the current state and reports what `apply` would do.

Params:

| Field      | Type     | Meaning                                                                                                            |
| ---------- | -------- | ------------------------------------------------------------------------------------------------------------------ |
| `type`     | string   | One of the resource types reported in `handshake`, without the plugin prefix.                                      |
| `name`     | string   | Resource name, unique within the configuration.                                                                    |
| `params`   | object   | Desired resource state; see [resources](#resources). Values can be any JSON type except `null`.                    |
| `provides` | string[] | Capabilities this resource provides (both those from its manifest type and any listed by the user). Usually empty. |

Result:

| Field      | Type     | Meaning                                                                                |
| ---------- | -------- | -------------------------------------------------------------------------------------- |
| `changes`  | object[] | Changes that `apply` would make. Empty if the resource is already satisfied.           |
| `provides` | object   | Capabilities from the request whose executable paths are known, mapped to those paths. |

Each entry in `changes` is an object with `op` (`"create"`, `"update"`, or
`"remove"`) and `summary` (a single-line human-readable description). If `op` is
an unrecognized value, Reginald displays it as-is and counts the entry as
changed.

`provides` MAY be omitted from the result when the request's `provides` list is
empty. When `changes` is empty, `provides` MUST map every requested capability
to the absolute path of an executable. When changes are pending, the plugin
SHOULD include any capabilities whose paths are already known and will not
change and MUST omit the rest rather than guessing where `apply` will place
them. Any downstream resources requiring an omitted capability are reported as
unknown until `apply`.

For example, planning a Python installation that is already present:

```text
-> {"jsonrpc":"2.0","id":2,"method":"plan","params":{"type":"install","name":"python","params":{"version":"3.13"},"provides":["python"]}}
<- {"jsonrpc":"2.0","id":2,"result":{"changes":[],"provides":{"python":"/home/me/.local/share/reginald-python/3.13/bin/python3"}}}
```

Because a resource can depend on others that have not been applied yet, `plan`
may inspect a system that is not ready for it. If `plan` fails while a direct or
transitive dependency has pending or unknown changes or if the plugin cannot
start because its runtime comes from an unapplied resource, Reginald reports the
resource as unknown until `apply` rather than failed. Resources that depend on
an unknown one are still planned. Error `-32004` (`invalid_resource`) is always
surfaced immediately, since applying dependencies will not fix bad
configuration.

### Apply

Request `apply`, Reginald to plugin. Uses the same params as `plan`. The plugin
brings the system into the desired state.

Result uses the same schema as `plan`. `changes` lists the changes actually
performed, and is empty if nothing needed to be done. `provides` MUST map every
capability listed in the request to the absolute path of an executable, whether
or not anything changed. If it cannot, the plugin returns an error instead:
`-32004` (`invalid_resource`) if the resource does not provide that capability
at all or `-32000` (`failed`) otherwise. Reginald treats a missing or relative
path as a failed `apply`.

`apply` MUST be idempotent:

- `apply` MUST inspect the current state itself. It MUST NOT assume an earlier
  `plan` is still valid, and Reginald MAY invoke `apply` without calling `plan`
  first.
- When the resource already matches the desired state, `apply` MUST NOT touch
  the system and MUST return an empty `changes` list.
- After a successful `apply`, calling `plan` with the same params MUST return an
  empty `changes` list.
- If `apply` fails partway through, the plugin SHOULD leave the system in a
  state where running `apply` again can converge. If partial changes were made
  before failing, the error's `data` SHOULD be `{"changes": [...]}` using the
  same format as the result.

### Shutdown

Request `shutdown`, Reginald to plugin. Takes no params. The plugin replies with
`null` and exits with status 0.

### Log

Notification `log`, plugin to Reginald. Reginald treats any unrecognized `level`
as `info`.

| Field     | Type   | Meaning                                               |
| --------- | ------ | ----------------------------------------------------- |
| `level`   | string | `error`, `warn`, `info`, `debug`, or `trace`.         |
| `message` | string | Log message, forwarded through Reginald's own logger. |

## Resources

Reginald expands environment variables in resource `params` (see
[values](#values)) and otherwise passes them through untouched for the plugin to
validate. Unlike protocol messages, unknown keys in resource `params` SHOULD be
rejected. When `params` are invalid, the plugin responds with error `-32004` and
a `message` naming the offending field. It MUST NOT silently coerce a value to
another type.

### Values

Resource `params` are written in TOML and converted to JSON by Reginald:

- Strings, integers, floats, booleans, arrays, and tables map to their
  corresponding JSON types.
- Because JSON has no dates, times, or non-finite floats (`inf`, `nan`),
  Reginald rejects them with an error before starting the plugin.
- Integers are signed 64-bit values serialized without fractional parts or
  exponents. A plugin MUST NOT round an integer its JSON parser cannot represent
  exactly; it MUST reject it as invalid instead.
- Reginald expands environment variables in every string value, including
  strings nested in arrays and tables, but never in keys (see
  [variable expansion](config.md#variable-expansion)). It does not expand `~`,
  since it does not know which strings represent paths.

### Paths

- A plugin MUST expand a leading `~` to the user's home directory when it is the
  entire path or is followed by a path separator before resolving relative
  paths.
- A plugin MUST resolve relative filesystem paths in `params` against `base_dir`
  and MUST NOT rely on its own working directory. This applies only to fields
  representing local filesystem paths that are meant to be resolved against the
  run's base directory. A relative symlink target, for instance, is meaningful
  as written and resolves relative to the link's directory.
- A child process receiving user-supplied relative paths SHOULD be started with
  `base_dir` as its working directory.
- On Windows, a plugin SHOULD reject the half-relative forms `C:foo` and `\foo`.

## Example session

```text
-> {"jsonrpc":"2.0","id":1,"method":"handshake","params":{"protocols":[0],"reginald":"0.1.0","system":{"os":"linux","arch":"x86_64","elevated":false},"base_dir":"/home/me/dots","runtimes":{}}}
<- {"jsonrpc":"2.0","id":1,"result":{"protocol":0,"name":"file","version":"0.1.0","resources":["link"]}}
-> {"jsonrpc":"2.0","id":2,"method":"plan","params":{"type":"link","name":"nvim-config","params":{"symbolic":true,"force":true,"source":"~/.dotfiles/nvim","target":"~/.config/nvim"},"provides":[]}}
<- {"jsonrpc":"2.0","id":2,"result":{"changes":[{"op":"create","summary":"symbolic link /home/me/.config/nvim -> /home/me/.dotfiles/nvim"}]}}
-> {"jsonrpc":"2.0","id":3,"method":"apply","params":{"type":"link","name":"nvim-config","params":{"symbolic":true,"force":true,"source":"~/.dotfiles/nvim","target":"~/.config/nvim"},"provides":[]}}
<- {"jsonrpc":"2.0","method":"log","params":{"level":"info","message":"creating symbolic link"}}
<- {"jsonrpc":"2.0","id":3,"result":{"changes":[{"op":"create","summary":"symbolic link /home/me/.config/nvim -> /home/me/.dotfiles/nvim"}]}}
-> {"jsonrpc":"2.0","id":4,"method":"shutdown"}
<- {"jsonrpc":"2.0","id":4,"result":null}
```
