# Quick start

This page takes a fresh install to a visible panel using the same
configuration format as tint2 17.0.2. If tint2-rs is not installed yet, start
with [installation](install.md).

## First run

Run the panel with no arguments:

```bash
tint2
```

With no `-c` option, tint2-rs resolves the configuration in this order:

1. `$XDG_CONFIG_HOME/tint2/tint2rc`, where `$XDG_CONFIG_HOME` defaults to
   `~/.config`.
2. The first `$XDG_CONFIG_DIRS/tint2/tint2rc`, where `$XDG_CONFIG_DIRS`
   defaults to `/etc/xdg`.
3. The tint2 theme embedded in the binary.

The user config directory is created with mode `0700` if needed. An existing
`tint2rc` is never overwritten: tint2-rs copies the first system config it
finds, or writes the embedded theme only when the user file is missing.
`-c FILE` bypasses the search, reads `FILE` directly and creates nothing, not
even when `FILE` does not exist.

The panel stays in the foreground and logs to the terminal; press Ctrl+C to
stop it.

## Run with an existing config

Use your existing tint2 file directly:

```bash
tint2 -c "$HOME/.config/tint2/tint2rc"
```

Any path works, for example `tint2 -c /etc/xdg/tint2/tint2rc` or a theme
file. The first log line, `tint2: Loading config file: ...`, names the file
that was read. If the file does not exist, the panel exits with an error
instead of creating it; remove `-c` when you want the default-path behavior.

### A minimal config

To create a known-good user config from scratch:

```bash
mkdir -p "$HOME/.config/tint2"
cat > "$HOME/.config/tint2/tint2rc" <<'EOF'
# Background 1
rounded = 0
border_width = 0
background_color = #111111 100
border_color = #111111 100

panel_items = TSC
panel_size = 100% 30
panel_position = bottom center horizontal
panel_background_id = 1
time1_format = %H:%M
EOF
tint2 -c "$HOME/.config/tint2/tint2rc"
```

This produces one full-width 30-pixel panel at the bottom center with a
taskbar (`T`), a system tray (`S`) and a `%H:%M` clock (`C`). If your session
sets `XDG_CONFIG_HOME`, use `$XDG_CONFIG_HOME/tint2/tint2rc` instead.

## Start at login

Pick one startup mechanism so two panels do not run at once.

- **Openbox:** add `tint2 -c "$HOME/.config/tint2/tint2rc" &` to
  `~/.config/openbox/autostart`, and remove any older tint2 line.
- **Mabox:** `mb-tint2-session` starts the panel and resolves `tint2` from
  `PATH`; installing to `~/.local/bin` is enough.
- **systemd user service:** the optional unit in
  [installation](install.md#start-at-login) runs the same command with
  `Restart=on-failure`.

Run `command -v tint2` in the session that starts the panel; it must resolve
to the tint2-rs install, not `/usr/bin/tint2`.

## Reload and restart

tint2-rs follows tint2's signal contract:

```bash
pkill -USR1 -x tint2   # reload the config in place
pkill -USR2 -x tint2   # re-exec the original argv
```

- `SIGUSR1` rebuilds the session from the same config path, keeping the same
  PID and X connection. Use it after editing `tint2rc`.
- `SIGUSR2` replaces the process image with the original argv, keeping the
  same PID. Use it after installing a new `tint2` binary.
- `SIGTERM`, `SIGINT` and `SIGHUP` exit cleanly. `SIGHUP` does not reload.

Reload is the fast path for configuration edits; a re-exec is the fallback
when the binary itself changed.

## Show and hide

The `tint2-send` helper controls a running panel:

```bash
tint2-send show
tint2-send hide
tint2-send refresh-execp NAME
```

`show` and `hide` apply to every panel window in the session, not to one
monitor. They do not change the configuration, and an autohide panel remains
autohide: it can hide itself again according to its timers. `refresh-execp`
asks the executor whose `execp_name` equals `NAME` to refresh immediately;
names are limited to 20 bytes, matching C tint2.

## Logs

The panel writes diagnostics to stderr with a `tint2: ` prefix. For a
foreground run, keep the terminal or redirect the log:

```bash
tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2.log
```

For the systemd unit:

```bash
journalctl --user -u tint2.service -b -f
```

Debug switches such as `DEBUG_GEOMETRY` and `DEBUG_FRAMES` are listed in
[command line](cli.md); they are diagnostic additions and are usually only
needed when comparing against C tint2.

## First checks

Verify the binary before blaming the config:

```bash
tint2 --version
tint2 --test
```

Expected output:

```text
tint2 version 17.0.2 (tint2-rs 0.1.0)
tint2: all 34 tests succeeded.
```

Then start with the minimal config above and check the basics:

1. One panel, full width, 30 pixels tall, at the bottom center.
2. A taskbar that lists open windows.
3. A clock showing `%H:%M`, for example `14:05`.
4. No `cannot connect to X11` error or unexpected config warning in the log.

If the panel starts but looks wrong, reload after each config edit
(`pkill -USR1 -x tint2`) and change one key at a time.

## Next steps

- [Configuration reference](configuration.md) — every key and object.
- [Themes and icons](themes.md) — bundled themes, `tint2conf` and icon lookup.
- [Troubleshooting](troubleshooting.md) — panel, tray, icons and compositor.
- [Command line](cli.md) — options, hidden dumps, environment switches.
