# Security policy

tint2-rs is an X11 panel that reads configuration, icons, desktop files and
window properties from the same user session. Security reports are welcome and
are handled privately.

## Supported versions

| Version | Supported |
|---|---|
| 0.1.x | Yes; security fixes target the latest 0.1.x release. |
| Earlier snapshots and forks | No. |

Development builds from `main`, distribution-patched builds and forks are
supported by their maintainers, not by this project. Reproduce the issue on
the latest 0.1.x release before reporting.

## Reporting a vulnerability

Use GitHub's private reporting on the repository:

1. Open the **Security** tab at
   <https://github.com/pladombrowski/tint2-rs/security>.
2. Choose **Report a vulnerability** (GitHub Security Advisories).
3. Describe the issue with the version, a minimal configuration, reproduction
   steps and the impact you believe it has.

Do not open a public issue, discussion or pull request, and do not attach a
working exploit to a public channel. If private reporting is unavailable, open
a minimal public issue asking the maintainer to establish a private channel,
without technical details.

Include when possible:

- `tint2 --version` and how the binary was built (release, distribution
  package or `main`).
- The smallest `tint2rc` that reproduces the problem, with secrets removed.
- X11 environment: distribution, window manager, compositor and monitor
  layout.
- A reproducer, crash log or memory-safety evidence.
- The impact: code execution, information disclosure, file access, panel
  crash, denial of service beyond the panel process, and so on.

## Scope

In scope:

- The configuration parser: `tint2rc` values, object syntax, escaping,
  integer and string bounds, and error handling on hostile input.
- Icon, SVG and desktop-file parsing: PNG/SVG/XPM decoding, icon theme lookup,
  `.desktop` fields and launcher command construction.
- X11 property handling: `_NET_WM_ICON`, `_NET_CLIENT_LIST`, XSETTINGS,
  `UTF8_STRING`, `_NET_WM_NAME`, EWMH/ICCCM fields and other values supplied
  by other X clients.
- The executor environment: environment variables, output capture and limits,
  and the boundary between configured commands and the panel.
- XDND and drag-and-drop payloads, including URI lists, text and thumbnail
  data from other clients.
- The system tray: XEmbed and `snixembed` selection, client messages and tray
  window handling.
- The future plugin host and protocol described in
  [plugin system](docs/dev/plugin-system.md), once implemented.

Vulnerabilities in third-party dependencies that affect tint2-rs are in scope
when the project can mitigate them.

## Out of scope

- Local privilege escalation that requires an already compromised user account
  or another process running as the same user.
- X11's inherent lack of isolation: any local X client can observe, inject or
  read many things by design. A report must show impact beyond what X11
  already grants.
- Denial of service caused by a malicious local X client unless it crosses the
  process boundary, for example memory corruption, code execution, file access
  outside the documented behavior or a crash that persists across restarts.
- Configurations that deliberately run commands. The executor and launcher run
  user-supplied commands under the user's account; running an untrusted
  configuration is equivalent to running its commands.
- Missing features, visual differences from C tint2 and configuration
  misunderstandings; use the issue tracker instead.
- Unsupported versions, forks and distribution patches.

## Response

- Acknowledge receipt within 7 days.
- Triage and confirm scope within 14 days.
- Provide a fix or a mitigation plan after triage, and agree on a disclosure
  date. Complex issues may take longer; we will keep you informed.
- Credit reporters in the advisory and release notes unless you ask to stay
  anonymous.
- There is no bug bounty.

## Safe harbor

We consider good-faith security research authorized when it:

- Stays within your own account and systems, or systems you have permission to
  test.
- Avoids data exfiltration, privacy violations, persistence and disruption of
  other users.
- Does not use a vulnerability for anything beyond demonstrating impact.
- Reports the issue privately and does not disclose it publicly before a fix
  or an agreed disclosure date.

We will not pursue legal action for research that follows this policy. This
policy does not authorize testing of third-party systems or services.

## Disclosure

Fixes and advisories are coordinated through GitHub Security Advisories.
Please do not publish details, proof-of-concept code or a working exploit
before a fix is available and a disclosure date is agreed.

