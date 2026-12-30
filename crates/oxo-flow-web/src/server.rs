//! Domain-driven server router assembly.
//!
//! This module assembles the full application router from domain handler
//! modules.  Each domain (workflow, execution, auth, observability,
//! collaboration) contributes its own route group, keeping the router definition close to
//! the domain code it serves.

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    response::IntoResponse,
    routing::{delete, get, post, put},
};
use std::path::{Path, PathBuf};

use crate::domains::clusters;
use crate::domains::workflow::handlers::ApiError;
use crate::domains::*;
use crate::infra::license::LicenseHeaderLayer;

// ---------------------------------------------------------------------------
// Embedded SPA frontend
// ---------------------------------------------------------------------------

/// Serve the React SPA index.html.
///
/// The fully-injected HTML is computed once per process and cached in
/// memory: the frontend directory, the index contents, and the base path
/// are all fixed at startup, so re-reading from disk on every request
/// (this handler is also the catch-all fallback) only added latency.
///
/// The frontend directory uses the single resolution chain implemented by
/// `resolve_frontend_dir` (shared with `/assets` serving), first non-empty
/// entry wins:
/// 1. `--frontend-dir` CLI flag (standalone `oxo-flow-web`; process override)
/// 2. `OXO_FLOW_FRONTEND_DIR` env var
/// 3. `FRONTEND_DIR` env var (legacy)
/// 4. executable-relative static candidates
/// 5. compile-time `crates/oxo-flow-web/static` (dev)
pub async fn spa_index() -> impl IntoResponse {
    static SPA_INDEX_HTML: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let html: &'static str = SPA_INDEX_HTML.get_or_init(load_spa_index_html);

    (
        StatusCode::OK,
        [
            ("content-type", "text/html; charset=utf-8"),
            ("cache-control", "no-cache"),
        ],
        html,
    )
}

/// Static page served when no usable SPA build is found. It carries a
/// `<head>` so the `<base>`/`<meta>` injection below stays unconditional —
/// including under sub-path mounts, where the fallback's relative URLs
/// would otherwise resolve against the current route (the same reason the
/// built SPA gets the tags).
const SPA_NOT_BUILT_FALLBACK: &str = r#"<!doctype html><html><head></head><body><h1>oxo-flow</h1><p>SPA not built. Run <code>npm run build</code> in frontend/ first.</p></body></html>"#;

/// Read `index.html` from `dir` and verify every referenced `assets/…` file
/// resolves next to it (issues #276, #973 F1). A missing index, an unreadable
/// index, or a stale hash all fall back to [`SPA_NOT_BUILT_FALLBACK`] with a
/// warning naming the resolved path, the resolution source, and the build
/// remedy (`make frontend-build` / `cd frontend && npm run build`) — no
/// branch fails silently (issue #1889).
fn read_spa_index(dir: &Path, source: FrontendDirSource) -> Option<String> {
    let index_path = dir.join("index.html");
    let html = match std::fs::read_to_string(&index_path) {
        Ok(html) => html,
        Err(error) => {
            tracing::warn!(
                "SPA index not found at {} (frontend dir from {}): {error} — \
                 serving the `SPA not built` fallback page; \
                 run `make frontend-build` (or `cd frontend && npm run build`) first, \
                 or point --frontend-dir / OXO_FLOW_FRONTEND_DIR at a built frontend directory",
                index_path.display(),
                source.label(),
            );
            return None;
        }
    };
    // A built SPA emits its scripts/links under `assets/` next to
    // index.html; every referenced file must exist or the page cannot
    // load — report the actionable fallback instead of a blank shell.
    let missing = missing_spa_assets(&html, dir);
    if !missing.is_empty() {
        tracing::warn!(
            "SPA index at {} references {} missing asset(s) (first: {}) (frontend dir from {}) — \
             run `make frontend-build` (or `cd frontend && npm run build`) first, \
             or point --frontend-dir / OXO_FLOW_FRONTEND_DIR at a built frontend directory",
            dir.display(),
            missing.len(),
            missing[0],
            source.label(),
        );
        return None;
    }
    Some(html)
}

/// Inject `<base>` and `<meta name="oxo-base">` right after `<head>`.
///
/// Always inject a `<base>` so the SPA's relative asset URLs resolve from
/// the mount root instead of the CURRENT ROUTE: without it, `/runs/<id>`
/// would request `/runs/assets/...` and get the SPA fallback (MIME
/// mismatch, blank page). Root mounts get `href="/"`; sub-path mounts get
/// the mount prefix. The mount prefix is also published as a
/// `<meta name="oxo-base">` tag — the CSP blocks inline script (issue #948
/// P3-2), so the frontend reads its base from the DOM (see `oxoBase()` in
/// `frontend/src/api/client.ts`) instead of a `window.__OXO_BASE__`
/// assignment. Inserting immediately after `<head>` matters: `<base>` only
/// affects URLs that FOLLOW it, and vite emits its `<link>`/`<script>` tags
/// immediately — injecting at `</head>` would leave them resolving against
/// the current route.
fn inject_spa_base_tags(html: &str) -> String {
    let base = base_path();
    let effective_base = if base.is_empty() {
        "/".to_string()
    } else {
        format!("{base}/")
    };
    let tag = format!(
        "<base href=\"{effective_base}\"><meta name=\"oxo-base\" content=\"{}\">",
        if base.is_empty() { "" } else { base }
    );
    match html.find("<head>") {
        Some(head_start) => {
            let insert_at = head_start + "<head>".len();
            format!("{}{}{}", &html[..insert_at], tag, &html[insert_at..])
        }
        None => html.to_string(),
    }
}

/// Build the served index HTML for an explicit frontend directory and
/// resolution source. Split from [`load_spa_index_html`] so unit tests can
/// drive every warning/fallback branch against temp dirs without mutating
/// process-global env or the cached `SPA_INDEX_HTML`.
fn spa_index_html_for(dir: &Path, source: FrontendDirSource) -> String {
    let html = read_spa_index(dir, source).unwrap_or_else(|| SPA_NOT_BUILT_FALLBACK.to_string());
    inject_spa_base_tags(&html)
}

/// Load the SPA index from the directory returned by the shared resolution
/// chain ([`frontend_dir_resolution`]), inject the base tags, and cache the
/// result for the process lifetime (see [`spa_index`]).
fn load_spa_index_html() -> String {
    let (dir, source) = frontend_dir_resolution();
    spa_index_html_for(&dir, source)
}

/// Serve embedded favicon
async fn favicon() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "image/svg+xml")],
        include_str!("../static/favicon.svg"),
    )
}

/// Serve embedded icons sprite
async fn icons() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "image/svg+xml")],
        include_str!("../static/icons.svg"),
    )
}

/// Serve the repo brand mark in the header (issue #907). Dedicated routes +
/// public in `is_public`: `<img>` sends no Authorization header, and without
/// a route these paths fell through to the SPA fallback (or 401'd in
/// team/hpc mode), so the header logo silently broke in served deployments.
async fn logo() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "image/svg+xml")],
        include_str!("../static/logo.svg"),
    )
}

/// Light-theme variant of the brand mark.
async fn logo_light() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "image/svg+xml")],
        include_str!("../static/logo-light.svg"),
    )
}

/// SPA fallback: serve index.html for any non-API route.
async fn spa_fallback() -> impl IntoResponse {
    spa_index().await
}

/// JSON 404 for unknown API paths — API clients must never receive HTML.
async fn api_not_found() -> impl IntoResponse {
    crate::domains::workflow::handlers::err(
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
        "API endpoint not found".to_string(),
    )
}

/// JSON 405 for a registered path called with an unsupported method.
///
/// Method-not-allowed used to be the one routing error outside the
/// documented `{code, message, detail, suggestion}` envelope (the default
/// axum answer is an empty body — audit M1). The fallback is installed on
/// every method router; returning JSON for a wrong-method SPA request too
/// keeps one error contract instead of special-casing `/api`.
async fn api_method_not_allowed(
    method: axum::http::Method,
    uri: axum::http::Uri,
) -> impl IntoResponse {
    crate::domains::workflow::handlers::err(
        StatusCode::METHOD_NOT_ALLOWED,
        "METHOD_NOT_ALLOWED",
        format!("Method {method} is not allowed for {}", uri.path()),
    )
}

/// `GET /api/openapi.json` — the code-generated OpenAPI 3.1 specification
/// (issue #82 P1-13: derived from `#[utoipa::path]` annotations on every
/// route handler, no hand-maintained static file).
#[utoipa::path(
    get,
    path = "/api/openapi.json",
    tag = "observability",
    responses(
        (status = 200, description = "Generated OpenAPI 3.1 specification", content_type = "application/json"),
        (status = 500, description = "Error", body = crate::domains::workflow::handlers::ApiError),
    )
)]
pub async fn openapi_json() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        crate::openapi::spec_json_with_base_path(
            crate::server::running_mode(),
            crate::server::base_path(),
        ),
    )
}

/// Process-level frontend directory override, set once from the parsed
/// `--frontend-dir` CLI flag before the router is built (issue #1889). Like
/// [`BOUND_PORT`], the first call wins; callers that pass an empty/blank
/// value leave the override unset.
static FRONTEND_DIR_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Record a process-level frontend directory override (e.g. from the
/// standalone `oxo-flow-web --frontend-dir` flag). Empty/whitespace-only
/// values are ignored. The first non-empty call wins, and the resolved
/// directory is used for both the SPA index and `/assets` serving.
pub fn set_frontend_dir(dir: PathBuf) {
    if dir.as_os_str().to_string_lossy().trim().is_empty() {
        return;
    }
    let _ = FRONTEND_DIR_OVERRIDE.set(dir);
}

/// Where the resolved frontend directory came from — named in every
/// fallback/missing-asset warning so operators can tell which source won.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontendDirSource {
    /// `--frontend-dir` CLI flag (via [`set_frontend_dir`]).
    CliFlag,
    /// `OXO_FLOW_FRONTEND_DIR` environment variable.
    OxoFlowEnv,
    /// Legacy `FRONTEND_DIR` environment variable.
    LegacyEnv,
    /// A `static/` directory shipped next to the executable.
    ExeRelative,
    /// Compile-time `crates/oxo-flow-web/static` (source checkout/dev).
    CompileTimeDefault,
}

impl FrontendDirSource {
    /// Short human-readable label used in warnings.
    fn label(self) -> &'static str {
        match self {
            Self::CliFlag => "--frontend-dir",
            Self::OxoFlowEnv => "OXO_FLOW_FRONTEND_DIR",
            Self::LegacyEnv => "FRONTEND_DIR",
            Self::ExeRelative => "executable-relative static dir",
            Self::CompileTimeDefault => "compile-time default",
        }
    }
}

/// Trimmed, non-empty view of an optional raw path string.
fn non_empty_path(raw: Option<&str>) -> Option<PathBuf> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Pure frontend directory resolution chain (issue #1889), first non-empty
/// hit wins:
///
/// 1. explicit process override (`--frontend-dir`, from [`set_frontend_dir`])
/// 2. `OXO_FLOW_FRONTEND_DIR` (Docker/deployment)
/// 3. `FRONTEND_DIR` (legacy fallback)
/// 4. an executable-relative `static/` directory that actually contains
///    `index.html` (`../Resources/static` for the macOS .app bundle,
///    `static` for flat portable layouts, `../share/oxo-flow/static` for
///    Linux prefix installs)
/// 5. compile-time `crates/oxo-flow-web/static` (source checkout/dev)
///
/// Both the SPA index and `/assets` serving use this one chain (via
/// [`frontend_dir_resolution`]); there is no second env-only read.
fn resolve_frontend_dir(
    cli_override: Option<&Path>,
    oxo_flow_env: Option<&str>,
    legacy_env: Option<&str>,
    exe_dir: Option<&Path>,
    compile_time_default: &Path,
) -> (PathBuf, FrontendDirSource) {
    if let Some(dir) =
        cli_override.filter(|dir| !dir.as_os_str().to_string_lossy().trim().is_empty())
    {
        return (dir.to_path_buf(), FrontendDirSource::CliFlag);
    }
    if let Some(dir) = non_empty_path(oxo_flow_env) {
        return (dir, FrontendDirSource::OxoFlowEnv);
    }
    if let Some(dir) = non_empty_path(legacy_env) {
        return (dir, FrontendDirSource::LegacyEnv);
    }
    if let Some(exe_dir) = exe_dir {
        for candidate in [
            exe_dir.join("../Resources/static"),
            exe_dir.join("static"),
            exe_dir.join("../share/oxo-flow/static"),
        ] {
            if candidate.join("index.html").exists() {
                return (candidate, FrontendDirSource::ExeRelative);
            }
        }
    }
    (
        compile_time_default.to_path_buf(),
        FrontendDirSource::CompileTimeDefault,
    )
}

/// Resolve the frontend directory at runtime from the process override,
/// environment, executable location, and compile-time default — the same
/// chain for index loading and `/assets` serving (issue #1889).
fn frontend_dir_resolution() -> (PathBuf, FrontendDirSource) {
    let override_dir = FRONTEND_DIR_OVERRIDE.get().cloned();
    let oxo_flow_env = std::env::var("OXO_FLOW_FRONTEND_DIR").ok();
    let legacy_env = std::env::var("FRONTEND_DIR").ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let compile_time_default = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/static"));
    resolve_frontend_dir(
        override_dir.as_deref(),
        oxo_flow_env.as_deref(),
        legacy_env.as_deref(),
        exe_dir.as_deref(),
        &compile_time_default,
    )
}

/// Fallback for `/assets/<path>` requests that `ServeDir` cannot resolve.
///
/// Logs a warning naming the request path, the resolved assets directory, the
/// resolution source, and the build remedy (issue #1889) — a missing or stale
/// asset used to surface only as a silent 404 plus a blank SPA. Returns an
/// empty 404 response (`SetResponseHeaderLayer` outside `ServeDir` still stamps
/// `Cache-Control: no-store` on the error status).
fn missing_asset_fallback(
    assets_dir: PathBuf,
    source: FrontendDirSource,
) -> impl tower::Service<
    axum::extract::Request,
    Response = axum::response::Response,
    Error = std::convert::Infallible,
    Future = std::future::Ready<Result<axum::response::Response, std::convert::Infallible>>,
> + Clone {
    tower::service_fn(move |req: axum::extract::Request| {
        // ServeDir sits inside `nest_service("/assets", ..)`, so the request
        // path arriving here is already prefix-stripped (`/missing-HASH.js`);
        // re-attach it to the assets dir to log the real resolved file path.
        let requested = req.uri().path().trim_start_matches('/');
        let resolved = assets_dir.join(requested);
        tracing::warn!(
            "SPA asset not found: {} (serving from {}, frontend dir from {}) — \
             run `make frontend-build` (or `cd frontend && npm run build`) first, \
             or point --frontend-dir / OXO_FLOW_FRONTEND_DIR at a built frontend directory",
            resolved.display(),
            assets_dir.display(),
            source.label(),
        );
        let mut response = axum::response::Response::new(axum::body::Body::empty());
        *response.status_mut() = StatusCode::NOT_FOUND;
        std::future::ready(Ok(response))
    })
}

/// Status-conditional `Cache-Control` for `/assets` (issue #973 F2):
/// hashed bundles on success are immutable; error responses must never be
/// cached, or a 404 for a not-yet-built bundle poisons the browser cache
/// for a year and survives the fix. Generic over the body type because
/// ServeDir responses carry `ServeFileSystemResponseBody`, not `Body`.
fn cache_control_by_status<B>(res: &axum::http::Response<B>) -> Option<axum::http::HeaderValue> {
    let value = if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    Some(axum::http::HeaderValue::from_static(value))
}

/// Verify that every `assets/…` reference in a served index.html actually
/// resolves next to it (issue #973 F1). Vite emits URLs like
/// `./assets/index-HASH.js`; a stale `assets/` directory from an older
/// build leaves the committed index.html pointing at hashes that no longer
/// exist — the SPA then renders nothing while every check on the directory
/// level passes.
fn missing_spa_assets(html: &str, dir: &std::path::Path) -> Vec<String> {
    let mut missing = Vec::new();
    for caps in asset_ref_regex().captures_iter(html) {
        // The capture strips the `assets/` prefix and any leading `./`;
        // re-anchor to the served directory next to index.html.
        // Vite never emits query strings here today, but a cache-buster
        // (`x.js?v=2`) must not leak into the filesystem lookup.
        let rel = caps[1].trim_start_matches('/');
        let rel = rel.split(['?', '#']).next().unwrap_or(rel);
        let path = dir.join("assets").join(rel);
        if !path.is_file() && !missing.iter().any(|m| m == &caps[1]) {
            missing.push(caps[1].to_string());
        }
    }
    missing
}

/// Match `src`/`href` attributes whose value resolves under `assets/`
/// (`./assets/x.js`, `/assets/x.css`, `assets/x.woff2`). Vite emits exactly
/// this shape for every entry the SPA loads, and the built index.html is
/// machine-generated, so a regex is sufficient — no HTML parser dep.
/// Boundaries: the leading `[\s"'<]` keeps `data-src=` / `xhref=` from
/// matching (the `regex` crate has no lookbehind), and the optional prefix
/// segment handles `./` plus at most one path segment — vite never emits
/// deeper relative prefixes (`../../assets/…`) or multi-segment mount
/// paths in the committed index.html.
fn asset_ref_regex() -> &'static regex::Regex {
    static ASSET_REF: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    ASSET_REF.get_or_init(|| {
        regex::Regex::new(
            r#"(?:^|[\s"'<])(?:src|href)=["']\.{0,2}/?(?:[a-zA-Z0-9._~-]+/)?assets/([^"']+)["']"#,
        )
        .expect("static asset-ref regex")
    })
}

/// Build the full application router for the given serve mode.
///
/// * `personal` — bind to 127.0.0.1, no auth required
/// * `team` — bind to 0.0.0.0, auth required
/// * `hpc` — bind to 0.0.0.0, scheduler awareness
pub fn build_router(mode: &str) -> Router {
    build_router_with_limiter(mode, crate::domains::execution::run_limit::global())
}

/// Test-only constructor: the production router assembly with a
/// test-scoped run-limiter instance (fixed budget + advanceable clock).
///
/// [`build_router`] delegates to the same assembly, so router-level tests
/// drive the real composition — extension install, handler lookup, identity
/// keying — without a process-global override (WEB-18 / issue #1142).
/// Debug builds only; release builds expose just the production wiring.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn build_router_with_run_limiter(
    mode: &str,
    run_limiter: std::sync::Arc<crate::domains::execution::run_limit::RunRateLimiter>,
) -> Router {
    build_router_with_limiter(mode, run_limiter)
}

fn build_router_with_limiter(
    mode: &str,
    run_limiter: std::sync::Arc<crate::domains::execution::run_limit::RunRateLimiter>,
) -> Router {
    tracing::info!("Building router for mode: {mode}");
    set_running_mode(mode);

    // Mode flag: auth is required for team and hpc modes
    let auth_required = mode == "team" || mode == "hpc";
    if auth_required {
        tracing::info!("Auth middleware enabled for {mode} mode");
    }

    // ---- Frontend / SPA routes ----
    //
    // Vite emits content-hashed filenames under /assets (the hash changes on
    // every build), so successful responses are safe to cache forever —
    // `immutable` keeps repeat loads from revalidating. index.html itself
    // stays `no-cache` (see spa_index) so new deploys are picked up
    // immediately.
    //
    // The header is status-conditional (issue #973 F2): stamping `immutable`
    // on 404s made the browser cache MISSING assets for a year, so a user
    // who hit the un-built-SPA black screen kept getting a cached 404 for
    // the asset even after building the frontend — only a hard refresh
    // recovered. 2xx (and 304, which reuses the cached entry) keep
    // `immutable`; error statuses get `no-store` so a build fixes the next
    // reload without cache surgery.
    let (resolved_frontend_dir, frontend_source) = frontend_dir_resolution();
    let assets_dir = resolved_frontend_dir.join("assets");
    let assets_service = tower::ServiceBuilder::new()
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::CACHE_CONTROL,
            cache_control_by_status,
        ))
        .service(
            tower_http::services::ServeDir::new(&assets_dir)
                .fallback(missing_asset_fallback(assets_dir.clone(), frontend_source)),
        );
    let frontend_routes = Router::new()
        .route("/favicon.svg", get(favicon))
        .route("/icons.svg", get(icons))
        .route("/logo.svg", get(logo))
        .route("/logo-light.svg", get(logo_light))
        .nest_service("/assets", assets_service)
        .route("/", get(spa_index));

    // ---- Workflow routes ----
    let workflow_routes = Router::new()
        .route(
            "/api/pipelines/parse",
            post(workflow::handlers::parse_pipeline),
        )
        .route(
            "/api/pipelines/validate",
            post(workflow::handlers::validate_pipeline),
        )
        .route(
            "/api/pipelines/prepare",
            post(workflow::handlers::prepare_pipeline),
        )
        .route("/api/pipelines/dag", post(workflow::handlers::build_dag))
        .route(
            "/api/pipelines/format",
            post(workflow::handlers::format_pipeline),
        )
        .route(
            "/api/pipelines/lint",
            post(workflow::handlers::lint_pipeline),
        )
        .route(
            "/api/pipelines/stats",
            post(workflow::handlers::pipeline_stats),
        )
        .route(
            "/api/pipelines/diff",
            post(workflow::handlers::diff_pipelines),
        )
        .route(
            "/api/pipelines/export",
            post(workflow::handlers::export_pipeline),
        )
        .route(
            "/api/pipelines/search",
            post(workflow::handlers::search_pipelines),
        )
        .route(
            "/api/plugins/validate",
            post(workflow::handlers::validate_plugin),
        )
        .route("/api/pipelines", post(workflow::handlers::save_pipeline))
        .route("/api/pipelines", get(workflow::handlers::list_pipelines))
        .route("/api/pipelines/{id}", get(workflow::handlers::get_pipeline))
        .route(
            "/api/pipelines/{id}",
            put(workflow::handlers::update_pipeline),
        )
        .route(
            "/api/pipelines/{id}",
            delete(workflow::handlers::delete_pipeline),
        )
        .route(
            "/api/pipelines/{id}/revisions",
            get(workflow::handlers::list_revisions),
        )
        .route(
            "/api/pipelines/{id}/revisions/{rev}",
            get(workflow::handlers::get_revision),
        )
        .route(
            "/api/pipelines/{id}/rollback",
            post(workflow::handlers::rollback_pipeline),
        );

    // ---- Run routes ----
    // Issue #207 phase 1: PostgreSQL deployments never initialize the
    // embedded SQLite pool, so the entire runs domain is gated by one
    // structured 503 at this router layer.
    let run_routes = Router::new()
        .route("/api/runs", post(execution::handlers::create_run))
        .route("/api/runs", get(execution::handlers::list_runs))
        .route("/api/runs/{id}", get(execution::handlers::get_run))
        .route(
            "/api/runs/{id}/status",
            get(execution::handlers::get_run_status),
        )
        .route(
            "/api/runs/{id}/dag-status",
            get(execution::handlers::get_dag_status),
        )
        .route(
            "/api/runs/{id}/diagnostics",
            get(execution::handlers::get_diagnostics),
        )
        .route(
            "/api/runs/{id}/instances",
            get(execution::handlers::get_run_instances),
        )
        .route(
            "/api/runs/{id}/nodes/{rule}/tail",
            get(execution::handlers::get_node_tail),
        )
        .route("/api/runs/{id}/clean", post(execution::handlers::clean_run))
        .route(
            "/api/runs/{id}/resume-checkpoint",
            post(execution::handlers::resume_checkpoint),
        )
        .route(
            "/api/runs/{id}/apply-repair",
            post(execution::handlers::apply_repair_run),
        )
        .route(
            "/api/runs/{id}/repair",
            get(execution::handlers::get_run_repair),
        )
        .route(
            "/api/runs/{id}/logs",
            get(execution::handlers::get_run_logs),
        )
        .route(
            "/api/runs/{id}/results",
            get(execution::handlers::get_run_results),
        )
        .route("/api/runs/{id}/retry", post(execution::handlers::retry_run))
        .route(
            "/api/runs/{id}/cancel",
            post(execution::handlers::cancel_run),
        )
        .route("/api/runs/{id}/pause", post(execution::handlers::pause_run))
        .route(
            "/api/runs/{id}/resume",
            post(execution::handlers::resume_run),
        )
        .route(
            "/api/runs/{id}/preview",
            get(execution::handlers::get_run_preview),
        )
        .route(
            "/api/runs/{id}/protected-drift",
            get(execution::handlers::get_run_protected_drift),
        )
        .route(
            "/api/runs/{id}/provenance-verify",
            get(execution::handlers::verify_run_provenance),
        )
        .route(
            "/api/runs/{id}/ai-status",
            get(execution::handlers::get_ai_status),
        )
        .route(
            "/api/runs/{id}/report",
            get(execution::handlers::get_run_report),
        )
        .route(
            "/api/runs/{id}/report/ask",
            post(execution::handlers::ask_report_question),
        )
        .route(
            "/api/runs/{id}/report/visualize",
            post(execution::handlers::visualize_report),
        )
        .route("/api/runs/{id}/files", get(execution::files::get_run_file))
        .route_layer(axum::middleware::from_fn(require_storage_backend_for_runs));

    /// Structured capability boundary for deployments without an initialized
    /// storage backend (issue #207).
    ///
    /// Run lifecycle bookkeeping reads and writes through the global
    /// `StorageBackend` (embedded SQLite pool or PostgreSQL). Gating the
    /// whole `/api/runs*` domain at the router layer gives every run endpoint
    /// one explicit, actionable answer instead of silent empty reads or
    /// spawn-task degradations discovered mid-flight. The check itself is
    /// backend-agnostic — any initialized backend passes (embedded SQLite or
    /// PostgreSQL); the 503 fires only when NO backend is initialized
    /// (live-verified against postgres:16, 2026-11-05).
    async fn require_storage_backend_for_runs(
        req: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> Result<axum::response::Response, (StatusCode, axum::Json<ApiError>)> {
        let backend_ready = crate::infra::db::global_backend().is_some()
            || crate::infra::db::sqlite::try_pool().is_ok();
        match runs_gate_verdict(backend_ready) {
            Ok(()) => Ok(next.run(req).await),
            Err(response) => Err(response),
        }
    }

    // ---- GA4GH WES 1.1.0 routes (issue #1526, stages 1-2) ----
    //
    // The spec's `{basePath}/{apiVersion}` template with its defaults
    // (`ga4gh/wes` + `v1`) mounts all eight operations under
    // `/ga4gh/wes/v1/...`. They are NOT public: the team/hpc auth middleware
    // covers them exactly like the `/api/runs` family, and the run spawn
    // surface inherits the same structured-503 storage-backend gate. The
    // multipart run-submission body rides the same explicit upload cap as
    // `POST /api/files` (axum's 2 MiB `DefaultBodyLimit` would otherwise
    // truncate large attachments silently — audit finding C2).
    let ga4gh_routes = Router::new()
        .route(
            "/ga4gh/wes/v1/service-info",
            get(ga4gh::handlers::get_service_info),
        )
        .route(
            "/ga4gh/wes/v1/runs",
            get(ga4gh::handlers::list_runs_wes)
                .post(ga4gh::handlers::run_workflow)
                .layer(DefaultBodyLimit::max(
                    execution::files::MAX_UPLOAD_BODY_BYTES,
                )),
        )
        .route(
            "/ga4gh/wes/v1/runs/{run_id}",
            get(ga4gh::handlers::get_run_log),
        )
        .route(
            "/ga4gh/wes/v1/runs/{run_id}/status",
            get(ga4gh::handlers::get_run_status_wes),
        )
        .route(
            "/ga4gh/wes/v1/runs/{run_id}/tasks",
            get(ga4gh::handlers::list_tasks_wes),
        )
        .route(
            "/ga4gh/wes/v1/runs/{run_id}/tasks/{task_id}",
            get(ga4gh::handlers::get_task_wes),
        )
        .route(
            "/ga4gh/wes/v1/runs/{run_id}/cancel",
            post(ga4gh::handlers::cancel_run_wes),
        )
        .route_layer(axum::middleware::from_fn(require_storage_backend_for_runs));

    // ---- File service routes (issue #82 P0-1/P0-2) ----
    //
    // Uploads need an explicit body limit: axum's `Multipart` extractor
    // otherwise applies the 2 MiB `DefaultBodyLimit`, which silently
    // truncated large FASTQs while the handler still answered 200 (audit
    // finding C2). The layer sits above the handler's own per-file cap so a
    // multipart frame's boundary overhead cannot trip it first.
    let file_routes = Router::new()
        .route(
            "/api/files",
            post(execution::files::upload_files).layer(DefaultBodyLimit::max(
                execution::files::MAX_UPLOAD_BODY_BYTES,
            )),
        )
        .route("/api/files", get(execution::files::list_uploaded_files));

    // ---- Data routes ----
    let data_routes = Router::new()
        .route("/api/data/analyze", post(workflow::handlers::analyze_data))
        .route(
            "/api/data/reference",
            post(workflow::handlers::discover_reference),
        )
        .route(
            "/api/data/perceive",
            post(workflow::handlers::perceive_data),
        )
        .route(
            "/api/data/reference/status",
            get(workflow::handlers::reference_status),
        )
        .route(
            "/api/data/samplesheet/parse",
            post(workflow::handlers::parse_samplesheet),
        )
        .route("/api/data/verify", post(execution::handlers::verify_data));

    // ---- Template routes ----
    let template_routes = Router::new()
        .route("/api/templates", get(workflow::handlers::list_templates))
        .route("/api/templates/{id}", get(workflow::handlers::get_template))
        .route("/api/templates", post(workflow::handlers::save_template))
        .route(
            "/api/templates/{id}",
            delete(workflow::handlers::delete_template),
        );

    // ---- Auth routes ----
    let auth_routes = Router::new()
        .route("/api/auth/login", post(auth::handlers::login))
        .route("/api/auth/me", get(auth::handlers::auth_me))
        .route("/api/auth/logout", post(auth::handlers::logout))
        .route("/api/users", get(auth::handlers::list_users))
        .route("/api/users", post(auth::handlers::create_user))
        .route("/api/users/{id}", delete(auth::handlers::delete_user))
        .route(
            "/api/auth/oauth/authorize",
            post(auth::handlers::oauth_authorize),
        )
        .route(
            "/api/auth/oauth/callback",
            post(auth::handlers::oauth_callback),
        )
        .route("/api/auth/keys", get(auth::handlers::list_api_keys))
        .route("/api/auth/keys", post(auth::handlers::create_api_key))
        .route(
            "/api/auth/keys/{id}",
            delete(auth::handlers::revoke_api_key),
        );

    // ---- License routes ----
    let license_routes = Router::new()
        .route("/api/license", get(auth::handlers::license_status))
        .route("/api/license/upload", post(auth::handlers::upload_license));

    // ---- Chat routes (v0.8 AI Companion) ----
    let chat_routes = Router::new()
        .route("/api/chat/send", post(chat::handlers::chat_send))
        .route("/api/chat/send/json", post(chat::handlers::chat_send_json))
        .route("/api/chat/sessions", get(chat::handlers::list_sessions));

    // ---- DAG Edit routes ----
    let dag_edit_routes = Router::new()
        .route(
            "/api/pipeline/{id}/command",
            post(dag::handlers::edit_command),
        )
        .route("/api/pipeline/{id}/undo", post(dag::handlers::undo_command))
        .route("/api/pipeline/{id}/redo", post(dag::handlers::redo_command));

    // ---- AI routes ----
    let ai_routes = Router::new()
        .route("/api/ai/translate", post(ai::handlers::translate))
        .route(
            "/api/ai/translate/stream",
            post(ai::handlers::translate_sse),
        )
        .route("/api/ai/explain", post(ai::handlers::explain))
        .route("/api/ai/interpret", post(ai::handlers::interpret))
        .route("/api/ai/optimize", post(ai::handlers::optimize))
        .route("/api/ai/config", get(ai::handlers::get_ai_config))
        .route("/api/ai/config", post(ai::handlers::update_ai_config))
        .route("/api/ai/test", post(ai::handlers::test_ai_config))
        .route("/api/knowledge/tools", get(ai::handlers::knowledge_tools))
        .route("/api/knowledge/skills", get(ai::handlers::knowledge_skills))
        .route("/api/ai/config/user", get(ai::handlers::get_user_ai_config))
        .route(
            "/api/ai/config/user",
            put(ai::handlers::update_user_ai_config),
        )
        .route(
            "/api/ai/config/server",
            get(ai::handlers::get_server_ai_config),
        )
        .route(
            "/api/ai/config/server",
            put(ai::handlers::update_server_ai_config),
        )
        .route(
            "/api/ai/config/effective",
            get(ai::handlers::get_ai_config_effective),
        );

    // ---- Cluster connections (SSH endpoints) ----
    let cluster_routes = Router::new()
        .route(
            "/api/clusters",
            get(clusters::handlers::list_clusters).post(clusters::handlers::upsert_cluster),
        )
        .route(
            "/api/clusters/{id}",
            axum::routing::delete(clusters::handlers::delete_cluster),
        )
        .route(
            "/api/clusters/{id}/probe",
            post(clusters::handlers::probe_cluster),
        );

    // ---- Collaboration routes ----
    let collaboration_routes = Router::new()
        .route(
            "/api/pipelines/{id}/fork",
            post(collaboration::handlers::fork_pipeline),
        )
        .route(
            "/api/pipelines/{id}/share",
            post(collaboration::handlers::share_pipeline),
        )
        .route(
            "/api/pipelines/import",
            post(collaboration::handlers::import_pipeline),
        )
        .route(
            "/api/share/{token}",
            get(collaboration::handlers::get_share_landing),
        );

    // ---- Observability routes ----
    let obs_routes = Router::new()
        .route("/api/health", get(observability::handlers::health))
        .route("/api/system", get(observability::handlers::system_info))
        .route("/api/openapi.json", get(openapi_json))
        .route(
            "/api/metrics",
            get(observability::handlers::runtime_metrics),
        )
        .route("/api/events", get(crate::sse::sse_events))
        // One-time SSE handshake tickets (#522) — normal bearer auth
        // applies (the path is not on the public whitelist).
        .route("/api/events/ticket", post(crate::sse::events_ticket))
        .route("/api/audit", get(observability::handlers::get_audit_logs))
        .route(
            "/api/audit/chain/export",
            get(observability::handlers::export_audit_chain),
        )
        .route(
            "/api/audit/chain/verify",
            get(observability::handlers::verify_audit_chain),
        )
        .route("/api/quota", get(observability::handlers::quota_status))
        .route(
            "/api/quota",
            put(observability::handlers::update_quota_status),
        )
        .route(
            "/api/webhook",
            get(observability::handlers::get_webhook_config),
        )
        .route(
            "/api/webhook",
            put(observability::handlers::put_webhook_config),
        );

    // ---- HPC routes ----
    let hpc_routes = Router::new().route("/api/hpc", get(observability::handlers::hpc_status));

    // ---- API 404: unknown /api/* paths return JSON, never HTML ----
    let api_fallback = Router::new().nest("/api", Router::new().fallback(api_not_found));

    // ---- SPA fallback: any unknown non-API route serves index.html ----
    let spa_fallback = Router::new().fallback(spa_fallback);

    // ---- Assemble ----
    let mut router = Router::new()
        .merge(frontend_routes)
        .merge(workflow_routes)
        .merge(run_routes)
        .merge(ga4gh_routes)
        .merge(data_routes)
        .merge(template_routes)
        .merge(auth_routes)
        .merge(license_routes)
        .merge(chat_routes)
        .merge(file_routes)
        .merge(cluster_routes)
        .merge(dag_edit_routes)
        .merge(ai_routes)
        .merge(collaboration_routes)
        .merge(obs_routes);

    // HPC mode: include HPC-specific routes (job submit/cancel)
    if mode == "hpc" {
        router = router.merge(hpc_routes);
    }

    // Audit layer sits INSIDE require_auth so it sees the authenticated user
    // id the auth middleware inserts into request extensions (issue #79
    // P1-05: the single write point for all mutation handlers).
    router = router.layer(axum::middleware::from_fn(crate::audit::audit_middleware));

    // Team/HPC mode: apply auth layer to non-auth, non-health endpoints
    if auth_required {
        router = router.layer(axum::middleware::from_fn(require_auth));
    }

    // Per-IP API rate limiter (issue #1887): only `/api` paths are counted —
    // the middleware itself gates on the path — with the budget read from
    // `OXO_FLOW_RATE_LIMIT_MAX` / `OXO_FLOW_RATE_LIMIT_WINDOW_SECS`
    // (default 100 requests / 60 seconds per client IP; invalid or zero
    // values warn and fall back to the defaults).
    let rate_limiter = std::sync::Arc::new(crate::rate_limit::RateLimiter::new(
        crate::rate_limit::RateLimiterConfig::from_env(),
    ));

    // Build CORS layer: restrictive by default, configurable via
    // OXO_FLOW_ALLOWED_ORIGINS. The origin list comes from
    // `configured_origins()` — the same single source the OAuth redirect
    // allowlist uses (issue #1141), so the two can never diverge.
    let cors = {
        let origins: Vec<axum::http::HeaderValue> = configured_origins()
            .iter()
            .filter_map(|origin| origin.parse().ok())
            .collect();
        tower_http::cors::CorsLayer::new()
            .allow_origin(origins)
            .allow_methods([
                axum::http::Method::GET,
                axum::http::Method::POST,
                axum::http::Method::PUT,
                axum::http::Method::DELETE,
            ])
            .allow_headers([
                axum::http::header::CONTENT_TYPE,
                axum::http::header::AUTHORIZATION,
                axum::http::HeaderName::from_static("x-api-key"),
            ])
    };

    router
        .merge(api_fallback)
        .merge(spa_fallback)
        // Every registered method router gets the structured 405 answer
        // (audit M1). Applied after all merges so it reaches every route.
        .method_not_allowed_fallback(api_method_not_allowed)
        .layer(LicenseHeaderLayer)
        .layer(axum::middleware::from_fn(security_headers))
        // Layer order matters (issue #79 P1-04): in axum the LAST layer is
        // outermost, and the middleware must sit INSIDE the Extension layer
        // to see the RateLimiter in the request extensions. The previous
        // order made the limiter invisible — the middleware silently skipped
        // rate limiting entirely (40/120/150-request bursts passed with zero
        // 429s in the evaluation).
        .layer(axum::middleware::from_fn(
            crate::rate_limit::rate_limit_middleware,
        ))
        .layer(axum::Extension(rate_limiter))
        // Run-creation budget (#213): the handlers on every spawn path
        // (create/retry/resume-checkpoint) look the instance up from request
        // extensions. A missing extension is a wiring bug they fail closed
        // on, so the install line is load-bearing — WEB-18 / #1142 pins it at
        // the router level with an injected test instance.
        .layer(axum::Extension(run_limiter))
        .layer(cors)
        // Request tracing: INFO span + completion log per request, except
        // /api/health — the dashboard polls it every few seconds, so its
        // span (and its completion event, which mirrors the span's level)
        // run at DEBUG to keep steady-state logs quiet.
        .layer(
            tower_http::trace::TraceLayer::new_for_http()
                .make_span_with(|request: &axum::extract::Request| {
                    let path = request.uri().path();
                    if path == "/api/health" {
                        tracing::debug_span!(
                            "http.request",
                            method = %request.method(),
                            path,
                        )
                    } else {
                        tracing::info_span!(
                            "http.request",
                            method = %request.method(),
                            path,
                        )
                    }
                })
                .on_response(
                    |response: &axum::response::Response,
                     latency: std::time::Duration,
                     span: &tracing::Span| {
                        // One real request counter for /api/metrics
                        // (audit F8d: `total_requests` was a run count).
                        crate::domains::observability::service::note_request();
                        let status = response.status().as_u16();
                        let latency_ms = latency.as_millis();
                        if span
                            .metadata()
                            .is_some_and(|m| m.level() == &tracing::Level::DEBUG)
                        {
                            tracing::debug!(status, latency_ms, "request completed");
                        } else {
                            tracing::info!(status, latency_ms, "request completed");
                        }
                    },
                ),
        )
        // Brotli/gzip response compression. The default predicate already
        // skips text/event-stream, so the SSE endpoints (/api/events,
        // /api/ai/translate/stream) stream through uncompressed.
        .layer(tower_http::compression::CompressionLayer::new())
}

/// Deployment mode of the running server ("personal" | "team" | "hpc"),
/// set once at router construction. Handlers consult it for mode-specific
/// trust decisions (e.g. personal-mode management endpoints).
static RUNNING_MODE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Base path the app is mounted under ("" or "/" = root mount). The served
/// SPA index gets a `<base>` tag + `oxo-base` meta tag injected so the
/// frontend router and relative asset URLs work from any mount point
/// (issue #79 deployment modes: "the app mounts somewhere").
static BASE_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Current deployment mode; defaults to "personal" before the router is built.
pub fn running_mode() -> &'static str {
    RUNNING_MODE.get().map(String::as_str).unwrap_or("personal")
}

/// Record the deployment mode (first call wins — a server process has one mode).
pub fn set_running_mode(mode: &str) {
    let _ = RUNNING_MODE.set(mode.to_string());
}

/// Mount path of the app ("" or "/" = root).
pub fn base_path() -> &'static str {
    BASE_PATH.get().map(String::as_str).unwrap_or("/")
}

/// Record the mount path (first call wins).
pub fn set_base_path(path: &str) {
    let _ = BASE_PATH.set(path.to_string());
}

/// Normalize a user-supplied mount path to the router contract: "" or "/"
/// for a root mount, "/name" otherwise. axum's nest() panics on paths
/// without a leading slash, so every caller must route through this.
pub fn normalize_base_path(input: &str) -> String {
    let trimmed = input.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

/// Browser origins trusted when `OXO_FLOW_ALLOWED_ORIGINS` is unset.
///
/// These are the localhost origins of the documented dev/deployment
/// recipes; the OAuth fallback redirect URI (`http://localhost:3000/...`)
/// resolves inside this set.
pub const DEFAULT_ALLOWED_ORIGINS: [&str; 4] = [
    "http://localhost:3000",
    "http://localhost:5173",
    "http://127.0.0.1:3000",
    "http://127.0.0.1:5173",
];

/// The origins this server trusts, as configured strings.
///
/// `OXO_FLOW_ALLOWED_ORIGINS` (comma-separated) when set and non-blank,
/// otherwise [`DEFAULT_ALLOWED_ORIGINS`]. Single source of truth: the CORS
/// layer and the OAuth redirect allowlist (issue #1141) both read this, so
/// a deployment's trusted-origin notion is never defined twice.
#[must_use]
pub fn configured_origins() -> Vec<String> {
    let allowed = std::env::var("OXO_FLOW_ALLOWED_ORIGINS").unwrap_or_default();
    if allowed.trim().is_empty() {
        DEFAULT_ALLOWED_ORIGINS
            .iter()
            .map(|origin| (*origin).to_string())
            .collect()
    } else {
        allowed
            .split(',')
            .map(str::trim)
            .filter(|origin| !origin.is_empty())
            .map(str::to_string)
            .collect()
    }
}

/// Mount the fully-layered router under a sub-path (issue #957).
///
/// `axum::Router::nest` registers `GET <base>` itself but leaves the
/// trailing-slash mount root (`GET <base>/`) unrouted — so both serving
/// entry points add an explicit `{base}/` route for the SPA index. The
/// route used to live on a bare OUTER router, outside `build_router`'s
/// middleware chain, which meant the one page a sub-path deployment's
/// canonical URL points at was served with **zero** security headers
/// (no CSP, no X-Frame-Options, …) while everything under the nest kept
/// them (issue #957). Centralizing the mount here lets the mount-root
/// route share the same `security_headers` middleware as the nested app,
/// and keeps the two entry-point wirings from drifting.
///
/// `base` must be a `normalize_base_path` result: `""` (root mount,
/// identity) or a `"/name"`-shaped prefix — anything else (e.g. a raw
/// `"/"`) would build a `"/"`-rooted nest, which axum 0.8 rejects.
pub fn mount_with_base_path(app: Router, base: &str) -> Router {
    // No prefix to apply: the caller's router already serves at "/".
    if base.is_empty() {
        return app;
    }
    // `security_headers` is response-only (no request extensions used), so
    // applying it to the outer router does not depend on anything nest()
    // strips — the mount-root SPA response gets the same baseline as every
    // response produced inside `build_router`.
    Router::new()
        .route(
            &format!("{base}/"),
            axum::routing::get(spa_index).layer(axum::middleware::from_fn(security_headers)),
        )
        .nest(base, app)
}

/// Port the server actually bound (issue #82 P0-6): share URLs must point
/// at the real listener, not a hardcoded default.
static BOUND_PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

pub fn set_bound_port(port: u16) {
    let _ = BOUND_PORT.set(port);
}

/// The bound port, if the server has started binding yet.
pub fn bound_port() -> Option<u16> {
    BOUND_PORT.get().copied()
}

/// Build the canonical share URL for a token (issue #907 R16: the URL must
/// tell the transport truth).
///
/// The web server has no native TLS — it speaks plain HTTP; TLS terminates at
/// a reverse proxy, if anywhere. Advertising `oxo+https://` therefore lied
/// about every self-hosted deployment. The scheme now follows reality:
///
/// - `oxo+http://` by default, built from the real bind host and port.
/// - When `OXO_FLOW_PUBLIC_URL` declares a public origin (reverse-proxy
///   deployments), its scheme and authority replace the local guess. A
///   scheme-less value is still accepted as plain HTTP but logged as a
///   warning; an empty value or one with no host at all is ignored with a
///   warning.
/// - An override that carries its own mount path (`https://host/oxo-flow`)
///   names the complete public origin and replaces the local `--base-path`
///   prefix — appending both would double the mount segment. A host-only
///   override keeps the local prefix. IPv6 literals are bracketed on both
///   paths.
///
/// Import accepts both schemes, so URLs minted before this change keep
/// working.
pub fn share_url_for(token: &str) -> String {
    format!("oxo+{}", absolute_url(&format!("/share/{token}")))
}

/// Build an absolute URL for a server path from DEPLOYMENT CONFIGURATION.
///
/// - `OXO_FLOW_PUBLIC_URL` declares the public origin; an override that
///   carries its own mount path (`https://host/oxo-flow`) is the complete
///   public origin and replaces the local `--base-path` prefix, while a
///   host-only override keeps the local prefix (the same rules
///   [`share_url_for`] documents).
/// - Otherwise the configured bind host (`OXO_FLOW_HOST`, default
///   `localhost`) and the actually bound port, plus the `--base-path`
///   mount.
///
/// The request's `Host` / `X-Forwarded-*` headers are deliberately NEVER
/// consulted: `OXO_FLOW_TRUSTED_PROXY` governs forwarded CLIENT-IP trust
/// for rate limiting, not origin trust, and a client-supplied Host must not
/// be able to change a URL the server advertises (host-header injection).
/// A reverse proxy that rewrites the origin must declare it via
/// `OXO_FLOW_PUBLIC_URL`.
#[must_use]
pub fn absolute_url(path: &str) -> String {
    let prefix = base_path().trim_end_matches('/');
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if let Some((scheme, authority)) = public_url_parts() {
        if authority.contains('/') {
            // The override includes its own mount path — it is the whole
            // public origin (deploy-modes.md's reverse-proxy recipe pairs
            // --base-path /oxo-flow with PUBLIC_URL=…/oxo-flow).
            return format!("{scheme}://{authority}{path}");
        }
        // Bracket an IPv6 literal in a host-only override the same way
        // the default branch does (::1 alone parses nowhere).
        let authority = bracket_ipv6_host(&authority);
        return format!("{scheme}://{authority}{prefix}{path}");
    }
    let mut host = std::env::var("OXO_FLOW_HOST").unwrap_or_else(|_| "localhost".into());
    if host.trim().is_empty() {
        host = "localhost".into();
    }
    // Bracket IPv6 literals (::1) so the minted URL stays parseable.
    let host = bracket_ipv6_host(&host);
    // Use the port the server actually bound (issue #82 P0-6: the URL was
    // hardcoded to 3000 even when serving on 8080 or any -p value).
    let port = bound_port().unwrap_or(3000);
    format!("http://{host}:{port}{prefix}{path}")
}

/// Parse `OXO_FLOW_PUBLIC_URL` into `(scheme, authority)` using the rules
/// documented on [`share_url_for`], or `None` when the variable is
/// unset/empty/host-less.
///
/// The returned authority has trailing slashes trimmed and may still carry
/// the override's mount path (`flows.example.com/oxo-flow`); the host alone
/// is its first `/`-separated segment.
fn public_url_parts() -> Option<(String, String)> {
    let public = std::env::var("OXO_FLOW_PUBLIC_URL").ok()?;
    let public = public.trim();
    if public.is_empty() {
        // Set but empty/whitespace — usually a quoting slip in the env
        // file. Say so instead of silently behaving as unset (review N5).
        tracing::warn!(
            "OXO_FLOW_PUBLIC_URL is set but empty; treating it as unset — \
             declare the full public origin (e.g. https://host[/mount]) or remove the variable"
        );
        return None;
    }
    let (scheme, authority) = if let Some(rest) = public.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = public.strip_prefix("http://") {
        ("http", rest)
    } else {
        // Keep accepting scheme-less values (early deployments relied on
        // the coercion) but say so — a silently wrong scheme mints links
        // nobody can diagnose.
        tracing::warn!(
            "OXO_FLOW_PUBLIC_URL={public:?} lacks a scheme; minting oxo+http:// — \
             declare the full origin (e.g. https://host[/mount]) for HTTPS deployments"
        );
        ("http", public)
    };
    let authority = authority.trim_end_matches('/');
    // Port-only garbage (":8080" — no host before the colon) carries no
    // registrable host; treat it like the no-host case so a malformed
    // override never mints an unparseable URL (review N4). A leading colon
    // with ≥2 colons is a bare IPv6 literal ("::1") and is kept (bracketed
    // by the caller). "[:…]" is malformed too.
    let host_empty = authority.is_empty()
        || authority.starts_with('/')
        || (authority.starts_with(':') && authority.matches(':').count() < 2)
        || authority.starts_with("[:");
    if host_empty {
        tracing::warn!(
            "OXO_FLOW_PUBLIC_URL={public:?} carries no host; ignoring it and minting \
             a local share URL instead"
        );
        return None;
    }
    Some((scheme.to_string(), authority.to_string()))
}

/// The public origin (`scheme://host[:port]`) declared by
/// `OXO_FLOW_PUBLIC_URL`, if it declares one. Used as a trusted-origin
/// source by the OAuth redirect allowlist (issue #1141).
#[must_use]
pub fn declared_public_origin() -> Option<String> {
    let (scheme, authority) = public_url_parts()?;
    // Drop the override's mount path; only the authority is an origin.
    let host = authority.split('/').next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{}", bracket_ipv6_host(host)))
}

/// Bracket a bare IPv6 literal (`::1`, `2001:db8::1`) so the authority stays
/// parseable. `host:port` (exactly one colon) and already-bracketed values
/// pass through untouched.
fn bracket_ipv6_host(host: &str) -> String {
    if host.starts_with('[') || host.matches(':').count() < 2 {
        host.to_string()
    } else {
        format!("[{host}]")
    }
}

/// Add standard security headers to every response.
async fn security_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();

    // Prevent MIME-type sniffing
    headers.insert(
        axum::http::header::HeaderName::from_static("x-content-type-options"),
        "nosniff"
            .parse()
            .expect("literal ASCII header value is valid by construction"),
    );
    // Prevent clickjacking
    headers.insert(
        axum::http::header::HeaderName::from_static("x-frame-options"),
        "DENY"
            .parse()
            .expect("literal ASCII header value is valid by construction"),
    );
    // Basic CSP: only allow same-origin resources. Scripts must load from
    // bundled files — no inline `<script>` (issue #948 P3-2: an XSS that can
    // run inline script would also read localStorage['oxo_token'], so script
    // execution and token theft must not be one shot). Inline *style* stays
    // allowed: `style-src-attr` is not set, so style attributes (React's
    // `style={{…}}` props, CodeMirror's runtime-injected editor theme) fall
    // back to `style-src`, whose `'unsafe-inline'` covers them; the built
    // index.html carries no `<style>`/`<script>` bodies — verified by the
    // CSP drift test.
    headers.insert(
        axum::http::header::HeaderName::from_static("content-security-policy"),
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'"
            .parse()
            .expect("literal ASCII header value is valid by construction"),
    );
    // Referrer policy
    headers.insert(
        axum::http::header::HeaderName::from_static("referrer-policy"),
        "strict-origin-when-cross-origin"
            .parse()
            .expect("literal ASCII header value is valid by construction"),
    );
    // Permissions policy: restrict sensitive browser features
    headers.insert(
        axum::http::header::HeaderName::from_static("permissions-policy"),
        "camera=(), microphone=(), geolocation=()"
            .parse()
            .expect("literal ASCII header value is valid by construction"),
    );

    response
}

/// A JSON rejection built from the shared [`ApiError`] type.
///
/// Middleware-level errors used to be hand-built `serde_json::json!` bodies
/// with varying field sets, so the `{code, message, detail, suggestion}`
/// contract held only for handler errors (report finding P-F5). Routing
/// them through one constructor keeps the wire shape identical everywhere.
pub(crate) fn json_error(status: StatusCode, error: ApiError) -> axum::response::Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        axum::Json(error),
    )
        .into_response()
}

/// Middleware-level counterpart of [`crate::domains::workflow::handlers::db_err`]:
/// logs the storage context and answers the shared `500 DB_ERROR` JSON
/// response, so auth middleware and handlers cannot drift in message shape
/// (#1798).
pub(crate) fn db_error_response(context: impl std::fmt::Display) -> axum::response::Response {
    let (status, axum::Json(error)) = crate::domains::workflow::handlers::db_err(context);
    json_error(status, error)
}

/// Whether `path` bypasses the team/hpc auth middleware for this request.
///
/// THE single source of truth shared by the `require_auth` middleware and the generated
/// OpenAPI security declarations (`openapi.rs`), so the published contract
/// cannot drift from the runtime gate. `has_credentials` keeps a
/// public-but-identity-aware route (`GET /api/ai/config`) anonymous-only:
/// presenting a token opts the request into normal authentication.
pub fn is_public_route(path: &str, method: &axum::http::Method, has_credentials: bool) -> bool {
    // The list is deliberately narrow (issue #82 P0-5):
    // system/metrics/hpc metrics and AI-config writes are NOT public in
    // team/hpc modes — anonymous callers must not see cluster internals or
    // reconfigure the shared AI provider.
    path == "/api/auth/login"
        || path == "/api/auth/me"
        || path.starts_with("/api/auth/oauth")
        || path == "/api/health"
        || path == "/api/openapi.json"
        || path == "/api/license"
        // EventSource cannot set an Authorization header; sse_events
        // validates a one-time ?ticket= minted at POST /api/events/ticket
        // (#522) against the in-memory ticket map.
        || path == "/api/events"
        // Share landing pages are the product of a share link — the share
        // token IS the authorization (issue #82 P0-6).
        || path.starts_with("/api/share/")
        // AI config GET is public for anonymous callers (feature
        // discoverability); writes are gated (admin-only) inside the
        // handler. A caller that presents credentials is authenticated
        // above instead — `has_credentials` keeps the public bypass
        // anonymous-only (journey-power P3).
        || (path == "/api/ai/config"
            && *method == axum::http::Method::GET
            && !has_credentials)
        || path == "/"
        || path.starts_with("/assets/")
        || path == "/favicon.svg"
        || path == "/icons.svg"
        || path == "/logo.svg"
        || path == "/logo-light.svg"
}

/// Middleware: require authentication for team/hpc mode.
///
/// Validates the Bearer token against the `sessions` table — the token must
/// exist and not be expired.  Returns 401 for missing, malformed, or invalid
/// tokens.  Public endpoints (login, OAuth, health, etc.) bypass this check.
async fn require_auth(
    headers: axum::http::HeaderMap,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path();

    // Allow public endpoints without auth.
    let method = request.method().clone();
    // Presenting credentials opts into normal authentication even on a
    // public route: `GET /api/ai/config` stays discoverable anonymously, but
    // the middleware must resolve the caller's identity so an admin sees the
    // real provider/model instead of the masked anonymous payload
    // (journey-power P3).
    let has_credentials = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.trim().is_empty())
        || headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.trim().is_empty());
    if is_public_route(path, &method, has_credentials) {
        return next.run(request).await;
    }

    // API keys are first-class machine credentials (issue #82 P1-13):
    // X-API-Key resolves to the same CurrentUser the session path
    // produces, so ownership scoping applies identically.
    if let Some(api_key) = headers.get("x-api-key").and_then(|v| v.to_str().ok())
        && !api_key.is_empty()
    {
        match auth::handlers::resolve_api_key(api_key).await {
            Ok(Some(user)) => {
                request.extensions_mut().insert(user);
                return next.run(request).await;
            }
            Ok(None) => {
                return json_error(
                    StatusCode::UNAUTHORIZED,
                    ApiError {
                        code: "INVALID_API_KEY".into(),
                        message: "Invalid or revoked API key".into(),
                        detail: None,
                        suggestion: Some("Check the X-API-Key header or mint a new key.".into()),
                    },
                );
            }
            // A storage failure is never "invalid key" — answer the shared
            // 500 DB_ERROR contract (#1798).
            Err(e) => {
                return db_error_response(format!("require_auth: failed to resolve API key: {e}"));
            }
        }
    }

    // Extract Bearer token
    let token = headers
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|s| s.to_string());

    let token = match token {
        Some(t) if !t.is_empty() => t,
        _ => {
            return json_error(
                StatusCode::UNAUTHORIZED,
                ApiError {
                    code: "AUTH_REQUIRED".into(),
                    message: "Authentication required in team/hpc mode".into(),
                    detail: None,
                    suggestion: Some(
                        "Login at POST /api/auth/login to obtain a session token".into(),
                    ),
                },
            );
        }
    };

    // Validate the token against the sessions table
    let backend = crate::infra::db::global_backend();
    let session = match &backend {
        Some(backend) => match backend.get_session(&token).await {
            Ok(session) => session,
            // A storage failure is never "invalid token" — answer the shared
            // 500 DB_ERROR contract (#1798).
            Err(e) => {
                return db_error_response(format!("require_auth: failed to query session: {e}"));
            }
        },
        None => {
            // DB not available — reject all tokens (fail-secure)
            tracing::error!("require_auth: DB backend not available, rejecting request");
            None
        }
    };

    if let Some(session) = session {
        // Resolve the canonical user id + role and hand them to handlers via
        // request extensions (issue #82 P0-4: every ownership check consumes
        // this; nothing trusts client-supplied user ids).
        //
        // sessions.user_id holds the canonical users.id, resolved
        // server-side at login time (#516): bcrypt logins carry the
        // account's UUID, env-password logins the provisioned row keyed
        // id == username, OAuth logins the `oauth:{provider}:{id}`
        // namespace. Role resolution therefore matches by id ONLY — never
        // by username, or a client-chosen login name could adopt a
        // privileged row. A session whose user has no row (deleted user,
        // pre-upgrade username-keyed session) is rejected fail-closed; the
        // old `user_id == "admin"` literal fallback is gone for the same
        // reason.
        let (user_id, role) = match &backend {
            Some(backend) => match backend.get_user_by_id(&session.user_id).await {
                Ok(Some(user)) => (user.id, user.role),
                Ok(None) => {
                    tracing::warn!(
                        "require_auth: session references unknown user '{}'; rejecting",
                        session.user_id
                    );
                    return json_error(
                        StatusCode::UNAUTHORIZED,
                        ApiError {
                            code: "INVALID_TOKEN".into(),
                            message: "Session is no longer valid; sign in again".into(),
                            detail: None,
                            suggestion: Some(
                                "Login again at POST /api/auth/login to obtain a fresh token"
                                    .into(),
                            ),
                        },
                    );
                }
                // A storage failure is never "unauthenticated" — answer the
                // shared 500 DB_ERROR contract (#1798).
                Err(e) => {
                    return db_error_response(format!("require_auth: failed to query user: {e}"));
                }
            },
            // DB unavailable — reject everything (fail-secure).
            None => {
                tracing::error!("require_auth: DB backend not available, rejecting request");
                return json_error(
                    StatusCode::UNAUTHORIZED,
                    ApiError {
                        code: "AUTH_REQUIRED".into(),
                        message: "Authentication required in team/hpc mode".into(),
                        detail: Some("The server's session store is unavailable".into()),
                        suggestion: None,
                    },
                );
            }
        };
        request
            .extensions_mut()
            .insert(crate::domains::auth::current_user::CurrentUser { id: user_id, role });
        return next.run(request).await;
    }

    json_error(
        StatusCode::UNAUTHORIZED,
        ApiError {
            code: "INVALID_TOKEN".into(),
            message: "Invalid or expired session token".into(),
            detail: None,
            suggestion: Some("Login again at POST /api/auth/login to obtain a fresh token".into()),
        },
    )
}

/// Pure decision for the #207 runs gate — extracted so the 503 contract
/// (code + status) is unit-testable without a database (issue #554): the
/// middleware above is the only caller.
fn runs_gate_verdict(backend_ready: bool) -> Result<(), (StatusCode, axum::Json<ApiError>)> {
    if backend_ready {
        return Ok(());
    }
    Err((
        StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(ApiError {
            code: "RUNS_REQUIRE_STORAGE_BACKEND".into(),
            message: "Workflow run execution is not available on this deployment.".into(),
            detail: Some(
                "Run lifecycle bookkeeping requires an initialized storage backend \
                 (embedded SQLite, or PostgreSQL with the `postgres` feature); \
                 any initialized backend passes."
                    .into(),
            ),
            suggestion: Some(
                "Start the server in personal mode (default SQLite), or deploy with \
                 `DATABASE_URL=sqlite://…`; for PostgreSQL deployments execute via \
                 `oxo-flow run` from the CLI."
                    .into(),
            ),
        }),
    ))
}

#[cfg(test)]
mod runs_gate_tests {
    use super::*;

    #[test]
    fn runs_gate_503_contract() {
        // #554: the no-backend 503 contract pinned without a database —
        // status SERVICE_UNAVAILABLE + code RUNS_REQUIRE_STORAGE_BACKEND.
        let err = runs_gate_verdict(false).unwrap_err();
        assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.1.code, "RUNS_REQUIRE_STORAGE_BACKEND");
        assert!(runs_gate_verdict(true).is_ok());
    }
}

#[cfg(test)]
mod normalize_tests {
    use super::*;

    #[test]
    fn normalize_base_path_contract() {
        // Root mounts collapse to "" (no nest).
        assert_eq!(normalize_base_path(""), "");
        assert_eq!(normalize_base_path("/"), "");
        // Bare names gain the leading slash axum's nest() requires.
        assert_eq!(normalize_base_path("oxoflow"), "/oxoflow");
        assert_eq!(normalize_base_path("/oxo-flow"), "/oxo-flow");
        // Trailing slashes and spaces never reach the router.
        assert_eq!(normalize_base_path("/oxo-flow/"), "/oxo-flow");
        assert_eq!(normalize_base_path("  oxo-flow/  "), "/oxo-flow");
    }
}

#[cfg(test)]
mod spa_asset_check_tests {
    use super::*;

    /// #973 F1: every assets/… reference in the served index.html must
    /// resolve to a real file, else the SPA black-screens with no
    /// diagnostics. The committed source-tree index.html references hashed
    /// entry bundles; a stale gitignored assets/ dir passes a directory
    /// check while the files are gone.
    #[test]
    fn missing_spa_assets_catches_stale_hashes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let html = r#"<html><head><script type="module" src="./assets/index-OLDHASH.js"></script>
            <link rel="stylesheet" href="./assets/index-OLDHASH.css"></head><body></body></html>"#;
        std::fs::write(dir.path().join("index.html"), html).expect("write index");
        // Stale assets/ dir: exists, but contains none of the referenced files.
        std::fs::create_dir(dir.path().join("assets")).expect("mkdir");

        let missing = missing_spa_assets(html, dir.path());
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0], "index-OLDHASH.js");

        // Build the referenced files → check goes green.
        std::fs::write(dir.path().join("assets/index-OLDHASH.js"), b"").expect("write js");
        std::fs::write(dir.path().join("assets/index-OLDHASH.css"), b"").expect("write css");
        assert!(missing_spa_assets(html, dir.path()).is_empty());
    }

    /// References outside `assets/` (favicon, OpenAPI, CDNs) and the
    /// fallback page (no asset refs at all) must not trip the check.
    #[test]
    fn non_asset_refs_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let html = r#"<html><head>
            <link rel="icon" href="/favicon.svg">
            <script type="module" src="https://cdn.example.com/assets/external.js"></script>
            <script type="module" crossorigin src="./assets/real-HASH.js"></script>
            </head><body></body></html>"#;
        std::fs::write(dir.path().join("index.html"), html).expect("write index");
        std::fs::create_dir(dir.path().join("assets")).expect("mkdir");
        std::fs::write(dir.path().join("assets/real-HASH.js"), b"").expect("write js");

        assert!(missing_spa_assets(html, dir.path()).is_empty());
        // Same HTML without the built asset → exactly one finding.
        let html_stale = html.replace("assets/real-HASH.js", "assets/gone-HASH.js");
        assert_eq!(missing_spa_assets(&html_stale, dir.path()).len(), 1);
    }
}

#[cfg(test)]
mod cache_control_tests {
    use super::*;

    /// #973 F2: 404s for missing bundles must be no-store — a poisoned
    /// 1-year cache survived "build it later" and required a hard refresh.
    #[test]
    fn error_statuses_are_no_store() {
        for status in [
            StatusCode::NOT_FOUND,
            StatusCode::FORBIDDEN,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            let res = axum::response::Response::builder()
                .status(status)
                .body(axum::body::Body::empty())
                .expect("response");
            let header = cache_control_by_status(&res).expect("header");
            assert_eq!(header, "no-store", "status {status} must not be cached");
        }
    }

    /// Success (and 304, which serves from the browser cache) keep the
    /// immutable stamp — hashed filenames change on every build.
    #[test]
    fn success_statuses_are_immutable() {
        for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
            let res = axum::response::Response::builder()
                .status(status)
                .body(axum::body::Body::empty())
                .expect("response");
            assert_eq!(
                cache_control_by_status(&res).expect("header"),
                "public, max-age=31536000, immutable"
            );
        }
        let not_modified = axum::response::Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .body(axum::body::Body::empty())
            .expect("response");
        assert_eq!(
            cache_control_by_status(&not_modified).expect("header"),
            "public, max-age=31536000, immutable"
        );
    }

    /// Review follow-up: `data-src=` / `xhref=` must not match — a
    /// lazy-loading attribute pointing outside `assets/` would otherwise
    /// fallback the whole SPA even when every real ref resolves.
    #[test]
    fn attribute_lookalikes_do_not_match() {
        let dir = tempfile::tempdir().expect("tempdir");
        let html = r#"<html><body>
            <div data-src="./assets/hero.png" data-href="./assets/gone.png"></div>
            <script src="./assets/real-HASH.js"></script>
            </body></html>"#;
        std::fs::write(dir.path().join("index.html"), html).expect("write index");
        std::fs::create_dir(dir.path().join("assets")).expect("mkdir");
        std::fs::write(dir.path().join("assets/real-HASH.js"), b"").expect("write js");
        // hero.png deliberately absent — data-src must not surface it.
        assert!(missing_spa_assets(html, dir.path()).is_empty());
    }

    /// Cache-buster query strings must not leak into the filesystem check.
    #[test]
    fn query_strings_are_stripped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let html = r#"<html><head><script type="module" src="./assets/real-HASH.js?v=2"></script></head></html>"#;
        std::fs::write(dir.path().join("index.html"), html).expect("write index");
        std::fs::create_dir(dir.path().join("assets")).expect("mkdir");
        std::fs::write(dir.path().join("assets/real-HASH.js"), b"").expect("write js");
        assert!(missing_spa_assets(html, dir.path()).is_empty());
    }
}

#[cfg(test)]
mod frontend_dir_tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// Thread-local WARN capture (same pattern as
    /// `tests/chat_sessions_list_warn.rs`).
    #[derive(Clone, Default)]
    struct CapturedLog(Arc<Mutex<Vec<u8>>>);

    impl CapturedLog {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("log lock")).to_string()
        }
    }

    impl Write for CapturedLog {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log lock").extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLog {
        type Writer = CapturedLog;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn write_built_spa(dir: &Path) -> String {
        let html = "<!doctype html><html><head><script type=\"module\" src=\"./assets/app-abc123.js\"></script></head><body></body></html>";
        std::fs::create_dir_all(dir.join("assets")).expect("mkdir assets");
        std::fs::write(dir.join("index.html"), html).expect("write index");
        std::fs::write(dir.join("assets/app-abc123.js"), "console.log(1);").expect("write js");
        html.to_string()
    }

    /// #1889: first non-empty entry wins, and blank entries never shadow a
    /// real one (the old env read treated an empty `OXO_FLOW_FRONTEND_DIR` as
    /// a directory named "").
    #[test]
    fn precedence_chain_first_non_empty_wins() {
        let root = tempfile::tempdir().expect("tempdir");
        let cli = root.path().join("cli");
        let oxo_env = root.path().join("oxo_env");
        let legacy_env = root.path().join("legacy_env");
        let exe_root = root.path().join("exe_root");
        let exe_dir = exe_root.join("bin");
        let default_dir = root.path().join("default");
        for dir in [&cli, &oxo_env, &legacy_env, &exe_dir, &default_dir] {
            std::fs::create_dir_all(dir).expect("mkdir");
        }
        write_built_spa(&exe_root.join("Resources/static"));

        let oxo_s = oxo_env.to_string_lossy().to_string();
        let legacy_s = legacy_env.to_string_lossy().to_string();

        // CLI flag beats env legacy env, exe-relative and compile-time.
        assert_eq!(
            resolve_frontend_dir(
                Some(&cli),
                Some(&oxo_s),
                Some(&legacy_s),
                Some(&exe_dir),
                &default_dir
            ),
            (cli.clone(), FrontendDirSource::CliFlag)
        );
        // Blank CLI flag is ignored; env wins.
        assert_eq!(
            resolve_frontend_dir(
                Some(Path::new("   ")),
                Some(&oxo_s),
                Some(&legacy_s),
                Some(&exe_dir),
                &default_dir
            ),
            (oxo_env.clone(), FrontendDirSource::OxoFlowEnv)
        );
        // Blank OXO_FLOW_FRONTEND_DIR falls through to FRONTEND_DIR.
        assert_eq!(
            resolve_frontend_dir(
                None,
                Some(""),
                Some(&legacy_s),
                Some(&exe_dir),
                &default_dir
            ),
            (legacy_env.clone(), FrontendDirSource::LegacyEnv)
        );
        // Whitespace-only FRONTEND_DIR falls through to the exe-relative
        // candidate that actually contains index.html.
        assert_eq!(
            resolve_frontend_dir(None, None, Some("  "), Some(&exe_dir), &default_dir),
            (
                exe_dir.join("../Resources/static"),
                FrontendDirSource::ExeRelative
            )
        );
        // Nothing configured and no exe-relative build → compile-time default.
        let empty_exe_root = root.path().join("empty_exe_root");
        let empty_exe_dir = empty_exe_root.join("bin");
        std::fs::create_dir_all(&empty_exe_dir).expect("mkdir empty exe");
        assert_eq!(
            resolve_frontend_dir(None, None, None, Some(&empty_exe_dir), &default_dir),
            (default_dir.clone(), FrontendDirSource::CompileTimeDefault)
        );
    }

    /// Exe-relative candidates are checked in bundle → flat → prefix order,
    /// and only a candidate with a real index.html counts.
    #[test]
    fn exe_relative_candidates_require_index() {
        let root = tempfile::tempdir().expect("tempdir");
        let exe_dir = root.path().join("bin");
        std::fs::create_dir_all(&exe_dir).expect("mkdir");
        let default_dir = root.path().join("default");

        // A `static/` directory without index.html is not a hit.
        std::fs::create_dir_all(exe_dir.join("static")).expect("mkdir static");
        assert_eq!(
            resolve_frontend_dir(None, None, None, Some(&exe_dir), &default_dir),
            (default_dir.clone(), FrontendDirSource::CompileTimeDefault)
        );

        // With index.html, the flat `static` candidate wins.
        std::fs::write(exe_dir.join("static/index.html"), "<html></html>").expect("write index");
        assert_eq!(
            resolve_frontend_dir(None, None, None, Some(&exe_dir), &default_dir),
            (exe_dir.join("static"), FrontendDirSource::ExeRelative)
        );
    }

    /// #1889: the compile-time default branch (no env, no exe-relative build)
    /// must warn with the resolved path and the build remedy — it was silent
    /// before, leaving a missing/stale `static/` with no diagnostic.
    #[test]
    fn compile_time_default_missing_index_warns_with_remedy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let captured = CapturedLog::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(captured.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let html = spa_index_html_for(dir.path(), FrontendDirSource::CompileTimeDefault);
        assert!(
            html.contains("SPA not built"),
            "missing index must serve the actionable fallback page"
        );
        let log = captured.text();
        assert!(
            log.contains(&dir.path().join("index.html").display().to_string()),
            "warning must name the resolved index path: {log}"
        );
        assert!(
            log.contains("make frontend-build") && log.contains("npm run build"),
            "warning must name the remedy: {log}"
        );
        assert!(
            log.contains("compile-time default"),
            "warning must name the resolution source: {log}"
        );
    }

    /// A found-but-stale index (missing hashed assets) warns with the dir,
    /// the missing asset and the remedy, and serves the fallback page.
    #[test]
    fn missing_assets_warn_and_fall_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let html = "<!doctype html><html><head><script type=\"module\" src=\"./assets/gone-HASH.js\"></script></head><body></body></html>";
        std::fs::write(dir.path().join("index.html"), html).expect("write index");
        std::fs::create_dir_all(dir.path().join("assets")).expect("mkdir");

        let captured = CapturedLog::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(captured.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let served = spa_index_html_for(dir.path(), FrontendDirSource::OxoFlowEnv);
        assert!(served.contains("SPA not built"));
        let log = captured.text();
        assert!(log.contains(&dir.path().display().to_string()), "{log}");
        assert!(log.contains("gone-HASH.js"), "{log}");
        assert!(log.contains("make frontend-build"), "{log}");
        assert!(log.contains("OXO_FLOW_FRONTEND_DIR"), "{log}");
    }

    /// A complete build (index + referenced asset) serves the real index with
    /// the base tags injected and logs no warning.
    #[test]
    fn complete_build_serves_index_without_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let html = write_built_spa(dir.path());

        let captured = CapturedLog::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(captured.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let served = spa_index_html_for(dir.path(), FrontendDirSource::CliFlag);
        assert!(served.contains("app-abc123.js"));
        // The base tags are injected after `<head>`; the mount prefix comes
        // from the process-global BASE_PATH (other tests in this binary may
        // set a sub-path), so assert the shape rather than a fixed href.
        assert!(served.contains("<base href=\""));
        assert!(served.contains("<meta name=\"oxo-base\" content=\""));
        assert!(
            served.find("<base href=").expect("base tag")
                < served.find("app-abc123.js").expect("script tag")
        );
        assert!(captured.text().is_empty(), "{}", captured.text());
        assert!(html.contains("app-abc123.js"));
    }

    /// #1889: a `/assets/<path>` request ServeDir cannot resolve logs a
    /// warning naming the request path, the assets dir and the remedy and
    /// answers an empty 404.
    #[tokio::test]
    async fn missing_asset_fallback_warns_and_returns_404() {
        use tower::Service;
        let root = tempfile::tempdir().expect("tempdir");
        let assets_dir = root.path().join("assets");
        std::fs::create_dir_all(&assets_dir).expect("mkdir");
        let mut service = missing_asset_fallback(assets_dir.clone(), FrontendDirSource::OxoFlowEnv);

        let captured = CapturedLog::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(captured.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        // `nest_service` strips the `/assets` prefix before ServeDir's
        // fallback runs, so the fallback sees `/missing-HASH.js`.
        let request = axum::http::Request::builder()
            .uri("/missing-HASH.js")
            .body(axum::body::Body::empty())
            .expect("request");
        let response = service.call(request).await.expect("infallible");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .expect("body");
        assert!(body.is_empty());

        let log = captured.text();
        let resolved = assets_dir.join("missing-HASH.js");
        assert!(
            log.contains(&resolved.display().to_string()),
            "warning must name the resolved file path: {log}"
        );
        assert!(log.contains(&assets_dir.display().to_string()), "{log}");
        assert!(log.contains("make frontend-build"), "{log}");
        assert!(log.contains("OXO_FLOW_FRONTEND_DIR"), "{log}");
    }
}
