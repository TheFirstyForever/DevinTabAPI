# Security Policy

## Scope

DevinTabAPI patches files of the Devin Desktop client on the local machine and
runs a local daemon listening on `127.0.0.1`. The injected runtime executes
plugin code inside the client webview - install only plugins you trust,
the same care you would apply to browser extensions.

## Reporting a vulnerability

Please do **not** open a public issue for security reports.
Instead, open a private security advisory on GitHub:

**Repository → Security → Advisories → Report a vulnerability**

or contact the maintainer through the email listed on their GitHub profile.

Include: affected version, reproduction steps, and whether the issue requires
local access or is remotely triggerable.

## Notes

- The daemon binds to localhost only; if you ever observe it bound to an
  external interface, treat it as a bug and report it.
- Never commit tokens, session cookies, or client machine paths with
  sensitive data to issues or PRs.
