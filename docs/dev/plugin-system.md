# Plugin system design

> **Status: design proposal.** The plugin host, the `X` panel item, the
> `tint2-plugin-sdk` crate and the example plugins described here are **not**
> part of tint2-rs 0.1.0. The protocol draft is planned for 0.3 and the API is
> frozen at 1.0; see [roadmap](roadmap.md). This document is the contract to
> implement, not a description of shipped code.

A plugin extends the panel with one or more widgets without linking code into
the panel process. The host launches an ordinary executable, talks to it over
an anonymous Unix socket, and renders the snapshots the plugin returns. This
page defines the process model, the manifest, the wire protocol, the snapshot
schema, the configuration surface, the security rules and the versioning
policy. A Rust developer should be able to implement a compatible host or
plugin from this document alone.

## Goals

- **A stable widget API.** Plugins produce plain data — text, icons, progress
  values and mouse actions — and the host turns that data into panel widgets.
  The wire schema, not a Rust type layout, is the compatibility boundary.
- **Language freedom.** A plugin is any executable that speaks the protocol:
  Rust, C, Python, Go or a shell wrapper that execs a real process. The SDK is
  a convenience, not a requirement.
- **Crash isolation.** A panic, a decoder bug, a hang or an X error in a
  plugin must leave the panel and the other plugins running.
- **Least privilege.** A plugin receives only the capabilities the user
  approves in the panel configuration, and the host enforces every service it
  provides (commands, task data, theme data).
- **Configuration-file integration.** Plugins are declared in the existing
  tint2 config file with object-style keys, and appear in `panel_items` with
  the `X` item, so a plugin setup is one file and survives restarts.
- **No in-process Rust ABI.** The panel never `dlopen`s a plugin and never
  shares allocator state, panics or unwinding with plugin code.

## Non-goals

- **In-process dylibs.** There is no `cdylib` loader, no `extern "C"` plugin
  entry point and no Rust `dyn Trait` plugin registry.
- **Arbitrary X11 drawing.** A plugin cannot draw into the panel pixmap, own a
  window, set a shape, or speak X11 through the host. It returns widgets and
  the host renders them with the same code as built-in items.
- **A Python or JavaScript runtime inside the panel.** Interpreted plugins run
  in their own interpreter process; the panel does not embed one.
- **Replacing executors for simple text.** A command whose stdout is shown
  verbatim remains an `execp` job. The plugin API is for structured widgets,
  clicks, icons, progress and event subscriptions, where an executor is a poor
  fit.
- **A package manager or a network installer.** The host runs commands the
  user configured; it does not download, update or discover plugins from the
  network.

## Why out-of-process

- **Rust has no stable ABI.** `extern "C"` over Rust types still depends on
  the compiler version, the allocator, the panic strategy and the exact crate
  versions. A process boundary with a JSON schema is stable across all of them.
- **A plugin bug must not kill the panel.** The panel is the window manager's
  dock, the tray owner and the taskbar. A panic, a stack overflow, an abort or
  an X error in a plugin takes down only that process; the host reaps it and
  keeps the panel alive.
- **Any language can participate.** JSON-RPC over a socket is reachable from
  every language and from a shell script. A C plugin can reuse the existing C
  tint2 widget code without linking against Rust.
- **The host can enforce limits.** The host owns the socket, the timer, the
  process group and the capabilities. It can time out a request, reject an
  oversized frame, refuse a command and kill a runaway plugin. None of that is
  possible with an in-process function call.
- **The executor protocol is not enough.** `execp` writes text to stdout and
  can refresh on a timer, but it cannot return icons, progress or multiple
  widgets, cannot receive structured clicks and has no capability model. The
  plugin protocol is the structured successor, not a replacement for simple
  text commands.

## Process model

One plugin process runs per `(plugin, panel)` pair. A plugin object displayed
by two panels is two processes, each with its own socket, snapshot set,
restart counter and `panel_id`. Two `X` items with two `plugin = new` blocks on
the same panel are also two independent processes. The panel itself remains
one process, one thread and one XCB connection; plugin sockets join the
existing `poll(2)` descriptor set exactly like executor pipes, and plugin
exits are reaped by the existing single `Children` registry.

An **instance** below means one `(plugin, panel)` pair. Its `plugin_id` is
`<plugin_name>-<index>@<panel_id>`, where `<index>` is the zero-based plugin
object index in the config and `<panel_id>` is `panel-<n>`.

### Lifecycle

An instance moves through these states:

| State | Meaning | Panel behavior |
|---|---|---|
| `Stopped` | Not started, or disabled by config | Item occupies no space |
| `Starting` | Spawned, `initialize` not answered yet | Item occupies no space |
| `Ready` | Handshake accepted, snapshots valid | Item renders the last snapshot |
| `Restarting` | Process died or was killed; backoff running | Snapshot cleared; item occupies no space |
| `Failed` | Crash loop or permanent manifest error | Snapshot cleared; layout reflows |

`SIGUSR1`, a config reload or a theme change that reinitializes the session
resets `Failed`/`Restarting` counters and starts the instance again. A panel
exit sends `shutdown` to every Ready instance, then terminates the process
groups.

### Spawn

The host creates an `AF_UNIX` `SOCK_STREAM` socketpair before spawning:

- The plugin end is duplicated to file descriptor 3 in the child and marked
  close-on-exec off. File descriptor 3 is the only protocol channel.
- `stdin` is `/dev/null`; `stdout` is `/dev/null`; `stderr` is a pipe the host
  drains, prefixes with the instance id and forwards to the panel log with
  rate limiting. Plugin diagnostics therefore cannot impersonate the protocol
  channel or flood the log.
- Every other descriptor is closed or marked `CLOEXEC` before `exec`: the
  child ends up with stdin/stdout/stderr on 0/1/2, the protocol on 3, and no
  descriptor at 4 or above. The host uses `close_range(4, UINT_MAX,
  CLOSE_RANGE_CLOEXEC)` where available and an equivalent loop otherwise, so
  no panel XCB socket, inotify fd, log fd or unrelated pipe leaks into the
  plugin. A `fd-audit` test plugin enumerates `/proc/self/fd` and fails the
  test if, after excluding the directory handle used for the listing, it sees
  anything other than 0, 1, 2 and 3.
- Before `exec` the child sets `PR_SET_NO_NEW_PRIVS=1` and
  `PR_SET_DUMPABLE=0`. The dumpable change removes the helper from same-uid
  `/proc/<pid>/mem`, `/proc/<pid>/environ` and most ptrace-based inspection
  paths; it is defense-in-depth, not a replacement for a user/PID namespace.
  The decoder helper sets both as well.
- The child gets a new process group (and no controlling terminal). The host
  signals the group with `kill(-pgid, SIGTERM)` and later `SIGKILL`. For
  `plugin_sandbox = 1` the child is additionally placed in a systemd scope/
  cgroup, and shutdown stops the whole scope, so `setsid()` helpers are still
  contained. For `plugin_isolation = "none"` and `"net"` the process-group
  kill is best effort: a helper that calls `setsid()` can escape it, and the
  host makes no containment claim for those modes.
- The working directory is `/run/tint2` in `sandbox` mode; otherwise it is the
  plugin root when a manifest was loaded, or `$HOME` when no manifest exists.
- The environment is an allowlist: `PATH`, `HOME`, `USER`, `LOGNAME`,
  `LANG`, `LC_*`, `TZ`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
  `XDG_CACHE_HOME`, `XDG_DATA_DIRS`, `XDG_CONFIG_DIRS` and `TMPDIR`.
  `XDG_RUNTIME_DIR`, `DISPLAY`, `XAUTHORITY`, `WAYLAND_DISPLAY`,
  `DBUS_SESSION_BUS_ADDRESS`, `SSH_AUTH_SOCK` and every other host variable
  are removed from the plugin process. The host adds `TINT2_PLUGIN_API=1`,
  `TINT2_PLUGIN_ID` (the full `<name>-<index>@<panel_id>`),
  `TINT2_PLUGIN_NAME`, `TINT2_PANEL_ID` and `TINT2_PLUGIN_DATA_DIR`. No other
  `TINT2_*` variable is exported to a plugin process. Host-spawned `exec`
  actions use a different allowlist and never inherit these bootstrap
  variables.
- A sandboxed instance gets a synthetic `HOME=/run/tint2/home`,
  `TMPDIR=/tmp` and XDG paths under `/run/tint2`; the host `$HOME` is never
  visible. An unsandboxed instance keeps the user's `HOME` and XDG paths but
  still loses `XDG_RUNTIME_DIR`, X11, Wayland and DBus variables.
- The host never invokes a shell. `plugin_command` and `args` are passed
  directly to `execvp`-style spawning; shell operators in an argument are
  ordinary bytes.

The host writes `initialize` within 100 ms of a successful spawn and requires
the response within **5 seconds** measured from spawn. A spawn failure, an
immediate exit or a handshake timeout counts as a failed start.

### Transport

- Newline-delimited JSON-RPC 2.0: exactly one JSON object per line, UTF-8, no
  batch arrays, no embedded raw newlines (JSON escapes them).
- JSON is parsed once per frame. Duplicate object keys are invalid JSON
  (`-32700`) and kill/restart the instance; they are never merged with a
  last-wins or first-wins rule.
- The host reads with a nonblocking socket from the event loop. A frame,
  including its newline, is limited to **1 MiB**; an oversized frame is a
  protocol violation.
- The host writes with a nonblocking socket and a bounded outbound queue of
  **256 KiB** per instance. A full queue is a protocol violation: the plugin
  is not reading its requests and is killed.
- Request ids are positive integers allocated per direction. Responses carry
  the same id; notifications carry no id. Both sides keep independent id
  spaces, so plugin request id 1 and host request id 1 may coexist.
- The host processes messages in arrival order and allows at most one
  outstanding host-to-plugin request per instance. A plugin may send `render`
  while a host request is pending. Renders are applied atomically; the host
  may coalesce pending renders. If a newer render supersedes an older pending
  one, the older request still receives `-32002` with message `superseded`.
  Renders above **10 per second** receive `-32002` with message `rate
  limited`. In both cases the error carries the original request id, is not a
  timeout and does not count toward the three-timeout restart rule.
- Unknown notification methods are ignored. Unknown request methods return
  `-32601`. Invalid JSON, invalid UTF-8, a non-object top-level value or an
  oversized frame kills and restarts the instance.

### Inbound budget

Every inbound frame — requests, responses, notifications and errors — shares
one token bucket per instance, so a plugin cannot flood the panel with cheap
non-render traffic:

| Budget | Rate | Burst |
|---|---|---|
| Frames | 100 per second | 200 frames |
| Bytes | 2 MiB per second | 4 MiB |

A request over budget receives `-32002` with its request id; a notification
over budget is dropped. If the sender remains over budget for two consecutive
seconds, or produces more than 20 error frames per second for two seconds, the
instance is killed and follows the normal backoff. Error frames count as
protocol violations; a flood cannot be hidden as parse/validation errors.
Unknown method and field names are logged once per unique name, capped at 256
names per instance, with a counter after that.

A 100,000-request burst test drives the host to the kill/backoff path and
asserts that the panel loop stays responsive, the process is reaped and memory
and log growth stay bounded.

### Requests, timeouts and shutdown

Every request has a **5 second deadline**. A late response is discarded and
logged; the request is not retried automatically. Three consecutive host
request timeouts are a crash equivalent and restart the instance. A `-32002`
rate-limit error is a normal response, not a timeout, and does not change the
consecutive-timeout count.

Shutdown is ordered:

1. Send the `shutdown` request with a 1 second deadline.
2. In `sandbox` mode, stop the systemd scope so every cgroup member receives
   `SIGTERM`; in `net`/`none` mode, send `SIGTERM` to the process group. Wait
   up to 2 seconds.
3. In `sandbox` mode, stop/kill the scope; in `net`/`none`, send `SIGKILL` to
   the process group. Reap the pid.

The host never waits for a plugin during paint or layout. A killing sequence
runs on the event loop with deadlines, not with a blocking sleep.

### Restarts and crash loops

An unexpected exit, a handshake failure, a protocol violation or a request
timeout restarts the instance with the fixed backoff sequence:

```
1 s, 2 s, 5 s, 30 s, 60 s, 60 s, ...
```

The sequence resets after the instance has stayed `Ready` for **60 seconds**.
A start that never reaches `Ready` advances one step per failure; when the
60-second step fails, the instance enters `Failed`. A `Ready` instance that
crashes **three times within 10 minutes** also enters `Failed`. A failed
instance is not restarted until the next config reload or `SIGUSR1`. Each
restart logs the exit status (`WEXITSTATUS`) or signal (`WTERMSIG`), the
restart count and the backoff. Any restart or capability change clears the
last accepted snapshot immediately; the item occupies no space until the new
process reaches `Ready`. The host never keeps an old widget clickable across
a restart, capability revocation or `Failed` state.

### Panel integration

- Each accepted snapshot replaces the instance's widget set atomically.
  Adding, removing or reordering widgets re-lays out the panel and marks it
  dirty.
- A widget width change is handled by the existing layout engine; the host
  never assumes a fixed width.
- At most **16 `X` items per panel**. Each displayed `X` is one
  `(plugin, panel)` process; a plugin used on two panels is two processes
  with two `panel_id` values. Further `X` items are disabled with a
  configuration warning, bounding file descriptors and restart timers per
  panel.
- Plugin widgets use the same tooltip, background, border and text rendering
  paths as built-in widgets. There is no separate renderer for plugins.
- Every action is re-checked at click time: the instance must still be
  `Ready`, the widget id must still be in the current snapshot, and the
  action's required capability (`exec` for `exec`/`open-uri`/`refresh-execp`)
  must still be granted. A stale click is dropped and logged; it never reaches
  an old command, an old URI handler or a revoked capability. A stale-widget
  test revokes a capability, clicks the old coordinates and asserts that
  nothing executes.
- A capability change, restart or `Failed` transition clears the snapshot and
  marks every old action stale before the process is torn down.

## Manifest

A plugin ships a `plugin.toml` manifest that declares its identity, protocol
version, command, interval and capabilities. The panel configuration selects
the plugin by `plugin_name`, and can override the command, arguments,
capabilities and interval for one instance. The complete manifest for the
weather example is:

```toml
id = "weather"
name = "Weather"
version = "0.3.0"
api = "1"
command = "tint2-plugin-weather"
args = ["--units", "metric"]
interval_ms = 60000
capabilities = ["network"]

[widget]
kind = "text"
min_width = 48
max_width = 200
min_height = 0
max_height = 0
background_id = 0
```

| Field | Type | Required | Rules |
|---|---|---|---|
| `id` | string | yes | `[a-z0-9][a-z0-9._-]{0,63}`; identifies the plugin for manifest lookup and logs |
| `name` | string | yes | 1–64 UTF-8 code points; shown in logs and errors |
| `version` | string | yes | SemVer 2.0.0 (`MAJOR.MINOR.PATCH`, optional pre-release/build) |
| `api` | string | yes | Decimal integer as a string: `"1"`. Must be a host-supported API |
| `command` | string | yes | Path relative to `$PLUGIN_ROOT` (or absolute under it); no `PATH` search |
| `args` | array of strings | no | At most 64 entries, each at most 4096 bytes; default `[]` |
| `interval_ms` | integer | no | 0–86,400,000; `0` means no periodic `tick`; default `0` |
| `capabilities` | array of strings | no | Subset of `network`, `filesystem`, `exec`, `tasks`; default `[]` |
| `widget` | table | no | Optional primary-widget metadata for discovery; never merged into snapshots |

The `[widget]` table is optional discovery metadata for package indexes and
documentation: it names the plugin's primary kind, a size range and a
background id. It is **not** merged into snapshots. Every snapshot field is
required and validated exactly as sent; a host that ignores `[widget]` is
conforming. The fields are `kind`, `min_width`, `max_width`, `min_height`,
`max_height` and `background_id`, with the same value rules as the
corresponding snapshot fields (no maximum background id; it must name a
configured background at runtime).

Manifests are looked up in this order, and the first readable file wins:

1. The path in `plugin_manifest`, resolved relative to the directory of the
   config file that declared the plugin.
2. `$XDG_DATA_HOME/tint2/plugins/<plugin_name>/plugin.toml` (default
   `$HOME/.local/share/tint2/plugins/<plugin_name>/plugin.toml`).
3. Each `$XDG_DATA_DIRS/tint2/plugins/<plugin_name>/plugin.toml` in order
   (default `/usr/local/share:/usr/share`).

`plugin_name` is one safe path segment and uses the same pattern as the
manifest `id`: `[a-z0-9][a-z0-9._-]{0,63}`. Names containing `/` or `\`, and
the names `.` and `..`, are rejected. After resolution the candidate path is
canonicalized and must stay under the selected plugin root; for the user root
that is `$XDG_DATA_HOME/tint2/plugins/`. A symlinked manifest is allowed only
if its canonical target remains under the same plugin root.

The lookup intentionally allows user shadowing: a user manifest in
`$XDG_DATA_HOME` wins over a system manifest in `$XDG_DATA_DIRS`, and an
explicit `plugin_manifest` wins over both. The host logs the selected source
path and owner at startup. A shadowing manifest must still pass the ownership,
mode and canonical-containment checks; a world-writable or foreign-owned
manifest is rejected rather than used.

If no manifest is found, the instance is disabled with a clear error; there is
no inline-manifest fallback. `plugin_manifest` can name an explicit manifest
to establish the root. A manifest that is found but invalid also disables the
instance; the host does not silently fall back to inline defaults. The
manifest `id` must equal `plugin_name`. Manifest and command files must be
regular files (symlinks are resolved, then the target is checked) owned by the
invoking user or by root, not world-writable, and without setuid/setgid bits.
A manifest is at most 64 KiB.

## Protocol

The wire protocol is JSON-RPC 2.0 with newline framing. The host owns the
socket and dispatches the plugin-facing methods; the only plugin-to-host
method in API v1 is `render`.

| Method | Direction | Kind | Purpose | Response |
|---|---|---|---|---|
| `initialize` | host → plugin | request | Handshake and initial widgets | `{"widgets": snapshot[]}` |
| `render` | plugin → host | request | Replace the widget snapshot set | `{"accepted": true, "generation": N}` |
| `on_click` | host → plugin | request | Deliver a click on a `plugin` action | `{"handled": bool}` |
| `on_event` | host → plugin | notification | Panel, desktop, monitor or WM event | none |
| `tick` | host → plugin | notification | Scheduled refresh trigger | none |
| `theme_changed` | host → plugin | notification | Theme, font or icon-theme change | none |
| `config_changed` | host → plugin | notification | Instance config was reloaded | none |
| `task_event` | host → plugin | notification | Taskbar window state changed | none |
| `shutdown` | host → plugin | request | Stop this instance | `null` |

The four host methods are `render`, `on_click`, `on_event` and `shutdown`:
the plugin calls `render`; the host calls the other three. A host must
implement all of them, and a plugin must answer every request except
`shutdown`, where it may exit immediately after receiving the request.

### `initialize`

The host sends `initialize` once per successful spawn. `panel_id` is the
zero-based panel index as `"panel-<n>"`; `config` describes this instance;
`capabilities` is the granted subset (never larger than the manifest).
`api_version` is the version declared by the manifest and supported by the
host; a plugin whose manifest declares an unsupported version is disabled
before spawn. `config.panel.position` is the three-token `panel_position`
value: vertical one of `top`, `bottom`, `center`; horizontal one of `left`,
`right`, `center`; orientation one of `horizontal`, `vertical`; for example
`"bottom center horizontal"`.

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "initialize",
  "params": {
    "api_version": 1,
    "panel_id": "panel-0",
    "config": {
      "name": "weather",
      "args": ["--units", "metric"],
      "interval_ms": 60000,
      "options": {
        "location": "Berlin"
      },
      "background_id": 0,
      "theme": {
        "font": "Noto Sans 10",
        "foreground": "#ffffff",
        "background": "#000000",
        "icon_theme": "Papirus"
      },
      "panel": {
        "width": 1920,
        "height": 30,
        "scale": 1.0,
        "monitor": 0,
        "position": "bottom center horizontal"
      }
    },
    "capabilities": ["network"]
  }
}
```

The result is `{"widgets": snapshot[]}`, the initial widget snapshots. The set
may be empty while the plugin fetches data; the item then occupies no space.

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "widgets": [
      {
        "id": "weather.temp",
        "kind": "text",
        "text": "18°C",
        "markup": "plain",
        "icon": null,
        "tooltip": "Berlin, clear",
        "background_id": 0,
        "progress": null,
        "size_hint": {
          "min_width": 48,
          "max_width": 200,
          "min_height": 0,
          "max_height": 0
        },
        "actions": {
          "left": {"kind": "plugin"},
          "right": null,
          "middle": null,
          "scroll_up": null,
          "scroll_down": null
        },
        "update_interval": 60000
      }
    ]
  }
}
```

A plugin that rejects the host's `api_version`, or a result with more than 32
widgets, duplicate ids or an invalid snapshot is rejected: the host logs the
error, sends `shutdown`, and treats the start as failed. A `render` before the
`initialize` result is a protocol violation: the host kills the process,
counts a failed start and applies the backoff. The plugin must not send
`render` before answering `initialize`.

### `render`

The plugin replaces its whole widget set with `render`. `panel_id` must equal
the instance's panel. `generation` is a plugin-owned integer that starts at 1
and increases monotonically; the initial `initialize` result counts as
generation 0. `initialize` resets the instance's last accepted generation to 0
on every spawn, including after a crash or restart, so the first render after
each `initialize` may use generation 1. The host rejects a generation less
than or equal to the last accepted one with `-32004`, which makes stale or
duplicated frames harmless. A `panel_id` mismatch is `-32602`.

A test kills a Ready plugin, waits for the documented restart, and asserts
that a generation-1 render is accepted; a second test sends generation 1 twice
and expects `-32004`. A third test bursts 20 renders in one second and asserts
that every non-accepted request receives `-32002` with its own id, that no
request is silently dropped, and that the burst does not increment the
timeout counter.

```json
{
  "jsonrpc": "2.0",
  "id": 7,
  "method": "render",
  "params": {
    "panel_id": "panel-0",
    "generation": 2,
    "widgets": [
      {
        "id": "weather.temp",
        "kind": "text",
        "text": "19°C",
        "markup": "plain",
        "icon": null,
        "tooltip": "Berlin, clear",
        "background_id": 0,
        "progress": null,
        "size_hint": {
          "min_width": 48,
          "max_width": 200,
          "min_height": 0,
          "max_height": 0
        },
        "actions": {
          "left": {"kind": "plugin"},
          "right": null,
          "middle": null,
          "scroll_up": null,
          "scroll_down": null
        },
        "update_interval": 60000
      }
    ]
  }
}
```

```json
{
  "jsonrpc": "2.0",
  "id": 7,
  "result": {
    "accepted": true,
    "generation": 2
  }
}
```

The host applies a render atomically: either every widget in the frame is
valid and the set is replaced, or nothing changes and the error response
names the first invalid widget. A plugin removes a widget by omitting it from
the array; new ids are added at the position given by the array. The order of
the array is the left-to-right (or top-to-bottom) order inside the `X` item.

### `on_click`

The host sends `on_click` when the user activates an action whose `kind` is
`plugin`. Actions with `kind` `exec` or `panel` are executed by the host and
do not produce `on_click`.

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "on_click",
  "params": {
    "panel_id": "panel-0",
    "widget_id": "weather.temp",
    "button": "left",
    "action": {"kind": "plugin"},
    "modifiers": ["shift"],
    "x": 14,
    "y": 9,
    "timestamp": 123456789
  }
}
```

`panel_id` identifies the panel that owns the widget. `button` is one of the
canonical names `left`, `right`, `middle`, `scroll_up` or `scroll_down`;
`button1`/`button2`/`button3` and `up`/`down` aliases are not accepted. `x`
and `y` are widget-local pixels; `timestamp` is the X server event time in
milliseconds. `modifiers` is a sorted, duplicate-free array drawn from
`shift`, `control`, `alt` and `super`. X11 names and left/right variants are
normalized before sending: `Shift_L`/`Shift_R` → `shift`,
`Control_L`/`Control_R` → `control`, `Alt_L`/`Alt_R`/`Mod1` → `alt`,
`Super_L`/`Super_R`/`Mod4` → `super`. The result is:

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "handled": true
  }
}
```

`handled: false` means the plugin ignored the click; the host does not fall
back to a different action. If the plugin needs to change what it displays, it
sends a `render` before or after the response; the host does not wait for a
render to apply the click result.

### Notifications

Notifications carry no `id` and are never answered. The host sends them only
to a Ready instance. A notification that arrives during a restart is dropped;
the plugin rebuilds from `initialize` and `config_changed` instead.

`tick` is the periodic refresh trigger. Its period is chosen in this order:
`plugin_interval` from the config (seconds), then `interval_ms` from the
manifest, then the smallest non-zero `update_interval` in the current
snapshots. A period is clamped to 100 ms–24 h; no period means no automatic
ticks. `sequence` starts at 1 and increases by one per tick; `now_ms` is the
panel's monotonic time in milliseconds, not wall-clock time.

```json
{"jsonrpc": "2.0", "method": "tick", "params": {"sequence": 12, "now_ms": 12345678}}
```

`theme_changed` is sent after a theme, font or icon-theme reload.
`theme_generation` starts at 1 and increases by one on each reload. The plugin
should re-render any colors or icons it derives from the theme; the host does
not rewrite plugin text or icons.

```json
{
  "jsonrpc": "2.0",
  "method": "theme_changed",
  "params": {
    "theme_generation": 4,
    "font": "Noto Sans 10",
    "foreground": "#ffffff",
    "background": "#000000",
    "icon_theme": "Papirus"
  }
}
```

`config_changed` is sent only when the same instance survives a config reload.
The `config` object includes `name`, `args`, `interval_ms`, `options`,
`background_id`, `theme` and `panel`; a top-level `capabilities` array carries
the current granted set; and `changed` lists the field names that differ.

| Reload class | Fields | Behavior |
|---|---|---|
| Restart required | `plugin_command`, `plugin_name`, `plugin_manifest`, `plugin_args`, `plugin_isolation`, `plugin_sandbox`, `plugin_capabilities`, `plugin_icon_roots` | Process is torn down and respawned; the new process gets a fresh `initialize` and generation 0 |
| Hot reload | `plugin_interval`, `plugin_options`, `plugin_background_id` | `config_changed` is sent; the snapshot set stays and null backgrounds are re-resolved |
| Theme-only | font, colors, icon theme | `theme_changed`, not `config_changed` |

`plugin_args`, `plugin_isolation`/`plugin_sandbox` and `plugin_icon_roots`
restart because they change the process image, its confinement or the host's
icon read roots, not just data. Capability changes restart because
the user must approve a new grant and the plugin must not keep old privileges
from `initialize`. A reload-class test toggles every key in the table and
asserts either a new PID plus `initialize` or a `config_changed` with the
expected `changed` list and values.

```json
{
  "jsonrpc": "2.0",
  "method": "config_changed",
  "params": {
    "config": {
      "name": "weather",
      "args": ["--units", "metric"],
      "interval_ms": 300000,
      "options": {"location": "Berlin"},
      "background_id": 0,
      "theme": {
        "font": "Noto Sans 10",
        "foreground": "#ffffff",
        "background": "#000000",
        "icon_theme": "Papirus"
      },
      "panel": {
        "width": 1920,
        "height": 30,
        "scale": 1.0,
        "monitor": 0,
        "position": "bottom center horizontal"
      }
    },
    "capabilities": ["network"],
    "changed": ["interval_ms"]
  }
}
```

`on_event` reports panel and desktop lifecycle events that are not taskbar
state:

```json
{
  "jsonrpc": "2.0",
  "method": "on_event",
  "params": {
    "event": "desktop_changed",
    "data": {"desktop": 2, "desktop_count": 4}
  }
}
```

The event names are `desktop_changed`, `monitor_changed`, `wm_changed`,
`panel_shown` and `panel_hidden`. `monitor_changed` carries
`{"monitor": 1, "width": 1920, "height": 1080}`, `wm_changed` carries
`{"wm": "Openbox"}`, and `panel_shown`/`panel_hidden` carry
`{"panel_id": "panel-0"}`.

`task_event` is sent only when the `tasks` capability is granted:

```json
{
  "jsonrpc": "2.0",
  "method": "task_event",
  "params": {
    "event": "title_changed",
    "window_id": 4194315,
    "title": "Terminal",
    "desktop": 1,
    "active": true,
    "urgent": false
  }
}
```

The event names are `added`, `removed`, `activated`, `title_changed` and
`urgent_changed`. Window ids are X11 window ids from the panel's connection;
they are opaque to the plugin. The host never includes a process id, command
line, `WM_CLASS` or other identity metadata beyond the fields shown. Events
are best-effort: a plugin that needs a complete list must ask the host through
a future method, not reconstruct state from diffs.

### `shutdown`

The host sends `shutdown` when the panel exits, the plugin is disabled, its
configuration identity changes, or a start/render violation requires a
restart. The plugin should flush state and exit; the host does not require it
to answer before the 1 second deadline.

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "method": "shutdown",
  "params": {
    "reason": "reload"
  }
}
```

`reason` is `reload`, `exit`, `disabled`, `timeout` or `protocol_error`. The
expected result is `null`; after that the plugin may close fd 3 and exit.

### Errors

| Code | Name | Meaning | Host reaction |
|---|---|---|---|
| `-32700` | parse error | Frame is not valid JSON | Kill and restart |
| `-32600` | invalid request | Not a JSON-RPC 2.0 object | Kill and restart |
| `-32601` | method not found | Unknown request method | Return the error; log once |
| `-32602` | invalid params | Missing or mistyped parameter | Return the error; log once |
| `-32603` | internal error | Plugin or host internal failure | Log; no automatic retry |
| `-32001` | capability denied | Action or data needs an ungranted capability | Return the error; log |
| `-32002` | rate limited | Render or request rate exceeded | Return the error with the request id; not a timeout |
| `-32003` | invalid widget | Snapshot failed validation | Reject the render atomically |
| `-32004` | stale generation | `generation` is not newer | Reject the render |
| `-32005` | shutting down | Request arrived after `shutdown` | Return the error |

An error response is a normal JSON-RPC object with `code`, `message` and an
optional `data` object. Error responses for a parsed request include
`plugin_id` in `data` (`<name>-<index>@<panel_id>`); widget errors add
`widget_id` and `field`. Three `-32003` errors within 60 seconds, or one
oversized frame, restart the instance. A denied capability that repeats three
times within 60 seconds also restarts it.

### Sequence

```mermaid
sequenceDiagram
  participant H as Panel host
  participant P as Plugin process

  H->>P: spawn, fd 3 = socketpair
  H->>P: initialize (id 1)
  P-->>H: result {widgets}
  Note over H: state = Ready
  loop every tick period
    H-->>P: tick notification
    P->>H: render (generation n)
    H-->>P: result {accepted}
  end
  H->>P: on_click (id 2)
  P-->>H: result {handled}
  P->>H: render (generation n+1)
  H-->>P: result {accepted}
  H-->>P: config_changed / theme_changed / on_event / task_event
  H->>P: shutdown (id 3)
  P-->>H: result null
  P-->>H: exit
```

## Widget snapshot

A snapshot is the complete description of one plugin widget. The set of
snapshots is replaced atomically by each `render`; the host never merges
individual widgets. This is the v1 JSON Schema:

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "urn:tint2-rs:plugin-widget:v1",
  "title": "tint2-rs plugin widget snapshot",
  "type": "object",
  "required": [
    "id", "kind", "text", "markup", "icon", "tooltip",
    "background_id", "progress", "size_hint", "actions", "update_interval"
  ],
  "properties": {
    "id": {
      "type": "string",
      "pattern": "^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$"
    },
    "kind": {
      "enum": ["text", "icon", "progress"]
    },
    "text": {
      "type": "string",
      "maxLength": 4096
    },
    "markup": {
      "enum": ["plain", "pango"]
    },
    "icon": {
      "type": ["string", "null"],
      "maxLength": 4096
    },
    "tooltip": {
      "type": "string",
      "maxLength": 4096
    },
    "background_id": {
      "type": ["integer", "null"],
      "minimum": 0
    },
    "progress": {
      "type": ["number", "null"],
      "minimum": 0,
      "maximum": 1
    },
    "size_hint": {
      "type": "object",
      "required": ["min_width", "max_width", "min_height", "max_height"],
      "properties": {
        "min_width": {"type": "integer", "minimum": 0, "maximum": 4096},
        "max_width": {"type": "integer", "minimum": 0, "maximum": 4096},
        "min_height": {"type": "integer", "minimum": 0, "maximum": 4096},
        "max_height": {"type": "integer", "minimum": 0, "maximum": 4096}
      }
    },
    "actions": {
      "type": "object",
      "required": ["left", "right", "middle", "scroll_up", "scroll_down"],
      "properties": {
        "left": {"$ref": "#/$defs/action"},
        "right": {"$ref": "#/$defs/action"},
        "middle": {"$ref": "#/$defs/action"},
        "scroll_up": {"$ref": "#/$defs/action"},
        "scroll_down": {"$ref": "#/$defs/action"}
      }
    },
    "update_interval": {
      "type": "integer",
      "minimum": 0,
      "maximum": 86400000
    }
  },
  "$defs": {
    "action": {
      "oneOf": [
        {"type": "null"},
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["kind"],
          "properties": {"kind": {"const": "plugin"}}
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["kind", "command"],
          "properties": {
            "kind": {"const": "panel"},
            "command": {"enum": ["show", "hide"]}
          }
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["kind", "command", "name"],
          "properties": {
            "kind": {"const": "panel"},
            "command": {"const": "refresh-execp"},
            "name": {"type": "string", "minLength": 1, "maxLength": 20}
          }
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["kind", "argv"],
          "properties": {
            "kind": {"const": "exec"},
            "argv": {
              "type": "array",
              "minItems": 1,
              "maxItems": 64,
              "items": {"type": "string", "minLength": 1, "maxLength": 4096}
            }
          }
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["kind", "uri"],
          "properties": {
            "kind": {"const": "open-uri"},
            "uri": {
              "type": "string",
              "minLength": 1,
              "maxLength": 4096,
              "pattern": "^(https?://|mailto:)"
            }
          }
        },
        {
          "type": "object",
          "additionalProperties": false,
          "required": ["kind", "summary"],
          "properties": {
            "kind": {"const": "notify"},
            "summary": {"type": "string", "minLength": 1, "maxLength": 200},
            "body": {"type": "string", "maxLength": 4096}
          }
        }
      ]
    }
  }
}
```

The schema's `maxLength` counts Unicode code points; the host additionally
enforces the byte limits stated below, which are stricter for non-ASCII text.

Unknown fields in a snapshot are ignored and logged once per field name, so a
new optional field can be added without breaking older hosts. Action objects
are closed: an unknown action field is an invalid widget, because a typo there
would silently change what a click does.

The host enforces these rules before accepting a frame:

- **Widget set:** at most 32 widgets per instance; ids match the pattern and
  are unique within the frame.
- **Text:** at most 4096 bytes of UTF-8. `plain` text is drawn literally;
  `pango` text is parsed as Pango markup. Overlong text is an error, not a
  truncation. A NUL byte is invalid.
- **Icon:** `null` or an absolute path under `$PLUGIN_SHARE_DIR` or a
  user-approved `plugin_icon_roots` entry. A non-null icon requires the
  `filesystem` capability; without it the render is rejected with `-32001`
  and the path is never opened. Plugin icon caps are lower than the general
  icon loader: 1 MiB per file, 2048×2048 and 4,000,000 decoded pixels. The
  host resolves the path with `openat2(RESOLVE_BENEATH|RESOLVE_NO_SYMLINKS)`
  where available, otherwise with `O_NONBLOCK|O_NOFOLLOW|O_CLOEXEC` plus
  `fstat` and `/proc/self/fd/<n>` verification, reads from that same
  descriptor (no second open) and applies the per-instance decode budget
  below. A parent-symlink race test swaps a directory for a symlink between
  validation and open and asserts rejection. A missing, undecodable or
  over-budget icon is an invalid widget; the host does not substitute a
  built-in icon.
- **Tooltip:** at most 4096 bytes; empty means no tooltip. Newlines are
  allowed and rendered by the existing tooltip layout.
- **Background:** `null` uses the instance's `plugin_background_id` (default
  `0`, the panel background). Any other value must name a configured
  background at config finalization; an unknown id is an invalid widget.
- **Size hints:** each value is 0–4096 pixels; `max_width`/`max_height` must
  be at least the matching minimum when nonzero. A zero maximum means the
  panel decides; the host clamps to the panel size and the space left by
  other items.
- **Progress:** required and proportional (0.0–1.0) for `kind = progress`,
  null otherwise. The host draws the track with the widget background and the
  fill with the theme foreground at the configured border radius.
- **Actions:** each of the five slots is null or one of the forms above.
  `exec` and `open-uri` require the `exec` capability; without it the render
  is rejected with `-32001`. `open-uri` accepts only `http`, `https` or
  `mailto` and is capped at 4096 bytes; `notify` needs no capability and is
  capped at 200/4096 bytes. `panel` `show`/`hide` need no capability;
  `refresh-execp` requires `exec` and names an executor (1–20 bytes), matching
  `tint2-send`. v1 action objects expose no X11/DBus/Wayland socket and no
  `terminal` flag.
- **Update interval:** 0–86,400,000 ms. Zero means "only the instance tick or
  an event"; the value participates in tick-period selection as described in
  the protocol section.

### Markup allowlist

`markup = "plain"` is literal text. `markup = "pango"` is parsed once and must
match this safe subset:

- Tags: `b`, `i`, `u`, `s`, `tt`, `sub`, `sup`, `span`.
- `span` attributes: `weight`, `style`, `underline`, `strikethrough` and
  `variant`. No `foreground`, `background`, `alpha`, `size`, `font`,
  `font_family`, `font_desc`, `stretch`, `gravity` or `letter_spacing`.
- At most 32 tags, 16 attributes per tag and 4096 bytes total.

`<img>`, `<a>`, shape tags, `<big>`, `<small>` and any tag or attribute
outside the list reject the widget with `-32003`; the host never falls back to
rendering the markup as plain text. Tests submit `<img src=...>`, a
`<span size="999999">` and a deeply nested/attribute-heavy document and assert
rejection with bounded CPU and memory.

Rendering maps each snapshot onto existing panel primitives: text uses the
panel font and text color, icons use the existing icon loader and ASB path,
progress uses the existing background/border geometry, and every widget gets
the standard tooltip and mouse binding machinery. A plugin cannot supply raw
pixels, cairo operations or X11 requests, which keeps rendering limits and
accessibility behavior in one place.

## Configuration

Plugins use the existing tint2 object syntax. `plugin = new` starts a plugin
object; the following `plugin_*` keys apply to it until the next object or the
end of the file. A panel item `X` in `panel_items` consumes one plugin object
in declaration order, exactly as `E` consumes an `execp` object.

```ini
# Plugin 1
plugin = new
plugin_name = weather
plugin_command = tint2-plugin-weather
plugin_interval = 60
plugin_capabilities = network
plugin_options = location=Berlin
plugin_background_id = 0

panel_items = TXC
```

The items are rendered in `panel_items` order: taskbar, then the `X` plugin,
then the clock. With two `X` characters, the first consumes the first plugin
object and the second consumes the next one.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `plugin` | `new` | — | Starts a plugin object |
| `plugin_name` | string | required | Matches the manifest `id`; used for lookup and logs |
| `plugin_command` | string | manifest | Executable path under `$PLUGIN_ROOT`; no `PATH` search |
| `plugin_args` | string | manifest or empty | Shell-like words, tokenized without expansion; at most 64 |
| `plugin_interval` | integer seconds | 0 | Tick period; 0 = manifest or snapshot hint; range 0–86,400 |
| `plugin_capabilities` | list | empty | Approved subset of the manifest's capabilities; empty grants none |
| `plugin_manifest` | path | auto | Explicit manifest inside `$PLUGIN_ROOT`; relative to config file |
| `plugin_background_id` | integer | 0 | Default background for snapshots that use `null` |
| `plugin_options` | string | empty | Comma-separated `key=value` pairs passed as `config.options` |
| `plugin_isolation` | `none`/`net`/`sandbox` | `none` | Isolation mode; `sandbox` requires bwrap and cgroup v2 |
| `plugin_sandbox` | `0`/`1` | 0 | Alias for `plugin_isolation = "sandbox"` when 1 |
| `plugin_icon_roots` | path list | `$PLUGIN_SHARE_DIR` | User-approved roots for plugin icon reads |

Parsing rules:

- `plugin_name` is required, is one path segment, and matches
  `[a-z0-9][a-z0-9._-]{0,63}` (the same pattern as the manifest `id`). `.`
  and `..` are rejected. The same name may be used by several instances; each
  instance is identified by `<name>-<index>@<panel_id>`.
- `plugin_command` is one executable token inside `$PLUGIN_ROOT`. It is never
  split on whitespace and is not searched in `PATH`; use `plugin_args` for
  arguments. A command (or manifest command) that is outside `$PLUGIN_ROOT`,
  has an embedded space or resolves through a symlink outside the root is a
  configuration error.
- `plugin_args` is tokenized with the same shell-word rules the XDND launcher
  uses. Quotes group words; `$`, backticks, pipes and redirections are
  ordinary characters because no shell runs. A tokenization error disables
  the instance with a warning. Changing `plugin_args` requires a restart.
- `plugin_interval` is in seconds, matching the rest of the tint2 config file.
  The override is converted to milliseconds before comparing with
  `interval_ms` and `update_interval`. It hot-reloads.
- `plugin_capabilities` accepts commas or whitespace from the set `network`,
  `filesystem`, `exec` and `tasks`. A requested capability that the manifest
  does not declare is removed with a warning; if the manifest declares a
  capability the config does not request, it is not granted. v1 has no raw
  X11/session-bus/Wayland capability. The granted list is what `initialize`
  receives and what the host logs at startup. Any change to the granted set
  requires approval and a restart.
- `plugin_options` splits on commas, trims each entry, splits on the first `=`
  and keeps the value verbatim. Keys and values are limited to 1024 bytes and
  32 entries; a duplicate key keeps the last value. There is no escaping, so a
  value cannot contain a comma; this is a v1 limitation, and a structured
  format is future work. It hot-reloads.
- `plugin_options` is **never logged by value**. The host logs keys only or
  `<redacted>`; startup, errors and `--dump` paths follow the same rule.
  `tint2rc` is a user-readable file and the host warns when it is group/other
  readable; mode 0600 is recommended. v1 provides no secret-file or secret-fd
  channel: do not put passwords, tokens or other secrets in `plugin_options`
  or anywhere in `tint2rc`. A future version may add a dedicated secret fd.
- `plugin_background_id` supplies the background for snapshots whose
  `background_id` is `null`; the default is `0`, the panel background. Any
  other value must resolve to a configured background during finalization, or
  the instance is disabled with an error. It hot-reloads; existing snapshots
  with `null` are re-resolved.
- `plugin_isolation = "none"` runs the plugin directly. `"net"` runs it under
  `unshare` network-only and logs a startup warning that the filesystem and
  `$HOME` remain visible; if `unshare` is unavailable, startup fails closed,
  and the `network` grant does not punch a hole in `net` mode. `"sandbox"`
  requires `bwrap` explicitly and cgroup v2 with `memory`/`pids`; if any is
  unavailable, startup fails closed. An unknown value disables the instance.
  `plugin_sandbox = 1` is the compatibility alias for `"sandbox"`; combining
  it with `plugin_isolation = "none"` or `"net"` is a configuration error, not
  a silent downgrade. Any isolation change requires a restart. There is no
  `unshare --net` fallback for `"sandbox"` and no unsandboxed retry.
- `plugin_icon_roots` is a comma-separated list of canonical directories the
  user approves for plugin icon reads. The default is the plugin's own
  `$PLUGIN_SHARE_DIR`. `$HOME`, `/`, the plugin root itself and paths outside
  an approved root are rejected. Changing the list requires a restart.
- A `plugin_*` key outside a plugin object is a warning and is ignored. An
  unknown `plugin_*` key inside an object is also a warning; the rest of the
  object is still parsed.
- More `X` items than plugin objects disables the unmatched `X` (it occupies
  no space) with a warning. More plugin objects than `X` items parses them but
  does not launch them, also with a warning. At most 16 `X` items per panel
  are launched; each displayed `X` is one `(plugin, panel)` process.

## Security

### Threat model

The process boundary protects the panel from crashes, hangs and malformed
messages. It is **not** a sandbox against hostile code. A plugin runs with the
user's uid, so it can read the user's files and open a network connection
unless the operating system confines it. Capabilities constrain what the host
will do for the plugin; they do not change what the operating system permits
the process to do. Users who run untrusted plugins should enable
`plugin_sandbox` or wrap the command in a stronger container.

### Capabilities

Capabilities are declared in the manifest and approved in the panel config.
The host enforces every service it provides:

| Capability | Grants | Host enforcement |
|---|---|---|
| `network` | Network access is expected | Advisory outside `plugin_sandbox`: no host service and no OS policy. A full sandbox includes the network-namespace flag only when the grant is absent |
| `filesystem` | Reading files by absolute path | Host-enforced only for `icon` reads and only inside the plugin root or a user-approved icon root. Plugin-side file reads are not enforceable |
| `exec` | Headless `exec` actions and host `open-uri`/`refresh-execp` actions | Host refuses an action without it (`-32001`) |
| `tasks` | `task_event` notifications | Host sends no window events without it |

v1 has **no raw X11, session-bus or Wayland grants and no raw action sockets**.
There is no `x11`, `session_bus` or `wayland` capability, no `DISPLAY`/
`XAUTHORITY`/`DBUS_SESSION_BUS_ADDRESS`/`WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR`
in the plugin or action environment, and no action bind of an X11/DBus/Wayland
socket. GUI launch goes through the host `open-uri` action, not a plugin
socket. Outside a full sandbox, `network` and plugin-side file reads are
advisory; only the host services it implements (`exec`, `tasks`, icon
`filesystem`, `open-uri`) are enforceable. The host logs the granted
capability set for every instance at startup. There is no separate first-run
capability confirmation in this design; the config file is the approval.

### Action sandboxing and environment

v1 has three action kinds plus the `panel` actions:

- **`exec`** — headless command. The host spawns the argv directly inside the
  same bwrap filesystem/network policy, cgroup limits and RLIMITs as the
  instance. It receives no `DISPLAY`, `XAUTHORITY`, `WAYLAND_DISPLAY`,
  `DBUS_SESSION_BUS_ADDRESS` or `XDG_RUNTIME_DIR` and therefore cannot open an
  X11, Wayland or DBus connection. Network is available only when `network` is
  granted. Requires `exec`.
- **`open-uri`** — host-launched GUI. The host validates an absolute URI with
  an allowlisted scheme (`http`, `https`, `mailto`), rejects control bytes,
  credentials and non-absolute forms, passes the URI as a single argv element
  to `xdg-open` outside the plugin sandbox, and never accepts arbitrary argv,
  shell text or a `file:`/other scheme. This is how a plugin opens a browser,
  mail client or similar GUI without receiving a socket. Requires `exec`.
- **`notify`** — host notification with capped summary/body text. It runs no
  process and needs no capability; text is treated as plain text (no markup)
  and is rate-limited with the other actions.
- **`panel`** — `show`/`hide` need no capability; `refresh-execp` requires
  `exec` and is the only panel action that changes another runtime object.

Rules:

- Every `exec` action runs through the **same isolation policy as its
  instance** when `plugin_sandbox = 1`: the same bwrap filesystem view, the
  same network policy (an isolated namespace when `network` is absent), the
  same cgroup limits and RLIMITs (a per-action scope with the same
  `MemoryMax`/`TasksMax`) and the same plugin data roots. An action is never a
  shortcut to an unsandboxed process or a raw socket.
- If the sandbox backend cannot construct the `exec` wrapper, including the
  per-action cgroup scope, the `exec` capability is denied for that instance.
  The host does not fall back to unsandboxed execution for that action, that
  click or that session. Action scopes are tracked and stopped when the
  action completes or the panel exits.
- `plugin_isolation = "net"` actions are headless and run under the same
  network-only policy (a fresh network namespace), not a shared namespace
  identity, and have no filesystem isolation; the startup warning applies to
  both the plugin and its actions. `plugin_isolation = "none"` actions are
  unsandboxed and make no containment claim. Neither mode gains raw sockets.
- `plugin_command` and `plugin_args` go directly to process spawning. No
  `/bin/sh -c`, no globbing, no variable expansion and no pipeline is
  interpreted.
- An `exec` action carries an argv array. The host spawns `argv[0]` with
  `argv[1..]` directly; it never concatenates the array into a shell string
  and never substitutes clipboard or selection data into it. Action processes
  get stdin/stdout/stderr only: no protocol fd 3, no panel fds and no
  `TINT2_*` variables.
- Action environment is an explicit headless allowlist: `PATH`, `HOME`,
  `USER`, `LOGNAME`, `LANG`, `LC_*`, `TZ`, `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_DATA_DIRS` and `XDG_CONFIG_DIRS`.
  The host never forwards `DISPLAY`, `XAUTHORITY`, `WAYLAND_DISPLAY`,
  `DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`, `TINT2_*` (including
  `TINT2_CONFIG`), `SSH_AUTH_SOCK`, cloud/provider tokens, container
  credentials or arbitrary host variables to a plugin action. C `execp` and
  button commands still receive `TINT2_CONFIG` for compatibility; plugin
  actions deliberately do not.
- In a sandbox, `HOME` and the XDG paths point into the sandbox tree, not the
  host `$HOME`; `TMPDIR` is not forwarded and defaults to `/tmp`. `open-uri`
  and `notify` are host actions: they use the panel's own display/session but
  accept only the validated URI or capped text, never plugin argv or a socket.
- All action starts (`exec`, `open-uri`, `notify`) are capped at **4
  concurrent actions** and a **4-per-second** start rate with burst 8. Excess
  starts are ignored and logged once per minute; a plugin request that would
  start one receives `-32002`. A stress test issues 100 action starts and
  asserts bounded concurrency, no unbounded process table and no panel stall.

Tests:

- **Headless exec:** a sandboxed instance with `exec` runs a command that
  writes a file and exits 0; it works with no display.
- **Negative sandbox:** the same action cannot read `$HOME/.ssh`, cannot
  connect to X11, Wayland, DBus or the network, and sees no raw socket. The
  test starts the plugin at `~/plugin` and checks `~/.ssh` absent.
- **Open-uri:** a widget `open-uri` action launches a GUI fixture through the
  host `xdg-open` path (using a test scheme handler) and maps a window; the
  plugin itself still has no display/socket.
- **Stale action:** revoke a capability or restart the instance, click the old
  widget coordinates, and assert that no process starts.

### Wire limits

| Limit | Value | On violation |
|---|---|---|
| Frame size | 1 MiB including newline | Kill and restart |
| JSON nesting depth | 32 | Reject the frame; kill and restart |
| Widgets per instance | 32 | Reject `initialize`/`render` |
| Text / tooltip | 4096 bytes each | Reject the widget (`-32003`) |
| Icon path | 4096 bytes | Reject the widget |
| Action argv | 64 entries × 4096 bytes | Reject the widget |
| Outbound queue | 256 KiB per instance | Kill and restart |
| Render rate | 10 per second | Reject with `-32002`; not a timeout |
| Inbound frames | 100 per second, burst 200 | Reject/drop; sustained violation kills |
| Inbound bytes | 2 MiB per second, burst 4 MiB | Reject/drop; sustained violation kills |
| Icon file | 1 MiB, 2048×2048, 4M pixels | Reject the widget (`-32003`) |
| Icon decode | 64/s, 16 paths/s, 250 ms CPU/s | Reject with `-32002` |
| Concurrent actions | 4 per instance | Ignore excess; log once per minute |
| Action starts | 4/s, burst 8 | Ignore excess or `-32002` |
| Plugin data directory | 32 MiB, 1000 inodes | Mark plugin `Failed` |
| Log line | 8 KiB, 64 lines per second | Truncate / drop excess |
| Manifest | 64 KiB | Disable the instance |

### Icon decoding budget

Plugin icons are a confused-deputy and decode-DoS surface: the plugin chooses
a path but the host does the read and decode. The host restricts reads to the
plugin's `$PLUGIN_SHARE_DIR` and `plugin_icon_roots`, never `$HOME` or the
plugin root itself. Each instance has a decode budget:

| Limit | Value |
|---|---|
| File size | 1 MiB |
| Dimensions | 2048 × 2048 |
| Decoded pixels | 4,000,000 |
| Distinct paths | 16 per second |
| Decodes | 64 per second |
| File bytes | 4 MiB per second |
| Decoded pixels | 16,000,000 per second |
| Decode CPU | 250 ms per second |
| Cache | 64 entries, 32 MiB, LRU; misses never cached |

Over a per-file cap is `-32003`; over a per-instance rate is `-32002` and the
render is rejected. The host resolves with
`openat2(RESOLVE_BENEATH|RESOLVE_NO_SYMLINKS)` or, on older kernels, a
single nonblocking no-follow descriptor, `fstat` and `/proc/self/fd`
verification before reading, closing the previous TOCTOU window including a
parent-symlink swap. Decoding must run in a separate helper process with its
own `RLIMIT_AS`; until that helper exists, in-process decoding is a documented
residual risk, including the tiny-skia abort paths recorded in
[divergences](divergences.md). A cache hit does not re-read bytes or count as
a new distinct path; it still counts as one accepted snapshot.

The decoder helper runs in its own minimal sandbox: `bwrap` with
`--unshare-net --unshare-pid --unshare-ipc --unshare-uts`, only `/usr`, `/etc`,
`/lib` and `/lib64` (for its own dynamic loader), `/dev`, `/proc` and a tmpfs
`/tmp`; no plugin root, no `$HOME`, no panel socket. The only input file it
opens is the icon descriptor; the system runtime directories are read-only
loader paths, not plugin data. It receives the icon file descriptor and a
result pipe, nothing else. Its environment is sanitized, it
sets `PR_SET_NO_NEW_PRIVS=1` and `PR_SET_DUMPABLE=0`, installs a seccomp
denylist for process/mount/kernel/BPF/keyring operations and runs under
`RLIMIT_AS`/`RLIMIT_NOFILE`/`RLIMIT_FSIZE`. A helper isolation test asserts it
cannot open plugin roots, cannot use the network, cannot write outside the
result pipe and dies on the first denied syscall class. If the helper cannot
be sandboxed, the host falls back to the in-process decoder only when the
residual is explicitly accepted; otherwise icon rendering is disabled.

Tests submit a 2 MiB file, a 4096×4096 image, 17 distinct paths in one second
and a decoder CPU bomb; the host rejects them with `-32003`/`-32002`, keeps
the panel responsive and leaves the cache bounded.

### Timeouts and violations

| Event | Deadline | Reaction |
|---|---|---|
| Spawn to `initialize` result | 5 s | Failed start; backoff |
| Any request response | 5 s | Drop the response; 3 consecutive timeouts restart |
| `shutdown` result | 1 s | `SIGTERM` scope/process group |
| Exit after `SIGTERM` | 2 s | `SIGKILL` scope/process group |
| `Ready` uptime that resets backoff | 60 s | — |
| Start sequence exhausted | 60 s step failed | `Failed` until reload |
| Crash-loop window after `Ready` | 3 crashes in 10 min | `Failed` until reload |

Invalid UTF-8, invalid JSON, a non-object frame, an oversized frame or a full
outbound queue is an immediate kill and restart. An unknown method, a denied
capability or an invalid widget is an error response; repeated denials or
invalid widgets within 60 seconds escalate to a restart. Every kill and
restart is logged with the instance id and reason.

### Sandbox and isolation modes

`plugin_isolation` selects containment. `plugin_sandbox = 1` is an alias for
`plugin_isolation = "sandbox"`. A conflict is fail-closed: if
`plugin_sandbox = 1` and `plugin_isolation` is explicitly `"none"` or
`"net"`, the instance is disabled with a configuration error. An unknown
`plugin_isolation` value also disables the instance. The host never silently
downgrades a requested sandbox.

| Mode | Backend | Filesystem isolation | Network isolation | Process limits |
|---|---|---|---|---|
| `none` (default) | direct spawn | no | no | RLIMIT only |
| `net` | `unshare --user --map-root-user --net` | no | yes | RLIMIT only; startup warning |
| `sandbox` | `bwrap` + systemd scope/cgroup v2 | yes | `network` grant | cgroup v2 + RLIMIT |

`plugin_isolation = "sandbox"` (or `plugin_sandbox = 1`) requires **`bwrap`
explicitly** and cgroup v2 with the `memory` and `pids` controllers. There is
no pluggable backend in v1 and no `unshare --net` fallback. If `bwrap`,
cgroup v2 or either controller is unavailable, the instance fails at startup
and follows the normal backoff/`Failed` path. A test removes `bwrap` from
`PATH` and asserts that `plugin_sandbox = 1` fails closed; conflict and
unknown-value tests assert that no process starts.

`plugin_isolation = "net"` is a separate, explicit network-only mode. It uses
`unshare` and logs a startup warning that the filesystem and `$HOME` are still
visible. If `unshare` is unavailable, `net` mode is a startup error. `net`
always unshares the network namespace; the `network` capability does not punch
a hole in it. It is not called a sandbox and makes no filesystem containment
claim.

### Plugin roots and binds

The host requires the manifest and command to live under a dedicated plugin
root. `plugin_manifest` may select a manifest file only inside one of these
roots; `plugin_manifest = ~/plugin.toml`, or any path outside
`$XDG_DATA_HOME/tint2/plugins/<plugin_name>/` (or the corresponding
`$XDG_DATA_DIRS` root), is rejected. A manifest in `$HOME` cannot make
`$HOME/share` a share root.

- `$PLUGIN_ROOT` is the canonical plugin directory under
  `$XDG_DATA_HOME/tint2/plugins/<plugin_name>/` (or the corresponding
  `$XDG_DATA_DIRS` root). The canonical command path must stay inside it.
- `$PLUGIN_SHARE_DIR` is the dedicated `$PLUGIN_ROOT/share` directory. It must
  be a real directory owned by the invoking user or root, mode without group/
  other write, and must not be a symlink. It is mounted read-only.
- `$PLUGIN_DATA_DIR` is the dedicated
  `$XDG_DATA_HOME/tint2/plugin-data/<plugin_name>/` directory, created with
  mode 0700 if absent. It must be a real directory, not a symlink, and all
  instances of the same plugin share it.
- Share and data are opened with
  `openat(O_PATH|O_NOFOLLOW|O_DIRECTORY|O_CLOEXEC)`, `fstat`ed, and checked to
  stay under their canonical roots. The host keeps the `O_PATH` descriptor and
  binds the verified canonical path/descriptor (`/proc/self/fd/<n>` where
  bwrap accepts it, otherwise the canonical path revalidated immediately
  before the scope is created). It never binds `$HOME`, the command's
  containing directory, `~/.ssh`, `~/.config` or any sibling of the command.
  Helpers and static assets belong in `$PLUGIN_SHARE_DIR`.
- The data directory has a quota of **32 MiB and 1000 inodes**, checked at
  startup and periodically (at least every 60 seconds). Exceeding it marks the
  plugin `Failed`, kills the scope and logs the usage; a disk-fill test
  asserts this. Quota is per plugin name, shared by all its instances.
- Tests replace `share` with a symlink to `$HOME` and
  `plugin-data/<name>` with a symlink to `$HOME`; both must be rejected before
  bwrap starts. A plugin installed at `~/plugin` must not see `~/.ssh`.

The no-network form of the plugin process sandbox is:

```bash
bwrap \
  --unshare-net \
  --unshare-pid \
  --unshare-ipc \
  --unshare-uts \
  --ro-bind /usr /usr \
  --ro-bind /etc /etc \
  --ro-bind /bin /bin \
  --ro-bind /sbin /sbin \
  --ro-bind /lib /lib \
  --ro-bind /lib64 /lib64 \
  --tmpfs /tmp \
  --tmpfs /run \
  --dir /run/tint2 \
  --dir /run/tint2/home \
  --dir /run/tint2/config \
  --dir /run/tint2/cache \
  --ro-bind "$PLUGIN_COMMAND" /run/tint2/command \
  --ro-bind "$PLUGIN_SHARE_DIR" /run/tint2/share \
  --bind "$PLUGIN_DATA_DIR" /run/tint2/data \
  --dev /dev \
  --proc /proc \
  --chdir /run/tint2 \
  --die-with-parent \
  -- /run/tint2/command <args...>
```

`--ro-bind "$PLUGIN_SHARE_DIR"` is omitted when the plugin has no `share`
directory. In the sample, `$PLUGIN_COMMAND`, `$PLUGIN_SHARE_DIR` and
`$PLUGIN_DATA_DIR` are the verified canonical paths or `/proc/self/fd/<n>`
descriptors from the checks above, never raw config strings. `/bin` and
`/sbin` are required for shell-wrapper plugins whose shebang is `#!/bin/sh`;
omit a runtime path only when the system lacks it.
`--unshare-net` is present when `network` is not granted and removed when it
is. `--unshare-pid`, `--unshare-ipc` and `--unshare-uts` isolate process,
SysV IPC and hostname state for the whole sandbox. The plugin process sees
`HOME=/run/tint2/home`, `XDG_CONFIG_HOME=/run/tint2/config`,
`XDG_CACHE_HOME=/run/tint2/cache`, `XDG_DATA_HOME=/run/tint2/data`,
`XDG_DATA_DIRS=/run/tint2/share`, `TINT2_PLUGIN_DATA_DIR=/run/tint2/data` and
no host `$HOME`.

Host-spawned `exec` actions use the same filesystem/network wrapper, with the
action argv in place of the plugin command. v1 adds **no raw socket binds**:
there is no X11, XAUTHORITY, DBus or Wayland mount, and no action receives
those environment variables. `open-uri` and `notify` are host actions outside
the plugin sandbox; they accept only a validated URI or capped text, never
plugin argv or a socket. If the backend cannot construct the `exec` wrapper,
`exec` is denied for that instance; the host never falls back to an
unsandboxed action.

### Resource limits and containment

Every `plugin_sandbox = 1` instance runs under a systemd user scope with
cgroup v2 limits. The scope is mandatory; if the user manager is unavailable
or `/sys/fs/cgroup/cgroup.controllers` does not list both `memory` and `pids`,
startup fails closed.

```bash
systemd-run --user --scope --quiet \
  --property=MemoryMax=128M \
  --property=TasksMax=64 \
  -- bwrap ... -- /run/tint2/command <args...>
```

`TasksMax=64` maps to `pids.max`. The host also sets, in the child before
`exec`, `RLIMIT_AS=256 MiB`, `RLIMIT_FSIZE=16 MiB`, `RLIMIT_NOFILE=64` and
`RLIMIT_NPROC=64` as defense-in-depth. `RLIMIT_NPROC` is not the process cap:
the cgroup `pids.max`/`TasksMax` is the enforced limit; the rlimit only adds a
second, per-user backstop. The same RLIMITs are applied in `net` and `none`
modes; only `sandbox` mode has the cgroup backstop.

Because shutdown stops the whole scope, a helper that calls `setsid()` is
still contained by the cgroup. In `net` and `none` modes the process group is
best effort and a `setsid()` helper can escape; the host does not claim
otherwise. Tests run a `setsid` helper, a fork bomb above `TasksMax` and a
memory allocation above `MemoryMax`; the panel must stay responsive, the
scope must be killed and the instance must enter backoff/`Failed` without
leaking descriptors.

Do **not** pass service-only sandbox properties to `--scope`; systemd 262
rejects them for a scope. Filesystem and network isolation belong to the
`bwrap` wrapper. On systemd 262, `--scope` preserves fd 3; the host's recorded
direct child is the process-group leader (the scope), and the plugin command
runs in that group. `kill(-pgid)` on the recorded direct child therefore
reaches the whole scope. The sandbox test asserts fd 3 and `kill(-pgid)`
coverage for the direct and `net` (`unshare`) modes and the `sandbox`
(`bwrap` + `systemd-run`) form, and runs a `#!/bin/sh` wrapper to catch a
missing `/bin` or `/sbin` bind.

### Files and trust

- The manifest, the command and any icon path are resolved to regular files.
  They must be owned by the invoking user or by root, must not be
  world-writable, and must not have setuid or setgid bits. Symlinks are
  resolved and the target is checked. An icon path is resolved and opened only
  when the `filesystem` capability was granted and the canonical path stays
  under `$PLUGIN_SHARE_DIR` or a `plugin_icon_roots` entry; otherwise the
  render is rejected before any filesystem access.
- Plugin packages installed under `/usr` are owned by root and are trusted in
  the same way as any other system executable. The host does not require root
  ownership for a plugin in `$HOME`.
- There are no signatures or plugin repositories in API v1. Trust comes from
  file ownership and permissions; a future version may add signed manifests.
- The host never writes plugin files, never updates a plugin and never
  downloads one.

### Logging and names

- Plugin `id`, `plugin_name` and widget ids are restricted to safe ASCII
  patterns. Display names, stderr lines and unknown field/method names have
  control bytes, ANSI escapes and newlines stripped or escaped before they
  reach the panel log; invalid UTF-8 is replaced lossily.
- A stderr line is capped at 8 KiB, rate-limited to 64 lines per second and
  prefixed with the instance id. Excess lines are dropped with a counter.
- Unknown field/method names are escaped, truncated to 128 bytes and logged
  once per unique name, capped at 256 names per instance; beyond that the host
  increments a counter instead of allocating more strings.
- Log records are structured (`instance_id`, `event`, `code`, `detail`) and
  never interpolate a raw plugin string into a format string. A log-injection
  test sends ANSI escapes, `\n`, `\r`, NUL and an oversized name and asserts
  single-line, escaped output. A redaction test sets a marker value in
  `plugin_options` and asserts that it appears in no startup, error or dump
  output; a config-mode test asserts the group/other-readable warning.

### Residual decoders and parsers

Pango markup parsing, JSON parsing and (until the helper exists) plugin icon
decoding still run in the panel. The markup allowlist, JSON limits and icon
budget reduce the reachable input surface but do not make the decoders
infallible; a parser/decoder bug remains a panel-level residual. The icon
decoder must move to the sandboxed helper described above, and the existing
tiny-skia/decoder risks are recorded in [divergences](divergences.md).

### Residual same-uid observations

A process running as the same user can inspect `/proc/<pid>/fd`,
`/proc/<pid>/environ` and the panel's sockets. That is an operating-system
property, not a plugin protocol boundary; a malicious same-uid process can
also attach with ptrace when permitted. The design does not claim otherwise.
Separate users, PID/user namespaces or a system-level sandbox are required to
protect secrets from same-uid code. This is also why `plugin_options` must not
contain secrets.

## SDK

`tint2-plugin-sdk` is a Rust crate that implements the wire protocol and
exposes typed messages, a `run()` loop and a `Plugin` trait. The wire schema is
the contract; the crate is convenience. A plugin written without the SDK, in
any language, is first-class as long as it emits the same JSON.

The crate layout:

```text
tint2-plugin-sdk/
  Cargo.toml
  src/lib.rs        run(), run_on(), Plugin, Context, Error
  src/protocol.rs   serde types for API v1 requests, responses and errors
  src/plugin.rs     dispatch loop, ids, framing, timeout handling
  examples/clock-plugin.rs
  examples/status-plugin.rs
  examples/fd-audit.rs
```

`fd-audit` is a test-only plugin: it opens `/proc/self/fd`, records the
descriptor numbers it was given, and exits non-zero if it sees anything other
than 0, 1, 2 and 3 after excluding the directory handle used for the listing.
The sandbox and spawn tests run it directly, through `bwrap`, through
`unshare` and through `systemd-run`; it is not installed.

The plugin-facing trait:

```rust
pub trait Plugin {
    fn initialize(&mut self, ctx: &Context, config: &Config)
        -> Result<Vec<Snapshot>, Error>;
    fn tick(&mut self, ctx: &Context, sequence: u64)
        -> Result<Vec<Snapshot>, Error> { Ok(Vec::new()) }
    fn on_click(&mut self, ctx: &Context, click: &Click)
        -> Result<bool, Error> { Ok(false) }
    fn on_event(&mut self, ctx: &Context, event: &Event) {}
    fn theme_changed(&mut self, ctx: &Context, theme: &Theme) {}
    fn config_changed(&mut self, ctx: &Context, config: &Config)
        -> Result<Vec<Snapshot>, Error> { Ok(Vec::new()) }
    fn task_event(&mut self, ctx: &Context, event: &TaskEvent) {}
    fn shutdown(&mut self, ctx: &Context) {}
}

pub fn run<P: Plugin + 'static>(plugin: P) -> Result<(), Error>;
pub fn run_on<P: Plugin + 'static>(fd: RawFd, plugin: P) -> Result<(), Error>;
```

`run()` uses fd 3; `run_on()` takes an explicit fd for tests and for hosts
that pass a different descriptor during development. `run()` is a blocking
single-threaded loop: read a line, dispatch, write the response. A plugin that
waits on the network or a subprocess should do that on its own thread and use
`ctx.render_sender()` to publish a snapshot when data arrives; the sender is
`Send + Sync`, assigns request ids and serializes writes. Returning snapshots
from `tick` is a shortcut for the common synchronous case. The SDK's `Config`
mirrors the protocol `config` object and includes `args`, `interval_ms`,
`options` and `background_id`; the current granted capabilities are available
from `ctx.capabilities()` and are updated before `config_changed` is
dispatched.

The `clock-plugin` example has no capabilities, `interval_ms = 1000`, and
renders one text widget:

```rust
use tint2_plugin_sdk as sdk;

struct Clock;

impl sdk::Plugin for Clock {
    fn initialize(&mut self, _ctx: &sdk::Context, _config: &sdk::Config)
        -> Result<Vec<sdk::Snapshot>, sdk::Error> {
        Ok(vec![self.snapshot()])
    }

    fn tick(&mut self, _ctx: &sdk::Context, _sequence: u64)
        -> Result<Vec<sdk::Snapshot>, sdk::Error> {
        Ok(vec![self.snapshot()])
    }
}

impl Clock {
    fn snapshot(&self) -> sdk::Snapshot {
        sdk::Snapshot {
            id: "clock.time".to_string(),
            kind: sdk::Kind::Text,
            text: chrono::Local::now().format("%H:%M").to_string(),
            markup: sdk::Markup::Plain,
            icon: None,
            tooltip: String::new(),
            background_id: 0,
            progress: None,
            size_hint: sdk::SizeHint::default(),
            actions: sdk::Actions::default(),
            update_interval: 1000,
        }
    }
}

fn main() -> Result<(), sdk::Error> {
    sdk::run(Clock)
}
```

The `status-plugin` example is a trusted local example. It reads
`/proc/loadavg` and `/proc/meminfo` itself and renders two widgets: a text
widget with the one-minute load average and a progress widget with
used-memory fraction. It declares `filesystem` to document the expectation,
but that capability only gates icon paths the host loads; the host cannot
enforce or observe the plugin's own `/proc` reads. A sandboxed deployment must
bind `/proc` read-only or provide the values through a future host method. The
example uses `update_interval = 5000`, handles `theme_changed` by re-reading
the foreground color, and returns `handled: false` for clicks because it
exposes no `plugin` actions.

The examples and the `fd-audit` test plugin are ordinary Cargo binaries in the
SDK repository. They are not installed by the panel and are not part of the
0.1.0 workspace. The SDK version follows the protocol:
`tint2-plugin-sdk 0.1` targets API 1, and the crate reaches 1.0 when the API
is frozen at tint2-rs 1.0. Before that, Rust API changes are allowed; a change
that alters the JSON on the wire is a protocol change and follows the
versioning rules below.

## Compatibility and versioning

- **API v1 is frozen at tint2-rs 1.0.** Until then the protocol may still
  change, but every change is documented in the changelog and in this file.
  After 1.0, v1 only grows: no field is removed, renamed or given a different
  meaning within the v1 lifetime.
- **Additive changes are allowed.** A new optional field, a new notification
  or a new error code is additive. Hosts ignore unknown snapshot fields and
  unknown notifications; plugins ignore unknown fields in `config`,
  `theme_changed` and event payloads. Unknown request methods return
  `-32601`, which is an error but not a protocol violation.
- **Breaking changes need a new API version.** A removed field, a changed
  type, a changed default that alters rendering, or a new required field is a
  new `api` value (`"2"`), never a silent change to `"1"`.
- **The host supports the last two API versions.** When v2 exists, the
  current host still accepts plugins declaring `api = "1"` and `api = "2"`.
  When v3 exists, v1 is dropped. A plugin declares exactly one API version in
  its manifest.
- **Deprecation policy.** A field or method is marked deprecated in this
  document and the changelog for at least two minor releases and six months
  before it is removed in a new API version. Deprecated fields keep working
  during that window with the same meaning. The host logs one warning per
  plugin when a deprecated field is used.
- **Host and plugin version are independent.** `initialize.api_version` is
  the protocol version, not the tint2-rs or plugin release version. A plugin
  that reports `version = "0.9.0"` and `api = "1"` is compatible with any v1
  host; once the host ships it reports its supported API versions in
  `tint2 --version`.
- **Schema ownership.** The JSON Schema in this document is the normative
  definition. The SDK's serde types and builders are a convenience; if they
  disagree with the schema, the schema wins and the SDK is fixed.

## Milestones

The milestones match [roadmap](roadmap.md); this section is the plugin-specific
view.

| Milestone | Scope | Exit criterion |
|---|---|---|
| 0.3 | Protocol draft, host transport, `X` panel item, text-only snapshots, one CLI reference plugin (`tint2-plugin-clock`); no SDK | A clock plugin runs in a panel, survives a kill and restart, and the protocol has request/error tests for every method implemented in 0.3: `initialize`, `render`, `on_click`, `shutdown`, `tick`, `theme_changed` and `config_changed`, plus the inbound budget/error-flood path |
| 0.4 | Widget snapshots with icon and progress, headless `exec` + host `open-uri`/`notify`, `exec` capability, `on_event`/`task_event`, theme integration, SDK draft and the `clock-plugin`/`status-plugin` examples, action-sandbox/env, bind canonicalization, data quota, action stress, isolation conflict, decoder-helper, reload/generation/FD, resource-limit, stale-action, inbound 100k, icon-budget and markup-allowlist tests | A plugin can render an icon, a progress bar and all action kinds; a malformed snapshot is rejected without crashing; both examples build against the draft SDK; headless exec works without display and cannot reach X11/Wayland/DBus/network/`$HOME`, while `open-uri` opens a GUI through the host |
| 0.5 | SDK stabilization, sandbox backend hardening, desktop polish | Both examples build against the release-candidate SDK; `plugin_sandbox = 1` fails closed without bwrap/cgroup and passes the fork/memory/`setsid` tests; desktop polish exit criteria in [roadmap](roadmap.md) pass |
| 1.0 | Frozen API v1, documented deprecation policy, compatibility report, package guidance | API v1 is frozen and the 1.0 compatibility suite passes; SDK 1.0 matches it, and two independent plugins declare `api = "1"` |

The 0.3 milestone does not promise icon transfer, actions or an SDK. 0.4 adds
the SDK draft and reference examples; 0.5 stabilizes them. 0.1.0 ships no
plugin host and no `X` item.

Post-release: 1.1 verifies that the frozen v1 schema is unchanged and that the
1.0 plugins still pass. That is a 1.1 exit criterion, not a 1.0 dependency.

## Open questions

- **Bidirectional task and window events.** API v1 is read-only: `task_event`
  reports state and the plugin cannot activate, close, shade or move a window.
  A future method could let a plugin request an action, but it needs the same
  confirmation and capability rules as a widget action, and a clear answer for
  what happens when the window disappears between request and action.
- **WASM as a later sandbox.** A WASI runtime would give memory limits and a
  capability-based filesystem/network boundary that a plain process does not
  have. The cost is a second protocol binding, a runtime dependency in the
  panel and a much larger surface than the socketpair. The process model
  stays the default; WASM is an experiment for 0.4, not a replacement.
- **Icon transfer format.** API v1 uses an absolute file path. Inline PNG
  bytes would let a sandboxed plugin return an icon without a shared
  filesystem and would avoid a path race, at the cost of base64 size and a
  decoder in the host. Decide at 0.4 after measuring a 64×64 and a 256×256
  icon.
- **Per-plugin memory budget.** `plugin_sandbox` fixes `MemoryMax=128M` and
  `TasksMax=64` plus RLIMITs. The open questions are whether the same cgroup
  limits should apply to `net`/`none` modes, whether 128 MiB is the right
  default for language runtimes, and how to report an out-of-memory kill
  distinctly from a crash.
- **Multiple widgets from one instance.** The schema already allows up to 32
  widgets, but the 0.3 layout treats the `X` item as one group. Whether each
  widget gets its own `panel_items` position or the group is laid out as a
  single item is deferred to the 0.4 UX work.
