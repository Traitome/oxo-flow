//! Code-generated OpenAPI 3.1 specification (issue #82 P1-13).
//!
//! The spec is derived from the `#[utoipa::path]` annotations on every
//! route handler in the crate (see `domains/*/handlers.rs`, `sse.rs`, and
//! `server.rs`) plus the `utoipa::ToSchema` derives on the domain types.
//! There is no hand-maintained static spec anymore — `GET /api/openapi.json`
//! serves the serialized [`ApiDoc::openapi`] document, cached in memory on
//! first request (the schema graph is static per build).
//!
//! The drift gate is `tests/openapi_gate.rs`: it asserts that every route
//! registered in [`crate::server::build_router`] is present in the
//! generated spec, every handler parsing `ApiJson<T>` declares a
//! `request_body`, and every operation declares its security posture
//! (Task 7b / I3), so a new route missing those annotations fails CI.
//!
//! Human-facing text (operation summaries and descriptions, top-level tag
//! metadata, and the relative server entry) is curated in
//! [`crate::openapi_docs`] and applied by [`DocumentationAddon`], so the
//! served document carries descriptive prose instead of the raw handler doc
//! comments (which hold development notes and issue references). The same
//! gate asserts that every operation has a descriptive summary and
//! description, no issue-number references leak, and every tag used is
//! declared with a description.

use utoipa::openapi::path::{Operation, PathItem};
use utoipa::openapi::security::{
    ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme,
};
use utoipa::openapi::server::ServerBuilder;
use utoipa::openapi::tag::TagBuilder;
use utoipa::{Modify, OpenApi};

/// Name of the session-token scheme (opaque server-issued bearer token).
const BEARER_AUTH: &str = "bearerAuth";
/// Name of the machine-credential scheme (`X-API-Key`).
const API_KEY_AUTH: &str = "apiKey";

/// Adds `bearerAuth` and `apiKey` security schemes and declares the
/// per-operation requirement for every route (Task 7b / I3).
///
/// Before this, only six handlers carried a `security(...)` attribute: a
/// generated client could not tell which operations need credentials, and
/// the advertised `apiKey` scheme was never referenced even though the
/// auth middleware accepts `X-API-Key` on every protected route. The
/// classification below calls [`crate::server::is_public_route`] — the
/// SAME predicate the team/hpc auth middleware uses — so the published
/// spec cannot drift from the runtime gate. Public operations declare an
/// empty requirement array; protected ones accept either scheme (the
/// middleware treats them as equivalent credentials).
///
/// This addon is the SINGLE source of per-operation `security`: it
/// overwrites whatever the handler annotations carried, so handlers must
/// not repeat a `security(...)` attribute (the audit found the redundant
/// declarations were dead — only this loop decided the published value).
///
/// `bearerAuth` intentionally carries no `bearerFormat`: session tokens are
/// opaque random ids persisted server-side, not JWTs, and declaring `"JWT"`
/// misleads generated clients.
pub struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            BEARER_AUTH,
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
        components.add_security_scheme(
            API_KEY_AUTH,
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::new("X-API-Key"))),
        );

        for (path, item) in openapi.paths.paths.iter_mut() {
            for (method, operation) in path_operations(item) {
                operation.security = Some(operation_security(path, method));
            }
        }
    }
}

/// Applies the curated operation documentation and top-level metadata
/// (tags, relative server) from [`crate::openapi_docs`] to the generated
/// spec.
///
/// The `#[utoipa::path]` annotations keep the wire contract (methods, paths,
/// request bodies, responses, parameters, security), while the prose a human
/// reads in an API reference comes from the single curated table. Every
/// operation must have an entry there — an operation the table does not know
/// is left with its raw handler doc comment, and `tests/openapi_gate.rs`
/// fails so a new route cannot ship undocumented text.
pub struct DocumentationAddon;

impl Modify for DocumentationAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi.tags = Some(
            crate::openapi_docs::TAGS
                .iter()
                .map(|(name, description)| {
                    TagBuilder::new()
                        .name(*name)
                        .description(Some(*description))
                        .build()
                })
                .collect(),
        );
        openapi.servers = Some(vec![
            ServerBuilder::new()
                .url("/")
                .description(Some(
                    "Paths are relative to the server that served this document.",
                ))
                .build(),
        ]);

        for (path, item) in openapi.paths.paths.iter_mut() {
            for (method, operation) in path_operations(item) {
                if let Some(doc) = crate::openapi_docs::lookup(method, path) {
                    operation.summary = Some(doc.summary.to_owned());
                    operation.description = Some(doc.description.to_owned());
                }
            }
        }
    }
}

/// Every operation in a [`PathItem`], paired with its uppercase HTTP method.
fn path_operations(item: &mut PathItem) -> Vec<(&'static str, &mut Operation)> {
    [
        ("GET", item.get.as_mut()),
        ("PUT", item.put.as_mut()),
        ("POST", item.post.as_mut()),
        ("DELETE", item.delete.as_mut()),
        ("PATCH", item.patch.as_mut()),
        ("OPTIONS", item.options.as_mut()),
        ("HEAD", item.head.as_mut()),
        ("TRACE", item.trace.as_mut()),
    ]
    .into_iter()
    .filter_map(|(method, operation)| operation.map(|operation| (method, operation)))
    .collect()
}

/// The requirement list for one operation, derived from the auth
/// middleware's own public-route predicate (anonymous view: no credentials
/// presented). Returned as `Vec::new()` for public routes so the document
/// says so explicitly: `"security": []`.
fn operation_security(path: &str, method: &str) -> Vec<SecurityRequirement> {
    let method = axum::http::Method::from_bytes(method.as_bytes())
        .expect("path_operations only emits valid HTTP methods");
    if crate::server::is_public_route(path, &method, false) {
        return Vec::new();
    }
    vec![
        SecurityRequirement::new(BEARER_AUTH, Vec::<String>::new()),
        SecurityRequirement::new(API_KEY_AUTH, Vec::<String>::new()),
    ]
}

/// The complete generated OpenAPI document for the oxo-flow web API.
#[derive(OpenApi)]
#[openapi(
    modifiers(&SecurityAddon, &DocumentationAddon),
    info(
        title = "oxo-flow Web API",
        description = "REST API for the oxo-flow bioinformatics pipeline engine: pipeline authoring, run lifecycle, file service, AI assistant, cluster connections, collaboration, and observability.",
        version = env!("CARGO_PKG_VERSION"),
        // Explicit contact/license: utoipa's environment defaults parsed the
        // workspace authors entry ("Traitome <https://github.com/Traitome>")
        // as a contact EMAIL ("http") and emitted an empty license name
        // (the crate uses `license-file`) — audit M2.
        contact(
            name = "Traitome",
            url = "https://github.com/Traitome/oxo-flow"
        ),
        license(
            name = "Academic / Commercial (dual)",
            url = "https://github.com/Traitome/oxo-flow/blob/main/LICENSE-ACADEMIC"
        )
    ),
    paths(
        // workflow
        crate::domains::workflow::handlers::parse_pipeline,
        crate::domains::workflow::handlers::validate_pipeline,
        crate::domains::workflow::handlers::prepare_pipeline,
        crate::domains::workflow::handlers::build_dag,
        crate::domains::workflow::handlers::format_pipeline,
        crate::domains::workflow::handlers::lint_pipeline,
        crate::domains::workflow::handlers::pipeline_stats,
        crate::domains::workflow::handlers::diff_pipelines,
        crate::domains::workflow::handlers::export_pipeline,
        crate::domains::workflow::handlers::search_pipelines,
        crate::domains::workflow::handlers::validate_plugin,
        crate::domains::workflow::handlers::save_pipeline,
        crate::domains::workflow::handlers::list_pipelines,
        crate::domains::workflow::handlers::get_pipeline,
        crate::domains::workflow::handlers::update_pipeline,
        crate::domains::workflow::handlers::delete_pipeline,
        crate::domains::workflow::handlers::list_revisions,
        crate::domains::workflow::handlers::get_revision,
        crate::domains::workflow::handlers::rollback_pipeline,
        // data
        crate::domains::workflow::handlers::analyze_data,
        crate::domains::workflow::handlers::discover_reference,
        crate::domains::workflow::handlers::perceive_data,
        crate::domains::workflow::handlers::reference_status,
        crate::domains::workflow::handlers::parse_samplesheet,
        crate::domains::execution::handlers::verify_data,
        // templates
        crate::domains::workflow::handlers::list_templates,
        crate::domains::workflow::handlers::get_template,
        crate::domains::workflow::handlers::save_template,
        crate::domains::workflow::handlers::delete_template,
        // runs
        crate::domains::execution::handlers::create_run,
        crate::domains::execution::handlers::list_runs,
        crate::domains::execution::handlers::get_run,
        crate::domains::execution::handlers::get_run_status,
        crate::domains::execution::handlers::get_dag_status,
        crate::domains::execution::handlers::get_diagnostics,
        crate::domains::execution::handlers::get_run_instances,
        crate::domains::execution::handlers::get_node_tail,
        crate::domains::execution::handlers::clean_run,
        crate::domains::execution::handlers::resume_checkpoint,
        crate::domains::execution::handlers::apply_repair_run,
        crate::domains::execution::handlers::get_run_repair,
        crate::domains::execution::handlers::get_run_logs,
        crate::domains::execution::handlers::get_run_results,
        crate::domains::execution::handlers::retry_run,
        crate::domains::execution::handlers::cancel_run,
        crate::domains::execution::handlers::pause_run,
        crate::domains::execution::handlers::resume_run,
        crate::domains::execution::handlers::get_run_preview,
        crate::domains::execution::handlers::get_run_protected_drift,
        crate::domains::execution::handlers::verify_run_provenance,
        crate::domains::execution::handlers::get_ai_status,
        crate::domains::execution::handlers::get_run_report,
        crate::domains::execution::handlers::ask_report_question,
        crate::domains::execution::handlers::visualize_report,
        // files
        crate::domains::execution::files::get_run_file,
        crate::domains::execution::files::upload_files,
        crate::domains::execution::files::list_uploaded_files,
        // auth
        crate::domains::auth::handlers::login,
        crate::domains::auth::handlers::logout,
        crate::domains::auth::handlers::auth_me,
        crate::domains::auth::handlers::list_users,
        crate::domains::auth::handlers::create_user,
        crate::domains::auth::handlers::delete_user,
        crate::domains::auth::handlers::oauth_authorize,
        crate::domains::auth::handlers::oauth_callback,
        crate::domains::auth::handlers::list_api_keys,
        crate::domains::auth::handlers::create_api_key,
        crate::domains::auth::handlers::revoke_api_key,
        // license
        crate::domains::auth::handlers::license_status,
        crate::domains::auth::handlers::upload_license,
        // chat
        crate::domains::chat::handlers::chat_send,
        crate::domains::chat::handlers::chat_send_json,
        crate::domains::chat::handlers::list_sessions,
        // dag edit
        crate::domains::dag::handlers::edit_command,
        crate::domains::dag::handlers::undo_command,
        crate::domains::dag::handlers::redo_command,
        // ai
        crate::domains::ai::handlers::translate,
        crate::domains::ai::handlers::translate_sse,
        crate::domains::ai::handlers::explain,
        crate::domains::ai::handlers::interpret,
        crate::domains::ai::handlers::optimize,
        crate::domains::ai::handlers::get_ai_config,
        crate::domains::ai::handlers::update_ai_config,
        crate::domains::ai::handlers::test_ai_config,
        crate::domains::ai::handlers::knowledge_tools,
        crate::domains::ai::handlers::knowledge_skills,
        crate::domains::ai::handlers::get_user_ai_config,
        crate::domains::ai::handlers::update_user_ai_config,
        crate::domains::ai::handlers::get_server_ai_config,
        crate::domains::ai::handlers::update_server_ai_config,
        crate::domains::ai::handlers::get_ai_config_effective,
        // clusters
        crate::domains::clusters::handlers::list_clusters,
        crate::domains::clusters::handlers::upsert_cluster,
        crate::domains::clusters::handlers::delete_cluster,
        crate::domains::clusters::handlers::probe_cluster,
        // collaboration
        crate::domains::collaboration::handlers::fork_pipeline,
        crate::domains::collaboration::handlers::share_pipeline,
        crate::domains::collaboration::handlers::import_pipeline,
        crate::domains::collaboration::handlers::get_share_landing,
        // ga4gh (WES 1.1.0, stages 1-2 — issue #1526)
        crate::domains::ga4gh::handlers::get_service_info,
        crate::domains::ga4gh::handlers::list_runs_wes,
        crate::domains::ga4gh::handlers::run_workflow,
        crate::domains::ga4gh::handlers::get_run_log,
        crate::domains::ga4gh::handlers::get_run_status_wes,
        crate::domains::ga4gh::handlers::list_tasks_wes,
        crate::domains::ga4gh::handlers::get_task_wes,
        crate::domains::ga4gh::handlers::cancel_run_wes,
        // observability
        crate::domains::observability::handlers::health,
        crate::domains::observability::handlers::system_info,
        crate::domains::observability::handlers::runtime_metrics,
        crate::domains::observability::handlers::quota_status,
        crate::domains::observability::handlers::update_quota_status,
        crate::domains::observability::handlers::get_audit_logs,
        crate::domains::observability::handlers::export_audit_chain,
        crate::domains::observability::handlers::verify_audit_chain,
        crate::domains::observability::handlers::get_webhook_config,
        crate::domains::observability::handlers::put_webhook_config,
        crate::domains::observability::handlers::hpc_status,
        crate::sse::sse_events,
        crate::sse::events_ticket,
        crate::server::openapi_json,
    ),
    components(schemas(
        crate::domains::workflow::handlers::ApiError,
        crate::sse::TicketResponse,
    ))
)]
pub struct ApiDoc;

/// Serialized specs, one per mode family, generated once per process. The
/// schema graph is fully determined by the `#[utoipa::path]` annotations
/// compiled into the binary, so regenerating per request only burns CPU.
static SPEC_HPC: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static SPEC_DEFAULT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Serialize the generated spec for `mode` to a JSON string at the root
/// mount (`servers[0].url == "/"`, served at `GET /api/openapi.json`). The
/// serialization is cached after the first call; each call clones the
/// cached string.
///
/// `/api/hpc` is mounted only in `hpc` mode (see `server::build_router`), so
/// other modes must not advertise it either — generated clients and the
/// embedded Swagger UI would otherwise call a route that answers 404.
pub fn spec_json(mode: &str) -> String {
    if mode == "hpc" {
        SPEC_HPC
            .get_or_init(|| build_spec(true, ROOT_SERVER_URL))
            .clone()
    } else {
        SPEC_DEFAULT
            .get_or_init(|| build_spec(false, ROOT_SERVER_URL))
            .clone()
    }
}

/// The `servers[0].url` value for a router mounted at `base_path`: `/` at
/// the root (`""` or `"/"`), otherwise the normalized prefix (`/oxo-flow`).
///
/// The served document's `servers` entry must match where the API is
/// actually mounted, so generated clients issue requests against the mount
/// instead of the host root (issue #1738).
pub fn server_url_for_base_path(base_path: &str) -> String {
    let normalized = crate::server::normalize_base_path(base_path);
    if normalized.is_empty() {
        ROOT_SERVER_URL.to_string()
    } else {
        normalized
    }
}

/// Serialize the generated spec for `mode` with `servers[0].url` set to the
/// served mount for `base_path`. At the root mount this is [`spec_json`];
/// under a `--base-path` prefix the prefix-aware document is cached per
/// `(mode, server url)` after the first request.
pub fn spec_json_with_base_path(mode: &str, base_path: &str) -> String {
    let server_url = server_url_for_base_path(base_path);
    if server_url == ROOT_SERVER_URL {
        return spec_json(mode);
    }
    static SPEC_BY_BASE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
    > = std::sync::OnceLock::new();
    let cache =
        SPEC_BY_BASE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .entry((mode.to_string(), server_url.clone()))
        .or_insert_with(|| build_spec(mode == "hpc", &server_url))
        .clone()
}

/// The relative server URL for a root mount.
const ROOT_SERVER_URL: &str = "/";

/// Build the spec once; `include_hpc` drops the hpc-only route for modes
/// whose router does not mount it, and `server_url` becomes the single
/// `servers` entry's `url` (relative to the served mount).
fn build_spec(include_hpc: bool, server_url: &str) -> String {
    let mut doc = ApiDoc::openapi();
    if !include_hpc {
        doc.paths.paths.remove("/api/hpc");
    }
    if let Some(server) = doc.servers.as_mut().and_then(|servers| servers.first_mut()) {
        server.url = server_url.to_string();
    }
    // The schema graph is static and known-good; serialization cannot fail.
    doc.to_json()
        .expect("generated OpenAPI spec is always serializable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_url_for_base_path_maps_root_and_prefixes() {
        assert_eq!(server_url_for_base_path(""), "/");
        assert_eq!(server_url_for_base_path("/"), "/");
        assert_eq!(server_url_for_base_path("oxo-flow"), "/oxo-flow");
        assert_eq!(server_url_for_base_path("/oxo-flow"), "/oxo-flow");
        assert_eq!(server_url_for_base_path("/oxo-flow/"), "/oxo-flow");
        assert_eq!(server_url_for_base_path("  oxo-flow/  "), "/oxo-flow");
    }
}
