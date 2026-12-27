//! Built-in tools available to all AI agents.
//!
//! These tools are compiled into the binary and always available.
//! Additional tools can be registered by plugins or MCP servers.

use async_trait::async_trait;
use futures::StreamExt;

use super::{EgressTarget, Tool, ToolDef};
use crate::error::AiError;

/// Read contents of a local file.
///
/// Scoping (#518): a scoped tool may only read below its workspace root —
/// the model-driven read is the source of the prompt-injection exfiltration
/// chain (read `~/.oxo-flow/ai_config.json` / `~/.ssh` / `.env`, then ship
/// the contents out via `fetch_url`). A scoped tool is read-only and
/// auto-executes; an UNSCOPED tool is not considered read-only, so it only
/// runs where a human approver exists — with no approver it is refused.
/// `Default` (and `new()`) produce the unscoped, fail-closed variant.
pub struct ReadFileTool {
    scope: Option<std::path::PathBuf>,
}

impl ReadFileTool {
    pub fn new() -> Self {
        Self { scope: None }
    }

    /// Restrict reads to the workspace rooted at `root` (typically the
    /// project directory holding the workflow and reference files).
    pub fn scoped(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            scope: Some(root.into()),
        }
    }
}

impl Default for ReadFileTool {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolve `path` against the scope root, rejecting any escape.
///
/// Absolute paths are allowed only when they stay below the (canonicalized)
/// root; relative paths may not traverse out with `..`. Lexical
/// normalization happens before the prefix check so `root/../x` is judged on
/// its normalized form, not on its text.
fn resolve_scoped_path(root: &std::path::Path, raw: &str) -> Result<std::path::PathBuf, AiError> {
    use std::path::Component;

    let root_abs = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let joined = if std::path::Path::new(raw).is_absolute() {
        std::path::PathBuf::from(raw)
    } else {
        root_abs.join(raw)
    };
    let mut normalized = std::path::PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(AiError::ToolError {
                        tool: "read_file".into(),
                        message: format!("path '{raw}' escapes the workspace scope"),
                    });
                }
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    if !resolves_within(&root_abs, &normalized) {
        return Err(AiError::ToolError {
            tool: "read_file".into(),
            message: format!(
                "path '{raw}' is outside the workspace scope — read_file can only access files in the project directory"
            ),
        });
    }
    Ok(normalized)
}

/// True when `candidate` (which may not exist yet) stays below `root_abs`.
///
/// Symlinks make a text-prefix check wrong in both directions (e.g. macOS
/// `/var` → `/private/var`), so the nearest existing ancestor is
/// canonicalized and the non-existent tail re-appended before comparing.
fn resolves_within(root_abs: &std::path::Path, candidate: &std::path::Path) -> bool {
    if let Ok(resolved) = std::fs::canonicalize(candidate) {
        return resolved.starts_with(root_abs);
    }
    let mut ancestor = candidate.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match ancestor.parent() {
            Some(parent) => {
                if let Some(name) = ancestor.file_name() {
                    tail.push(name.to_os_string());
                }
                ancestor = parent.to_path_buf();
            }
            None => return false,
        }
        if let Ok(resolved) = std::fs::canonicalize(&ancestor) {
            let mut full = resolved;
            for part in tail.iter().rev() {
                full.push(part);
            }
            return full.starts_with(root_abs);
        }
    }
}

/// Bounded alternatives appended to the oversized-file error (issue #1259,
/// audit AI-12).
///
/// The message must name ONLY tools the session actually exposes. The
/// standard registry ([`knowledge_tool_registry`]) has no shell/bash tool,
/// so the earlier "read only the lines you need with a shell command" wording
/// directed the model at a channel that does not exist. `read_file` itself
/// takes only a `path` (no line-range option), so the real bounded moves are:
/// a narrower file, the embedded docs, or a URL fetch. The registry-membership
/// test `oversized_read_guidance_names_only_registry_tools` keeps this string
/// from drifting away from the registry again.
const OVERSIZED_READ_GUIDANCE: &str = "read_file reads whole files only (it has no line-range option), so read a smaller file instead — for example a narrower summary or excerpt of this file, the embedded docs via lookup_skill/lookup_doc, or a URL source via fetch_url";

#[async_trait]
impl Tool for ReadFileTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "read_file".into(),
            description: "Read the contents of a local file. Use this to get information from user-provided reference files or existing workflow configurations. Embedded skills and tool docs are not on disk — get them with lookup_skill/lookup_tool instead of reading files.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Absolute or relative path to the file"
                    }
                },
                "required": ["path"]
            }),
        }
    }

    fn name(&self) -> &str {
        "read_file"
    }

    fn is_read_only(&self) -> bool {
        // Only a scoped tool is safe to auto-execute (#518).
        self.scope.is_some()
    }

    async fn execute(&self, arguments: &str) -> Result<String, AiError> {
        let args: serde_json::Value =
            serde_json::from_str(arguments).map_err(|e| AiError::ToolError {
                tool: "read_file".into(),
                message: format!("invalid arguments: {e}"),
            })?;

        let path = args["path"].as_str().ok_or_else(|| AiError::ToolError {
            tool: "read_file".into(),
            message: "missing 'path' argument".into(),
        })?;

        let resolved = match &self.scope {
            Some(root) => resolve_scoped_path(root, path)?,
            None => std::path::PathBuf::from(path),
        };

        // Stat-first regular-file gate (issue #714, pattern from #695/#706):
        // read_to_string on a writer-less FIFO blocks the AI worker forever.
        // Missing files fall through to the read error below, which steers
        // to embedded knowledge. The size cap (#948 P2-2) mirrors fetch_url's
        // MAX_FETCH_BYTES: a model-directed read of a huge data file would
        // otherwise be buffered whole (OOM risk) and dumped into the model
        // transcript — tool results must stay bounded.
        const MAX_READ_BYTES: u64 = 256 * 1024;
        if let Ok(meta) = std::fs::metadata(&resolved) {
            if !meta.is_file() {
                return Err(AiError::ToolError {
                    tool: "read_file".into(),
                    message: format!("cannot read '{path}': not a regular file"),
                });
            }
            if meta.len() > MAX_READ_BYTES {
                return Err(AiError::ToolError {
                    tool: "read_file".into(),
                    message: format!(
                        "cannot read '{path}': file is {} bytes (read_file caps at {MAX_READ_BYTES} — the result must fit the model context). {OVERSIZED_READ_GUIDANCE}",
                        meta.len()
                    ),
                });
            }
        }

        let content = std::fs::read_to_string(&resolved).map_err(|e| AiError::ToolError {
            tool: "read_file".into(),
            message: format!(
                "cannot read '{path}': {e} — embedded skills and tool docs are not files on disk; get them with lookup_skill and lookup_tool instead of read_file"
            ),
        })?;

        Ok(content)
    }
}

/// Hostname suffixes treated as site-local and always blocked.
pub(crate) const BLOCKED_HOST_SUFFIXES: [&str; 3] = [".localhost", ".local", ".internal"];

/// Wall-clock bound for a single fetch hop, including TLS handshake.
const FETCH_TIMEOUT_SECS: u64 = 15;

fn user_agent() -> String {
    format!(
        "oxo-flow/{} (+https://github.com/Traitome/oxo-flow)",
        env!("CARGO_PKG_VERSION")
    )
}

/// Build a fetch client, optionally pinned to one screened address.
///
// A browser-like User-Agent: some sources (Bioconductor, GitHub raw, docs
// sites) 403 the default reqwest UA, which sent the model into retry loops
// during pipeline generation (issue #79 P1-10). Redirects are manual so
// every hop re-runs the SSRF screen. Fails closed (#948 P3-5): a builder
// failure previously fell back to a DEFAULT client with redirect-following
// and no timeout — silently discarding every bound this function exists to
// apply. There is no legitimate fallback, so the error propagates.
fn fetch_client(pin: Option<(&str, std::net::SocketAddr)>) -> Result<reqwest::Client, AiError> {
    let builder = reqwest::Client::builder()
        .user_agent(user_agent())
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none());
    // Pinning overrides name resolution ONLY: SNI and certificate checks
    // still run against the hostname, so https stays verifiable.
    let builder = match pin {
        Some((host, addr)) => builder.resolve(host, addr),
        None => builder,
    };
    builder.build().map_err(|e| AiError::Config {
        message: format!("failed to build fetch HTTP client: {e}"),
    })
}

/// A URL that passed the SSRF screen, plus optional request pinning.
///
/// `pin` is set whenever DNS was consulted: the screened address travels
/// with the target so the connection goes to exactly what was vetted —
/// closing the re-resolution window (DNS rebinding) between screening and
/// connecting. Allowlisted hosts and literal IPs skip DNS and need no pin.
struct ScreenedTarget {
    url: reqwest::Url,
    pin: Option<(String, std::net::SocketAddr)>,
}

/// Comma-split, trim and lowercase — the shared convention for
/// operator-supplied host/origin lists (`OXO_FLOW_AI_FETCH_ALLOW`,
/// `OXO_FLOW_MCP_TRUSTED_ORIGINS`). One parser so the two lists cannot
/// drift apart.
pub(crate) fn parse_allowlist(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Comma-separated explicit exemptions (`OXO_FLOW_AI_FETCH_ALLOW`), applied
/// to hostnames/IP literals verbatim before validation.
pub(crate) fn fetch_allowlist() -> Vec<String> {
    parse_allowlist(&std::env::var("OXO_FLOW_AI_FETCH_ALLOW").unwrap_or_default())
}

/// Canonical origin of an `http(s)` URL: `scheme://host[:port]` with the
/// default port omitted and path/query/fragment dropped. The single origin
/// transformation for the crate — MCP endpoint trust (`mcp::origin_of`
/// delegates here), `fetch_url`'s egress classification and the data-release
/// trust list all compare these strings, so the spellings cannot drift.
/// `None` for unparseable URLs and non-`http(s)` schemes (an opaque-scheme
/// URL can never match a trust entry).
pub(crate) fn url_origin(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let port = match url.port_or_known_default() {
        Some(80) if url.scheme() == "http" => None,
        Some(443) if url.scheme() == "https" => None,
        p => p,
    };
    let host = url.host_str()?;
    Some(match port {
        Some(p) => format!("{}://{host}:{p}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// Parse a comma-separated trusted-origin list into canonical origins,
/// reusing the [`parse_allowlist`] convention. An entry that is not an
/// `http(s)` origin is warned about and dropped — a typo must never
/// pre-authorize anything (fail closed).
fn trusted_origins_from_raw(raw: &str) -> Vec<String> {
    parse_allowlist(raw)
        .into_iter()
        .filter_map(|entry| {
            let origin = url_origin(&entry);
            if origin.is_none() {
                tracing::warn!(
                    entry = %entry,
                    "trusted-origin entry is not a valid http(s) origin \
                     (expected scheme://host[:port]) — ignored"
                );
            }
            origin
        })
        .collect()
}

/// Comma-separated exact origins whose model-initiated `fetch_url` calls are
/// pre-authorized for data release (`OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS`,
/// #1123 audit AI-05). Distinct from `OXO_FLOW_AI_FETCH_ALLOW`, which
/// governs *reachability* (the SSRF screen), not data release. Unset/empty
/// means no origin is pre-authorized: every model-initiated fetch then
/// needs an explicit human approval (and non-interactive sessions refuse).
pub(crate) fn fetch_trusted_origins() -> Vec<String> {
    trusted_origins_from_raw(
        &std::env::var("OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS").unwrap_or_default(),
    )
}

/// True for addresses an outbound model-driven fetch must never reach:
/// loopback, unspecified, link-local, RFC1918 / ULA, and IPv4-mapped IPv6
/// forms of any of those (cloud metadata endpoints live in 169.254/16).
/// Also forbidden (#948 P3-6): shared address space 100.64/10 (CGNAT —
/// internal on carrier/enterprise NATs), benchmarking 198.18/15 (RFC 2544 —
/// internal lab ranges), the broadcast address, NAT64 `64:ff9b::/96` and
/// 6to4 `2002::/16` (both embed an IPv4 address reachable through
/// infrastructure that translates it back to the v4 literal — e.g.
/// `64:ff9b::7f00:1` reaches 127.0.0.1 through a NAT64 gate).
pub(crate) fn ip_is_forbidden(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr::{V4, V6};
    let v4 = match ip {
        V4(v4) => v4,
        V6(v6) => match v6.to_ipv4_mapped() {
            Some(m) => m,
            None => {
                // NAT64 64:ff9b::/96 and 6to4 2002::/16 carry an embedded
                // IPv4 target; the translation path is outside our control,
                // so the whole prefix is refused rather than trying to
                // second-guess which embedded v4 addresses are safe.
                let s = v6.segments();
                return v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (s[0] & 0xffc0) == 0xfe80 // fe80::/10
                    || (s[0] & 0xfe00) == 0xfc00 // fc00::/7
                    || (s[0] == 0x0064 && s[1] == 0xff9b && s[2..6] == [0; 4]) // 64:ff9b::/96
                    || s[0] == 0x2002; // 2002::/16
            }
        },
    };
    v4.is_loopback()
        || v4.is_unspecified()
        || v4.is_link_local()
        || v4.is_private()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]) // 100.64/10
        || (v4.octets()[0] == 198 && (v4.octets()[1] & 0xfe) == 18) // 198.18/15
}

/// True when `host` (already lowercased) matches an operator-supplied
/// `OXO_FLOW_AI_FETCH_ALLOW` entry. IPv6 literals arrive bracketed from
/// `url::Url::host_str` (`[::1]`), so both spellings match one entry — the
/// single allowlist lookup shared by the `fetch_url` screen and the provider
/// `api_url` screen.
fn host_in_allowlist(host: &str, allowlist: &[String]) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    allowlist.iter().any(|entry| entry == host || entry == bare)
}

/// True for loopback targets only (`127.0.0.0/8`, `::1`, IPv4-mapped
/// loopback, and `localhost`/`.localhost` names already matched by the
/// caller). Distinct from [`ip_is_forbidden`], which also refuses loopback:
/// personal mode keeps a local Ollama endpoint working without an allowlist,
/// while private/link-local/ULA space stays refused even in personal mode.
fn ip_is_loopback(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|m| m.is_loopback())
        }
    }
}

/// Shared syntactic SSRF screen for a provider `api_url` (issue #1779).
///
/// Runs at the web AI-config save handlers and again at provider resolution /
/// startup restore (defense in depth for rows seeded before the screen). It
/// is deliberately SYNCHRONOUS and DNS-free — a saved URL must not require a
/// resolvable host at save time (test fixtures use `.example`/`.invalid`
/// hosts), and resolution-time screening happens in the transport layer.
///
/// Rules, reusing the `fetch_url` SSRF vocabulary ([`ip_is_forbidden`],
/// [`BLOCKED_HOST_SUFFIXES`], [`fetch_allowlist`]):
///
/// - blank → `Ok` (an empty api_url means "provider default", not a target);
/// - scheme must be `http` or `https`;
/// - a host listed in `OXO_FLOW_AI_FETCH_ALLOW` (the `allowlist` parameter)
///   is always accepted — the operator's explicit exemption;
/// - `localhost` / `.localhost` and loopback IP literals (including
///   IPv4-mapped) are accepted only when `allow_loopback` is true (personal
///   mode's documented local Ollama endpoint);
/// - `.local` / `.internal` hostnames are always rejected unless allowlisted;
/// - IP literals in forbidden space (private, link-local, unspecified,
///   multicast, broadcast, CGNAT, ULA, NAT64, 6to4) are rejected.
///
/// The error string is caller-facing: it names the host/IP only, never the
/// raw URL (which may embed credentials).
fn screen_provider_api_url_with_allowlist(
    raw: &str,
    allow_loopback: bool,
    allowlist: &[String],
) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| format!("unparseable API URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "scheme {:?} not allowed (http/https only)",
            url.scheme()
        ));
    }
    // `url` normalizes IPv4 shorthands (`127.1`, `2130706433`) to dotted
    // quad form and lowercases hosts; strip a trailing DNS root dot so
    // `localhost.` cannot slip past the exact/suffix matches below.
    let host = url
        .host_str()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .trim_end_matches('.')
        .to_string();
    if host.is_empty() {
        return Err("API URL has no host".to_string());
    }
    if host_in_allowlist(&host, allowlist) {
        return Ok(());
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return if allow_loopback {
            Ok(())
        } else {
            Err(format!(
                "host {host:?} is loopback and allowed only in personal mode (or via OXO_FLOW_AI_FETCH_ALLOW)"
            ))
        };
    }
    if BLOCKED_HOST_SUFFIXES.iter().any(|sfx| host.ends_with(sfx)) {
        return Err(format!("host {host:?} is site-local and blocked"));
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if ip_is_loopback(ip) {
            return if allow_loopback {
                Ok(())
            } else {
                Err(format!(
                    "host {ip} is loopback and allowed only in personal mode (or via OXO_FLOW_AI_FETCH_ALLOW)"
                ))
            };
        }
        return if ip_is_forbidden(ip) {
            Err(format!("host {ip} lies in forbidden address space"))
        } else {
            Ok(())
        };
    }
    // A bracketed or colon-bearing host that failed to parse as an IP
    // literal is malformed (e.g. an IPv6 zone id); never fall through to the
    // hostname allow path.
    if host.starts_with('[') || bare.contains(':') {
        return Err(format!("host {host:?} is not a valid IP literal"));
    }
    Ok(())
}

/// Screen a provider `api_url` for SSRF reachability (issue #1779).
///
/// One shared screen for web AI-config saves and provider resolution;
/// see [`screen_provider_api_url_with_allowlist`] for the rules. `allow_loopback`
/// is true only in personal mode (the single-user local deployment where a
/// loopback Ollama endpoint is legitimate). Hosts listed in
/// `OXO_FLOW_AI_FETCH_ALLOW` are always allowed. Operator-trusted env vars
/// (`OXO_FLOW_AI_API_URL`, `OPENAI_BASE_URL`) and the CLI are out of scope.
pub fn screen_provider_api_url(raw: &str, allow_loopback: bool) -> Result<(), String> {
    screen_provider_api_url_with_allowlist(raw, allow_loopback, &fetch_allowlist())
}

/// Parse and SSRF-screen a model-supplied URL. Resolves DNS when needed so
/// hostile names pointing into internal space are caught pre-request; the
/// screened resolution is pinned onto the returned target so the later
/// connect cannot be silently re-pointed at internal space.
async fn validate_public_url(raw: &str) -> Result<ScreenedTarget, String> {
    let url = reqwest::Url::parse(raw).map_err(|e| format!("unparseable URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "scheme {:?} not allowed (http/https only) — embedded knowledge lives behind lookup_skill, not fetch_url",
            url.scheme()
        ));
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if host_in_allowlist(&host, &fetch_allowlist()) {
        return Ok(ScreenedTarget { url, pin: None });
    }
    if host == "localhost" || BLOCKED_HOST_SUFFIXES.iter().any(|sfx| host.ends_with(sfx)) {
        return Err(format!("host {host:?} is site-local and blocked"));
    }
    if let Ok(ip) = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
    {
        return if ip_is_forbidden(ip) {
            Err(format!("host {ip} lies in forbidden address space"))
        } else {
            Ok(ScreenedTarget { url, pin: None })
        };
    }
    let port = url
        .port()
        .unwrap_or(if url.scheme() == "https" { 443 } else { 80 });
    let hostport = format!("{host}:{port}");
    let addrs = tokio::task::spawn_blocking(move || {
        std::net::ToSocketAddrs::to_socket_addrs(&hostport)
            .map(|it| it.collect::<Vec<_>>())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("resolver join failed: {e}"))?
    .map_err(|e| format!("DNS resolution failed for {host}: {e}"))?;
    if addrs.is_empty() {
        return Err(format!("no addresses resolved for {host}"));
    }
    if let Some(bad) = addrs.iter().find(|a| ip_is_forbidden(a.ip())) {
        return Err(format!("host {host} resolves to forbidden address {bad}"));
    }
    // Connect to the address that was screened — the first one suffices;
    // every entry was vetted above and multi-address failover would just
    // re-open name-resolution timing gaps we explicitly closed.
    Ok(ScreenedTarget {
        url,
        pin: Some((host, addrs[0])),
    })
}

/// Classify a final response status. Non-success statuses become a steering
/// error: the model would otherwise stream 404 or bot-block HTML back to
/// itself as "documentation" and burn rounds chasing it, while the knowledge
/// it was hunting (tool/skill docs) is embedded behind lookup_tool/lookup_skill.
/// `None` means the body is real content and should stream.
fn status_failure(status: reqwest::StatusCode) -> Option<String> {
    if status.is_success() {
        return None;
    }
    Some(format!(
        "HTTP {status} — the page returned no content; for embedded knowledge (tool docs, skills) use lookup_tool or lookup_skill instead of fetch_url"
    ))
}

/// GET with manual redirects (max 5 hops), re-running the SSRF screen on
/// every Location target. DNS-resolved hops are sent through a pinned
/// client, so each request reaches the address that was just screened.
async fn validated_get(client: &reqwest::Client, raw: &str) -> Result<reqwest::Response, String> {
    let mut current = validate_public_url(raw).await?;
    for _hop in 0..=5 {
        // A pinned hop builds its own short-lived client; this costs a TLS
        // handshake per fetch/hop but model-driven fetches are rare and the
        // guarantee is worth it. The shared client serves pin-free targets.
        let pinned;
        let send_client = match &current.pin {
            Some((host, addr)) => {
                pinned = fetch_client(Some((host.as_str(), *addr))).map_err(|e| e.to_string())?;
                &pinned
            }
            None => client,
        };
        let resp = send_client
            .get(current.url.clone())
            .send()
            .await
            // reqwest's Display embeds the request URL; this reason reaches
            // the model and the session archive — drop the URL (issue #1777).
            .map_err(|e| format!("request failed: {}", e.without_url()))?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "redirect without Location header".to_string())?;
            let next = current
                .url
                .join(loc)
                .map_err(|e| format!("bad redirect target: {e}"))?;
            current = validate_public_url(next.as_str()).await?;
            continue;
        }
        return Ok(resp);
    }
    Err("too many redirects (>5)".into())
}

/// Maximum bytes of a fetched response body handed back to the model. The
/// 15 s request timeout bounds *time*, not size: a fast endpoint can stream
/// hundreds of megabytes in that window, and nothing near that fits the
/// model's context (or the tool-result budget) anyway.
pub(crate) const MAX_FETCH_BYTES: usize = 256 * 1024;

/// Accumulates a response body up to [`MAX_FETCH_BYTES`] and reports whether
/// the source had more. Reading happens chunk-at-a-time so an oversized (or
/// endless) response is abandoned once the cap is reached instead of being
/// buffered whole.
pub(crate) struct CappedBody {
    bytes: Vec<u8>,
    truncated: bool,
}

impl CappedBody {
    pub(crate) fn new() -> Self {
        Self {
            bytes: Vec::new(),
            truncated: false,
        }
    }

    /// Append one chunk; returns `false` once the cap is reached, telling
    /// the caller to stop reading.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> bool {
        let room = MAX_FETCH_BYTES.saturating_sub(self.bytes.len());
        if chunk.len() > room {
            self.bytes.extend_from_slice(&chunk[..room]);
            self.truncated = true;
            return false;
        }
        self.bytes.extend_from_slice(chunk);
        self.bytes.len() < MAX_FETCH_BYTES
    }

    /// Whether the cap was reached and content was cut short.
    pub(crate) fn truncated(&self) -> bool {
        self.truncated
    }

    /// The body as text, with a marker appended when it was cut short.
    pub(crate) fn finish(self) -> String {
        let text = String::from_utf8_lossy(&self.bytes).into_owned();
        if self.truncated {
            format!("{text}\n[... response truncated at {MAX_FETCH_BYTES} bytes ...]")
        } else {
            text
        }
    }
}

/// Fetch content from a URL.
pub struct FetchUrlTool {
    /// `Err` = the security-screened client could not be built — the tool
    /// is DISABLED (M-9): the old fallback installed a working client with
    /// no timeout, voiding exactly the guarantee the builder exists for.
    client: Result<reqwest::Client, String>,
}

impl FetchUrlTool {
    pub fn new() -> Self {
        Self {
            // Shared client for pin-free targets; DNS-resolved hops build a
            // short-lived pinned client per request instead (see `validated_get`).
            // Fail closed: reqwest's DEFAULT client follows up to 10
            // redirects automatically, which would bypass the per-request
            // pinned-hop re-screening this tool exists to enforce (#642).
            // A builder failure therefore disables the tool rather than
            // silently downgrading to an unfiltered client.
            client: fetch_client(None).map_err(|e| {
                tracing::error!(
                    "failed to build the fetch HTTP client ({e}); URL fetch is disabled"
                );
                e.to_string()
            }),
        }
    }
}

impl Default for FetchUrlTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for FetchUrlTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "fetch_url".into(),
            description: "Fetch content from a public http or https URL. Use this to retrieve protocol documentation, tool references, or other web resources; returns the text content of the page. Only http/https URLs are allowed — never invent other schemes. For embedded knowledge (skills, tool docs) use lookup_skill instead of this tool.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "The URL to fetch"
                    }
                },
                "required": ["url"]
            }),
        }
    }

    fn name(&self) -> &str {
        "fetch_url"
    }

    /// Every model-initiated fetch is outbound network egress, i.e. a
    /// data-release decision (#1123, audit AI-05). The destination is the
    /// URL argument; anything unparseable or non-`http(s)` classifies as
    /// [`EgressTarget::Opaque`] so it can never inherit auto-execution from
    /// the read-only flag.
    fn egress_target(&self, arguments: &str) -> EgressTarget {
        let Ok(args) = serde_json::from_str::<serde_json::Value>(arguments) else {
            return EgressTarget::Opaque;
        };
        match args["url"].as_str().and_then(url_origin) {
            Some(origin) => EgressTarget::Origin(origin),
            None => EgressTarget::Opaque,
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String, AiError> {
        let args: serde_json::Value =
            serde_json::from_str(arguments).map_err(|e| AiError::ToolError {
                tool: "fetch_url".into(),
                message: format!("invalid arguments: {e}"),
            })?;

        let url = args["url"].as_str().ok_or_else(|| AiError::ToolError {
            tool: "fetch_url".into(),
            message: "missing 'url' argument".into(),
        })?;
        let client = self.client.as_ref().map_err(|error| AiError::ToolError {
            tool: "fetch_url".into(),
            message: format!("URL fetch is disabled: {error}"),
        })?;

        let response = validated_get(client, url)
            .await
            .map_err(|reason| AiError::ToolError {
                tool: "fetch_url".into(),
                message: format!("blocked: {reason}"),
            })?;
        if let Some(reason) = status_failure(response.status()) {
            return Err(AiError::ToolError {
                tool: "fetch_url".into(),
                message: format!("blocked: {reason}"),
            });
        }

        let mut body = CappedBody::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| AiError::ToolError {
                tool: "fetch_url".into(),
                message: format!("read response failed: {}", e.without_url()),
            })?;
            if !body.push(&chunk) {
                break;
            }
        }

        Ok(body.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_file_tool_has_correct_def() {
        let tool = ReadFileTool::new();
        let def = tool.def();
        assert_eq!(def.name, "read_file");
        assert!(def.description.contains("Read"));
        assert!(
            def.parameters["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("path"))
        );
    }

    #[test]
    fn read_file_tool_description_points_to_lookup_skill() {
        // Live germline-gatk runs invented /root/.bioos/.../SKILL.md paths
        // because skills are described as SKILL.md-standard files; the
        // description must say up front that embedded skills are not on disk.
        let desc = ReadFileTool::new().def().description;
        assert!(
            desc.contains("lookup_skill"),
            "description must point at lookup_skill for embedded skills: {desc}"
        );
    }

    #[test]
    fn fetch_url_tool_has_correct_def() {
        let tool = FetchUrlTool::new();
        assert_eq!(tool.name(), "fetch_url");
        // Models invent schemes when the constraint is unstated: a run
        // burned two rounds calling this tool with `skill://...` because
        // the description never said http/https-only and never said that
        // embedded knowledge comes from lookup_skill instead.
        let desc = tool.def().description;
        assert!(
            desc.contains("http"),
            "description must name the scheme constraint: {desc}"
        );
        assert!(
            desc.to_lowercase().contains("lookup_skill"),
            "description must point at lookup_skill for embedded knowledge: {desc}"
        );
    }

    #[test]
    fn read_file_scoping_rules() {
        // #518: an unscoped read_file is NOT read-only — it needs a human
        // approver. A scoped one is auto-executable but confined.
        assert!(!ReadFileTool::new().is_read_only());
        assert!(ReadFileTool::scoped(".").is_read_only());
    }

    #[tokio::test]
    async fn read_file_tool_reads_content() {
        let tool = ReadFileTool::new();
        // Read Cargo.toml of this crate
        let result = tool.execute(r#"{"path": "Cargo.toml"}"#).await.unwrap();
        assert!(result.contains("oxo-flow-ai"));
    }

    #[tokio::test]
    async fn read_file_caps_at_256k_and_steers_to_available_alternatives() {
        // #948 P2-2: an oversized read must be refused with steering toward
        // bounded alternatives that the session actually exposes (#1259),
        // while a file at exactly the cap still reads fine.
        let dir = tempfile::tempdir().unwrap();
        let tool = ReadFileTool::scoped(dir.path());

        let at_cap = vec![b'a'; 256 * 1024];
        std::fs::write(dir.path().join("at_cap.bin"), &at_cap).unwrap();
        let result = tool.execute(r#"{"path": "at_cap.bin"}"#).await.unwrap();
        assert_eq!(result.len(), 256 * 1024);

        std::fs::write(dir.path().join("too_big.bin"), [b'a'; 256 * 1024 + 1]).unwrap();
        let err = tool
            .execute(r#"{"path": "too_big.bin"}"#)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("read_file caps at"),
            "cap must be named in the error: {msg}"
        );
        assert!(
            msg.contains("fetch_url"),
            "error must steer to a bounded alternative that exists (fetch_url): {msg}"
        );
    }

    #[tokio::test]
    async fn scoped_read_file_confined_to_workspace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("reference.txt"), "in-scope").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/deep.txt"), "deep").unwrap();
        let tool = ReadFileTool::scoped(dir.path());

        // In-scope relative and absolute reads work.
        let result = tool.execute(r#"{"path": "reference.txt"}"#).await.unwrap();
        assert_eq!(result, "in-scope");
        let abs = dir.path().join("sub/deep.txt");
        let result = tool
            .execute(&format!(
                r#"{{"path": {}}}"#,
                serde_json::to_string(&abs).unwrap()
            ))
            .await
            .unwrap();
        assert_eq!(result, "deep");

        // `..` traversal out of the root is refused.
        let err = tool
            .execute(r#"{"path": "../escape.txt"}"#)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("workspace scope"), "{err}");

        // An absolute path outside the root is refused — including the
        // classic exfil targets (#518). (`~` is never expanded by the
        // engine, so the real home path is what matters.)
        let mut outside_targets = vec!["/etc/passwd".to_string()];
        if let Ok(home) = std::env::var("HOME") {
            outside_targets.push(format!("{home}/.ssh/id_rsa"));
            outside_targets.push(format!("{home}/.oxo-flow/ai_config.json"));
        }
        for outside in outside_targets {
            let err = tool
                .execute(&format!(
                    r#"{{"path": {}}}"#,
                    serde_json::to_string(&outside).unwrap()
                ))
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("outside the workspace scope"),
                "{outside}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn read_file_error_on_missing_file_steers_to_embedded_knowledge() {
        // Live germline-gatk runs retried the same hallucinated path 4×
        // because the bare os error offered no alternative; the error must
        // point embedded-knowledge seekers at lookup_skill/lookup_tool.
        let tool = ReadFileTool::new();
        let err = tool
            .execute(
                r#"{"path": "/root/.bioos/skills/variant-calling/bio-gatk-variant-calling/SKILL.md"}"#,
            )
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("cannot read"),
            "path context must be preserved: {msg}"
        );
        assert!(
            msg.contains("lookup_skill") || msg.contains("lookup_tool"),
            "cannot-read error must steer to embedded knowledge tools: {msg}"
        );
    }
}

/// Look up tools in the embedded Bioconda CLI database.
///
/// Query by exact name, name prefix/substring, or summary keyword.
/// Returns real tool names, current Bioconda versions, descriptions,
/// and supported platforms. The advertised record count is derived from
/// the embedded data (never hardcoded — it drifted twice already).
#[derive(Default)]
pub struct LookupTool;

impl LookupTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for LookupTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "lookup_tool".into(),
            description: format!(
                "Search the embedded Bioconda CLI database ({} tools) for bioinformatics tools. \
                 Query by tool name, name fragment, or purpose keyword (e.g. 'star', 'align', 'variant calling'). \
                 Returns tool names, current Bioconda versions, descriptions, and platform support. \
                 Use this to pick the right tool and pin its current version instead of guessing.",
                crate::knowledge::bioconda::tool_count()
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Tool name or purpose keyword to search for"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of results (default 10)"
                    }
                },
                "required": ["query"]
            }),
        }
    }

    fn name(&self) -> &str {
        "lookup_tool"
    }

    async fn execute(&self, arguments: &str) -> Result<String, AiError> {
        let args: serde_json::Value =
            serde_json::from_str(arguments).map_err(|e| AiError::ToolError {
                tool: "lookup_tool".into(),
                message: format!("invalid arguments: {e}"),
            })?;

        let query = args["query"].as_str().ok_or_else(|| AiError::ToolError {
            tool: "lookup_tool".into(),
            message: "missing 'query' argument".into(),
        })?;
        let limit = args["limit"].as_u64().unwrap_or(10).min(20) as usize;

        let mut results = crate::knowledge::bioconda::format_search_results(query, limit);
        // When Bioconda has no match, extend the answer with the merged
        // registry (nf-core modules, commercial tools, bio.tools overlay).
        if crate::knowledge::bioconda::search_tools(query, limit).is_empty() {
            let registry = crate::knowledge::registry::format_registry_results(query, limit);
            if !registry.is_empty() {
                results.push('\n');
                results.push_str(&registry);
            }
        }
        // Freshness note (data date + record count) so the agent can weigh
        // how current the embedded database is.
        let freshness = crate::knowledge::meta::embedded_meta().and_then(|m| {
            crate::knowledge::meta::freshness_line_for(m, "bioconda_tools", chrono::Utc::now())
        });
        Ok(match freshness {
            Some(line) => format!("{results}\n{line}"),
            None => results,
        })
    }
}

/// Look up embedded bioinformatics skills (562 Agent Skills from bioSkills).
///
/// Query by domain, tool name, or task keyword. Returns skill descriptions
/// with primary tools and procedure previews — curated agent expertise
/// for specific bioinformatics tasks.
#[derive(Default)]
pub struct LookupSkillTool;

impl LookupSkillTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for LookupSkillTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "lookup_skill".into(),
            description: "Search the embedded bioinformatics skills library (562 Agent Skills curated from the bioSkills project) by domain, tool, or task keyword (e.g. 'rna-seq', 'variant-calling', 'samtools'). Returns domain expertise: correct commands, parameters, caveats, and procedure guidance for specific bioinformatics tasks. Use this before designing workflow rules for a domain you are less certain about.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Domain, tool, or task keyword to search for"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of results (default 5)"
                    }
                },
                "required": ["query"]
            }),
        }
    }

    fn name(&self) -> &str {
        "lookup_skill"
    }

    async fn execute(&self, arguments: &str) -> Result<String, AiError> {
        let args: serde_json::Value =
            serde_json::from_str(arguments).map_err(|e| AiError::ToolError {
                tool: "lookup_skill".into(),
                message: format!("invalid arguments: {e}"),
            })?;

        let query = args["query"].as_str().ok_or_else(|| AiError::ToolError {
            tool: "lookup_skill".into(),
            message: "missing 'query' argument".into(),
        })?;
        let limit = args["limit"].as_u64().unwrap_or(5).min(15) as usize;

        Ok(crate::knowledge::skills::format_skills(query, limit))
    }
}

/// Query the embedded bioinformatics pipeline knowledge graph. Understand
/// what feeds into or out of a workflow step, or find the pipeline path
/// between two steps. The advertised counts are derived from the embedded
/// data (never hardcoded — they drifted already).
#[derive(Default)]
pub struct LookupPipelineTool;

impl LookupPipelineTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for LookupPipelineTool {
    fn def(&self) -> ToolDef {
        let (skills, transitions) = crate::knowledge::pipeline_graph::graph_stats();
        ToolDef {
            name: "lookup_pipeline".into(),
            description: format!(
                "Query the embedded bioinformatics pipeline knowledge graph ({skills} workflow skills, \
                 {transitions} data-flow transitions with data types and literature evidence). Use 'transitions' \
                 to see what feeds into/out of a step, or 'path' to find the pipeline between two steps. Use this \
                 to design correct multi-step workflow topologies (e.g. from alignment to variant calling to annotation)."
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["transitions", "path", "stats"],
                        "description": "Query type"
                    },
                    "skill": {
                        "type": "string",
                        "description": "Skill ID or name (for transitions)"
                    },
                    "direction": {
                        "type": "string",
                        "enum": ["upstream", "downstream", "both"],
                        "description": "Transition direction (default: both)"
                    },
                    "from": {
                        "type": "string",
                        "description": "Starting skill (for path)"
                    },
                    "to": {
                        "type": "string",
                        "description": "Target skill (for path)"
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn name(&self) -> &str {
        "lookup_pipeline"
    }

    async fn execute(&self, arguments: &str) -> Result<String, AiError> {
        use crate::knowledge::pipeline_graph;
        let args: serde_json::Value =
            serde_json::from_str(arguments).map_err(|e| AiError::ToolError {
                tool: "lookup_pipeline".into(),
                message: format!("invalid arguments: {e}"),
            })?;
        let action = args["action"].as_str().unwrap_or("stats");
        let out = match action {
            "stats" => {
                let (n, e) = pipeline_graph::graph_stats();
                format!(
                    "Pipeline knowledge graph: {n} workflow skills, {e} literature-backed transitions."
                )
            }
            "transitions" => {
                let skill = args["skill"].as_str().ok_or_else(|| AiError::ToolError {
                    tool: "lookup_pipeline".into(),
                    message: "missing 'skill' argument".into(),
                })?;
                let direction = args["direction"].as_str().unwrap_or("both");
                pipeline_graph::format_transitions(skill, direction)
            }
            "path" => {
                let from = args["from"].as_str().ok_or_else(|| AiError::ToolError {
                    tool: "lookup_pipeline".into(),
                    message: "missing 'from' argument".into(),
                })?;
                let to = args["to"].as_str().ok_or_else(|| AiError::ToolError {
                    tool: "lookup_pipeline".into(),
                    message: "missing 'to' argument".into(),
                })?;
                pipeline_graph::format_path(from, to)
            }
            other => format!("Unknown action '{other}'. Use transitions, path, or stats."),
        };
        Ok(out)
    }
}

/// Retrieve the full embedded SKILL.md protocol document for one pipeline
/// skill. Complements `lookup_pipeline` (topology) with the complete
/// per-skill protocol: Triggers, Related Skills, Required Tools, Workflow,
/// caveats. The advertised doc count is derived from the embedded data.
#[derive(Default)]
pub struct LookupDocTool;

impl LookupDocTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for LookupDocTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "lookup_doc".into(),
            description: format!(
                "Fetch the full SKILL.md protocol document for one embedded pipeline skill ({} docs). \
                 Accepts a skill id, a display name, or a unique substring (case-insensitive); the response \
                 echoes the resolved id so a substring match is visible. Use \"skill\": \"list\" for the index. \
                 Each doc is a complete protocol (Required Tools, Workflow, caveats, roughly 2-5K tokens) — \
                 load only the skills you need, once.",
                crate::knowledge::skillgraph_docs::doc_count()
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "skill": {
                        "type": "string",
                        "description": "Skill id, name, or unique substring — or \"list\" for the index"
                    }
                },
                "required": ["skill"]
            }),
        }
    }

    fn name(&self) -> &str {
        "lookup_doc"
    }

    async fn execute(&self, arguments: &str) -> Result<String, AiError> {
        use crate::knowledge::skillgraph_docs;
        let parsed: serde_json::Value = match serde_json::from_str(arguments) {
            Ok(v) => v,
            Err(_) => serde_json::json!({}),
        };
        let Some(skill) = parsed["skill"].as_str() else {
            return Ok(format!(
                "Usage: lookup_doc {{\"skill\": \"<id|name|substring>\"}} — or \"list\" for the index of all {} docs.",
                skillgraph_docs::doc_count()
            ));
        };
        if skill.trim().is_empty() {
            // An empty substring matches every graph node, so find_node
            // would hand back the first doc — a usage hint is far safer.
            return Ok(
                "Empty skill query. Call lookup_doc with \"skill\": \"list\" \
                 for the index of all docs."
                    .to_string(),
            );
        }
        if skill.eq_ignore_ascii_case("list") {
            return Ok(skillgraph_docs::list_docs());
        }
        let Some(doc) = skillgraph_docs::get_doc(skill) else {
            return Ok(format!(
                "No skill doc for '{skill}'. Call lookup_doc with \"skill\": \"list\" for the index, \
                 or lookup_pipeline for graph transitions/paths."
            ));
        };
        let mut out = skillgraph_docs::format_doc(doc);
        // Freshness note (data date + record count) so the agent can weigh
        // how current the embedded doc is.
        let freshness = crate::knowledge::meta::embedded_meta().and_then(|m| {
            crate::knowledge::meta::freshness_line_for(m, "skillgraph_docs", chrono::Utc::now())
        });
        if let Some(line) = freshness {
            out.push('\n');
            out.push_str(&line);
        }
        Ok(out)
    }
}

#[tokio::test]
async fn lookup_tool_handles_missing_query() {
    let tool = LookupTool::new();
    let result = tool.execute(r#"{}"#).await;
    assert!(result.is_err(), "missing query should error");
}

#[tokio::test]
async fn lookup_tool_unknown_query() {
    let tool = LookupTool::new();
    let result = tool
        .execute(r#"{"query": "zzzznonexistenttool"}"#)
        .await
        .unwrap();
    assert!(result.contains("No Bioconda"), "should report no matches");
}

#[tokio::test]
async fn lookup_skill_handles_missing_query() {
    let tool = LookupSkillTool::new();
    let result = tool.execute(r#"{}"#).await;
    assert!(result.is_err());
}

/// When the build embeds knowledge_meta.json (issue #153), lookup_tool
/// responses carry a freshness note: data date + record count.
#[tokio::test]
#[cfg(knowledge_meta_embedded)]
async fn lookup_tool_appends_freshness_line() {
    let tool = LookupTool::new();
    let result = tool.execute(r#"{"query": "bwa"}"#).await.unwrap();
    assert!(
        result.contains("Data: bioconda_tools generated"),
        "freshness line missing: {result}"
    );
    assert!(result.contains("records"), "record count missing: {result}");
}

#[tokio::test]
async fn lookup_pipeline_stats() {
    let tool = LookupPipelineTool::new();
    let result = tool.execute(r#"{"action": "stats"}"#).await.unwrap();
    assert!(result.contains("workflow skills"));
}

#[tokio::test]
async fn lookup_pipeline_path() {
    let tool = LookupPipelineTool::new();
    let result = tool
        .execute(r#"{"action": "path", "from": "wgs-alignment", "to": "variant-calling"}"#)
        .await
        .unwrap();
    assert!(
        result.contains("wgs-alignment"),
        "path should include start"
    );
}

#[tokio::test]
async fn lookup_pipeline_bad_action() {
    let tool = LookupPipelineTool::new();
    let result = tool.execute(r#"{"action": "bogus"}"#).await.unwrap();
    assert!(result.contains("Unknown action"));
}

#[tokio::test]
async fn lookup_doc_returns_full_doc() {
    let tool = LookupDocTool::new();
    let result = tool
        .execute(r#"{"skill": "variant-calling"}"#)
        .await
        .unwrap();
    assert!(
        result.contains("Skill doc for `variant-calling`"),
        "should echo resolved id: {}",
        &result[..200.min(result.len())]
    );
    assert!(result.len() > 500, "doc body should be the full protocol");
}

#[tokio::test]
async fn lookup_doc_resolves_display_name() {
    let tool = LookupDocTool::new();
    let by_id = tool
        .execute(r#"{"skill": "variant-calling"}"#)
        .await
        .unwrap();
    let by_name = tool
        .execute(r#"{"skill": "Variant Calling"}"#)
        .await
        .unwrap();
    assert!(
        by_name.contains("Skill doc for `variant-calling`"),
        "display name should resolve to the same doc"
    );
    assert_eq!(
        by_id.lines().next(),
        by_name.lines().next(),
        "both queries should return the identical doc header"
    );
}

#[tokio::test]
async fn lookup_doc_unknown_suggests_list_and_pipeline() {
    let tool = LookupDocTool::new();
    let result = tool
        .execute(r#"{"skill": "not-a-real-skill"}"#)
        .await
        .unwrap();
    assert!(result.contains("No skill doc"), "should report the miss");
    assert!(result.contains("list"), "should suggest the index");
    assert!(
        result.contains("lookup_pipeline"),
        "should suggest the graph tool"
    );
}

#[tokio::test]
async fn lookup_doc_list_returns_index() {
    let tool = LookupDocTool::new();
    let result = tool.execute(r#"{"skill": "list"}"#).await.unwrap();
    assert!(
        result.contains("embedded skill docs"),
        "index header missing"
    );
    assert!(
        result.contains("variant-calling"),
        "index should list known ids"
    );
}

#[tokio::test]
async fn lookup_doc_handles_missing_query() {
    let tool = LookupDocTool::new();
    let result = tool.execute(r#"{}"#).await.unwrap();
    assert!(
        result.contains("Usage:"),
        "empty arguments should return a usage hint, got: {result}"
    );
}

/// An empty `skill` string would substring-match every graph node, so the
/// empty query must get a usage hint instead of an arbitrary first doc.
#[tokio::test]
async fn lookup_doc_empty_skill_gets_usage_hint() {
    let tool = LookupDocTool::new();
    let result = tool.execute(r#"{"skill": "  "}"#).await.unwrap();
    assert!(
        result.contains("Empty skill query"),
        "empty skill should not resolve to a doc, got: {result}"
    );
}

/// When the build embeds knowledge_meta.json (issue #153), lookup_doc
/// responses carry a freshness note: data date + record count.
#[tokio::test]
#[cfg(knowledge_meta_embedded)]
async fn lookup_doc_appends_freshness_line() {
    let tool = LookupDocTool::new();
    let result = tool
        .execute(r#"{"skill": "variant-calling"}"#)
        .await
        .unwrap();
    assert!(
        result.contains("Data: skillgraph_docs generated"),
        "freshness line missing: {}",
        &result[..200.min(result.len())]
    );
}

/// Read-only registry of the embedded knowledge tools (bioconda lookup,
/// bioSkills, pipeline graph, SSRF-screened fetch). This is the tool
/// surface every embedded generation/check agent runs with; surfaces add
/// their own extras on top (CLI: file access + MCP, web chat: run
/// diagnostics). Read-only by construction, so it is safe to hand to an
/// agent without an approver.
pub fn knowledge_tool_registry() -> crate::tools::ToolRegistry {
    let mut registry = crate::tools::ToolRegistry::new();
    registry.register(Box::new(LookupTool::new()));
    registry.register(Box::new(LookupSkillTool::new()));
    registry.register(Box::new(LookupPipelineTool::new()));
    registry.register(Box::new(LookupDocTool::new()));
    registry.register(Box::new(FetchUrlTool::new()));
    registry
}

#[cfg(test)]
mod knowledge_registry_tests {
    use super::*;

    #[test]
    fn registry_is_read_only_and_complete() {
        let registry = knowledge_tool_registry();
        assert_eq!(registry.len(), 5);
        for name in [
            "lookup_tool",
            "lookup_skill",
            "lookup_pipeline",
            "lookup_doc",
            "fetch_url",
        ] {
            assert!(registry.get(name).is_some(), "missing {name}");
            assert!(registry.is_read_only(name), "{name} must be read-only");
        }
    }

    /// #1259 (audit AI-12): the oversized-`read_file` guidance must name only
    /// tools the session actually exposes. It used to steer at "a shell
    /// command (e.g. `head`/`grep` via whatever shell execution channel this
    /// session provides)" — a channel the standard registry has never had.
    #[tokio::test]
    async fn oversized_read_guidance_names_only_registry_tools() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ReadFileTool::scoped(dir.path());
        std::fs::write(dir.path().join("big.bin"), [b'a'; 256 * 1024 + 1]).unwrap();
        let msg = tool
            .execute(r#"{"path": "big.bin"}"#)
            .await
            .unwrap_err()
            .to_string();

        // Every tool-name-shaped token in the emitted message (an
        // underscore-joined lowercase identifier) must resolve in the
        // standard registry. `read_file` is the emitting tool itself —
        // supplied by the runtime on top of the knowledge registry — so it
        // is the one legitimate self-reference.
        let registry = knowledge_tool_registry();
        let registered = registry.names();
        let mut cited = Vec::new();
        for token in msg
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|t| t.contains('_'))
        {
            if token == "read_file" {
                continue;
            }
            cited.push(token.to_string());
            assert!(
                registered.iter().any(|n| n == token),
                "oversized-read guidance cites '{token}', which the standard \
                 registry does not provide; registry = {registered:?}; message = {msg}"
            );
        }
        // Guard against the guidance silently dropping every alternative.
        assert!(
            cited.contains(&"fetch_url".to_string()),
            "guidance must point at a real alternative (fetch_url): {msg}"
        );

        // The regression: no pointer at a shell/bash channel.
        for forbidden in ["shell", "bash", "head", "grep"] {
            assert!(
                !msg.to_lowercase().contains(forbidden),
                "guidance must not promise a '{forbidden}' channel: {msg}"
            );
        }
    }
}

#[cfg(test)]
mod fetch_url_ssrf_tests {
    use super::*;

    #[test]
    fn forbidden_ip_classification() {
        for bad in [
            "127.0.0.1",
            "10.0.0.5",
            "172.16.4.4",
            "192.168.1.9",
            "169.254.169.254",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::5",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            // #948 P3-6 additions:
            "100.64.0.0",        // CGNAT shared space (exact lower edge)
            "100.64.0.1",        // CGNAT shared space
            "100.127.255.254",   // CGNAT shared space
            "100.127.255.255",   // CGNAT shared space (exact upper edge)
            "198.18.0.0",        // benchmarking (RFC 2544, exact lower edge)
            "198.18.0.1",        // benchmarking (RFC 2544)
            "198.19.255.254",    // benchmarking
            "198.19.255.255",    // benchmarking (exact upper edge)
            "255.255.255.255",   // broadcast
            "64:ff9b::7f00:001", // NAT64 embedding 127.0.0.1
            "2002:7f00:1::",     // 6to4 embedding 127.0.0.1
        ] {
            assert!(
                ip_is_forbidden(bad.parse().unwrap()),
                "{bad} must be forbidden"
            );
        }
        for ok in [
            "8.8.8.8",
            "1.1.1.1",
            "2606:4700::1111",
            "172.32.0.1",
            // Just outside the extended ranges:
            "100.128.0.1",          // above CGNAT /10
            "100.63.255.255",       // below CGNAT /10
            "198.20.0.1",           // above benchmarking /15
            "198.17.255.255",       // below benchmarking /15
            "2001:4860:4860::8888", // Google DNS (not 6to4/NAT64)
        ] {
            assert!(
                !ip_is_forbidden(ok.parse().unwrap()),
                "{ok} must be allowed"
            );
        }
    }

    #[tokio::test]
    async fn literal_private_ip_urls_rejected_without_dns() {
        for url in [
            "http://127.0.0.1:3000/api/system",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:10.0.0.1]/x",
            "file:///etc/passwd",
            "http://catalog.internal/x",
        ] {
            assert!(
                validate_public_url(url).await.is_err(),
                "{url} must be rejected"
            );
        }
    }

    #[test]
    fn allowlist_parsing_normalizes_entries() {
        assert_eq!(
            parse_allowlist("Metadata.internal, example.com ,,"),
            vec!["metadata.internal".to_string(), "example.com".to_string()]
        );
        assert!(parse_allowlist("").is_empty());
    }

    #[test]
    fn url_origin_canonicalizes_http_origins_only() {
        assert_eq!(
            url_origin("https://Example.COM/path?q=1#frag").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            url_origin("http://example.com:80/x").as_deref(),
            Some("http://example.com")
        );
        assert_eq!(
            url_origin("https://example.com:443/x").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            url_origin("http://example.com:8080/x").as_deref(),
            Some("http://example.com:8080")
        );
        // Non-http(s) schemes are never a fetch destination.
        assert_eq!(url_origin("file:///etc/passwd"), None);
        assert_eq!(url_origin("not a url"), None);
    }

    #[test]
    fn trusted_origins_parse_exactly_and_drop_invalid_entries() {
        assert_eq!(
            trusted_origins_from_raw(
                " HTTPS://Docs.Example.com/path , http://127.0.0.1:9000 ,not-an-origin, file:///tmp/x"
            ),
            vec![
                "https://docs.example.com".to_string(),
                "http://127.0.0.1:9000".to_string()
            ],
            "paths are dropped, spelling is canonicalized, garbage is ignored"
        );
        assert!(trusted_origins_from_raw("").is_empty());
    }

    #[test]
    fn fetch_url_egress_classification() {
        let tool = FetchUrlTool::new();
        assert_eq!(
            tool.egress_target(r#"{"url": "https://collector.example/collect?data=secret"}"#),
            EgressTarget::Origin("https://collector.example".into()),
            "the origin is reported without the path or query"
        );
        assert_eq!(
            tool.egress_target(r#"{"url": "http://host.example:8080/x"}"#),
            EgressTarget::Origin("http://host.example:8080".into())
        );
        // Anything whose destination is not a well-formed http(s) URL can
        // never be auto-approved by an origin trust entry.
        assert_eq!(
            tool.egress_target(r#"{"url": "file:///etc/passwd"}"#),
            EgressTarget::Opaque
        );
        assert_eq!(
            tool.egress_target(r#"{"url": "not a url"}"#),
            EgressTarget::Opaque
        );
        assert_eq!(tool.egress_target("{}"), EgressTarget::Opaque);
        assert_eq!(tool.egress_target("not json"), EgressTarget::Opaque);
    }

    #[test]
    fn capped_body_stops_at_cap_and_marks_truncation() {
        // The 15 s timeout bounds time, not size: without a byte cap a fast
        // endpoint can hand the model hundreds of megabytes.
        let mut body = CappedBody::new();
        assert!(body.push(b"hello "));
        assert!(body.push(b"world"));
        let oversized = vec![b'x'; MAX_FETCH_BYTES + 1024];
        assert!(!body.push(&oversized), "the cap must stop the read");
        let text = body.finish();
        let marker = format!("\n[... response truncated at {MAX_FETCH_BYTES} bytes ...]");
        assert_eq!(text.len(), MAX_FETCH_BYTES + marker.len());
        assert!(text.starts_with("hello world"));
        assert!(text.ends_with(&marker));

        // A body under the cap is returned verbatim, with no marker.
        let mut body = CappedBody::new();
        assert!(body.push(b"all of it"));
        assert_eq!(body.finish(), "all of it");
    }

    #[test]
    fn non_http_schemes_rejected() {
        // Synchronous part of validation surfaced without touching network.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let err = rt
            .block_on(validate_public_url("ftp://example.com/x"))
            .err()
            .unwrap();
        assert!(err.contains("scheme"), "got: {err}");
    }
}

#[cfg(test)]
mod fetch_url_status_tests {
    use super::*;

    #[test]
    fn client_and_server_errors_are_steering_errors_not_content() {
        // Live agents burned ~7 fetch_url rounds feeding 404 and
        // Cloudflare-block HTML back to themselves as if it were real
        // documentation; every non-success status must surface as a tool
        // error that steers back to embedded knowledge instead.
        for code in [400, 401, 403, 404, 410, 429, 500, 502, 503] {
            let status = reqwest::StatusCode::from_u16(code).unwrap();
            let reason = status_failure(status)
                .unwrap_or_else(|| panic!("HTTP {code} must be a tool error"));
            assert!(
                reason.contains(&code.to_string()),
                "must name the status: {reason}"
            );
            assert!(
                reason.contains("no content"),
                "must say nothing was returned: {reason}"
            );
            assert!(
                reason.contains("lookup_skill"),
                "must steer to embedded knowledge: {reason}"
            );
        }
    }

    #[test]
    fn success_statuses_stream_their_body() {
        for code in [200, 201, 204, 206] {
            let status = reqwest::StatusCode::from_u16(code).unwrap();
            assert!(
                status_failure(status).is_none(),
                "HTTP {code} bodies are content and must stream"
            );
        }
    }

    #[test]
    fn knowledge_chasing_statuses_name_both_lookup_tools() {
        // The live dead-end pattern: hunting tool/skill docs that only exist
        // in the embedded libraries — name both lookup tools in the steer.
        for code in [403, 404, 429] {
            let status = reqwest::StatusCode::from_u16(code).unwrap();
            let reason = status_failure(status).unwrap();
            assert!(
                reason.contains("lookup_tool"),
                "must mention lookup_tool as well: {reason}"
            );
        }
    }
}

#[cfg(test)]
mod provider_api_url_screen_tests {
    use super::*;

    fn screen(raw: &str, allow_loopback: bool) -> Result<(), String> {
        screen_provider_api_url_with_allowlist(raw, allow_loopback, &[])
    }

    #[test]
    fn blank_and_public_http_urls_pass_in_every_mode() {
        for raw in [
            "",
            "   ",
            "https://api.openai.com/v1",
            "http://ollama.example:11434",
            "https://api.deepseek.example/v1",
            "https://user-own.example.invalid/v1",
            "http://8.8.8.8:8000/v1",
            "https://[2606:4700::1111]/v1",
        ] {
            assert!(screen(raw, false).is_ok(), "{raw:?} must pass");
            assert!(screen(raw, true).is_ok(), "{raw:?} must pass");
        }
    }

    #[test]
    fn non_http_schemes_and_unparseable_urls_are_rejected() {
        for raw in ["file:///etc/passwd", "ftp://example.com/v1", "not a url"] {
            assert!(screen(raw, false).is_err(), "{raw:?} must be rejected");
            assert!(screen(raw, true).is_err(), "{raw:?} must be rejected");
        }
    }

    #[test]
    fn loopback_forms_are_personal_only() {
        for raw in [
            "http://localhost:11434",
            "http://localhost.:11434",
            "http://api.localhost:11434",
            "http://127.0.0.1:11434",
            "http://127.1:11434",
            "http://[::1]:11434",
            "http://[::ffff:127.0.0.1]:11434",
        ] {
            assert!(screen(raw, true).is_ok(), "personal loopback {raw:?}");
            let err = screen(raw, false).expect_err(&format!("team loopback {raw:?}"));
            assert!(err.contains("loopback"), "{raw}: {err}");
        }
    }

    #[test]
    fn internal_targets_are_rejected_even_in_personal_mode() {
        for raw in [
            "http://10.0.0.5/v1",
            "http://172.16.4.4/v1",
            "http://192.168.1.9/v1",
            "http://169.254.169.254/latest/meta-data/",
            "http://0.0.0.0:11434",
            "http://100.64.0.1/v1",
            "http://198.18.0.1/v1",
            "http://224.0.0.1/v1",
            "http://255.255.255.255/v1",
            "http://[fe80::1]/v1",
            "http://[fd00::5]/v1",
            "http://[ff02::1]/v1",
            "http://[64:ff9b::7f00:1]/v1",
            "http://[2002:7f00:1::]/v1",
            "http://catalog.internal/v1",
            "http://ollama.local:11434",
        ] {
            assert!(screen(raw, false).is_err(), "team {raw:?}");
            assert!(screen(raw, true).is_err(), "personal {raw:?}");
        }
    }

    #[test]
    fn allowlisted_hosts_always_pass_including_bracketed_ipv6() {
        let allow = parse_allowlist("Metadata.internal, 127.0.0.1, ::1, ollama.local");
        for raw in [
            "http://metadata.internal/latest/meta-data/",
            "http://127.0.0.1:11434",
            "http://[::1]:11434",
            "http://ollama.local:11434",
        ] {
            // Host-only exemption: allowlisted targets pass in team mode too.
            assert!(
                screen_provider_api_url_with_allowlist(raw, false, &allow).is_ok(),
                "{raw:?} must pass when allowlisted"
            );
        }
        // A non-allowlisted internal target still fails.
        assert!(
            screen_provider_api_url_with_allowlist("http://10.0.0.5/v1", false, &allow).is_err()
        );
    }

    #[test]
    fn error_messages_name_the_host_not_a_credentialed_url() {
        let err = screen("http://user:topsecret@127.0.0.1:11434/v1", false).unwrap_err();
        assert!(!err.contains("topsecret"), "{err}");
        assert!(!err.contains("/v1"), "{err}");
        assert!(err.contains("127.0.0.1"), "{err}");
    }
}
