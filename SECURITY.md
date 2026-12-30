# Security Policy

## Supported Versions

| Version | Supported          |
| ------- | ------------------ |
| 0.38.x  | Active             |
| 0.37.x  | Security fixes     |
| < 0.37  | No longer supported |

The newest minor release line receives active fixes, the previous minor line
receives security fixes only, and older lines are unsupported. See
[GitHub Releases](https://github.com/Traitome/oxo-flow/releases) for the
current release; update the table above when a new minor line ships.

## Reporting a Vulnerability

**Do not open a public issue.** Report privately through GitHub's private
vulnerability reporting (repository **Security** tab → **Report a
vulnerability**) or email **w_shixiang@163.com**.

Response within 48 hours. Fixes published within 7 days.

## Security Design

- **`#![forbid(unsafe_code)]` in the core and AI crates** — The CLI and web crates `#![deny(unsafe_code)]` with a small, audited set of `#[allow(unsafe_code)]` sites: Linux kernel bindings in the web crate (RLIMIT `pre_exec`, Landlock syscalls and their `pre_exec` hook, cgroup/uid setup) and one POSIX SIGPIPE disposition in the CLI; each site carries a SAFETY comment
- **Shell-injection defenses** — Wildcard and per-instance values reject command substitution and undeclared character sets before execution; workflow-declared `[config]` defaults remain trusted workflow-author shell input, while `config_overrides` from the CLI or API reject shell metacharacters (`$`, backticks, `;`, `|`, `&`, `<`, `>`, `\`, `#`, and control characters such as newlines and tabs) at the shared override boundary. Values are still interpolated as authored, so quotes and spaces can change argument boundaries or be consumed as shell syntax; the remaining risk is argument-boundary/globbing changes, not arbitrary command execution
- **Path traversal protection** — I/O paths validated against workspace boundaries
- **API key encryption** — Provider keys are encrypted at rest when `OXO_FLOW_MASTER_KEY` is configured; otherwise the local database uses the documented plaintext compatibility mode
- **Rate limiting** — Per-IP across all API endpoints (100 requests per 60 s by default), plus a per-account + per-IP brute-force limiter on login
- **No secrets in source** — Credentials come from environment variables, a
  configured master-key-sealed store, or the documented plaintext compatibility
  mode; plaintext mode is not suitable for shared production hosts
- **Input validation** — Structured error responses `{code, message, detail, suggestion}`

## Trust Boundary

The deterministic engine, web authorization layer, AI tools, MCP servers, workflow
shells, and execution backends are separate trust domains. AI output is untrusted
input and must pass deterministic parsing, validation, and the relevant approval
path before it can affect a run.

This separation is not yet a complete security boundary:

- environment setup shells inherit the ambient process environment (accepted
  risk #1174); rule shells are environment-cleared and allowlisted;
- team/HPC execution is not tenant-isolated by default; explicitly enabled
  `OXO_FLOW_WEB_SANDBOX` / `OXO_FLOW_WEB_ISOLATION` modes add a Linux,
  local-only kernel boundary, including the prototype `cgroupv2-uid`
  composition;
- expanded sensitive values can reach scheduler and container artifacts;
- malformed tool arguments can fail open, and a generic MCP token can be sent to
  any activated MCP endpoint;
- malformed or partial AI repairs can overwrite a complete workflow until the
  repair path is hardened.

Treat AI-assisted workflows as authoring aids, validate every generated artifact,
and do not expose team/HPC execution to untrusted workflow authors. The
release-blocking evidence and exit criteria are maintained in
[`docs/superpowers/audits/industrial-scientific-audit-ledger.md`](docs/superpowers/audits/industrial-scientific-audit-ledger.md).

## Dependency Auditing

`cargo audit` runs in CI. `Cargo.lock` committed. Vulnerabilities addressed within 7 days.
