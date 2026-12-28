//! Delegating `StorageBackend` wrapper with per-method fault toggles for the
//! Wave 9a fail-closed contract tests (issues #1797–#1808).
//!
//! Included with `#[path = "common/fault_backend.rs"]` only by fault-wrapper
//! test binaries — each binary gets its own process (and its own SQLite file
//! via [`super::db_url`]), so the process-global backend `OnceLock` is set
//! exactly once by [`install`].
//!
//! Fault knobs are per-method values stored in the `FaultBackend` behind an
//! `Arc` that lives beside the backend. [`install`] returns a [`FaultHandle`]
//! beside the raw pool, so a test can flip a fault between requests without
//! reinstalling the backend.

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use oxo_flow_web::infra::db::sqlite::SqliteBackend;
use oxo_flow_web::infra::db::{
    Paginated, Pagination, PipelineWriteOutcome, StorageBackend, models,
};
use oxo_flow_web::infra::quota;

/// Message the fault knobs return. Deliberately looks like a driver error so
/// assertions can prove the raw text never reaches an HTTP response body.
pub const FAULT_MESSAGE: &str = "simulated storage failure: no such table sqlx_driver_fault";

/// A per-method failure condition.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FailMode {
    /// The method always succeeds (delegates).
    Off,
    /// Every call returns `Err(FAULT_MESSAGE)`.
    Always,
    /// The Nth call (1-based) returns `Err`; other calls delegate.
    Nth(usize),
    /// Every call from the Nth (1-based) on returns `Err`; earlier calls
    /// delegate.
    FromNth(usize),
    /// `get_run` only: delegate, but return `Err` when the row's status is
    /// `"cancelled"` — lets a test fail a post-CAS re-read deterministically
    /// without counting calls.
    CancelledRow,
}

struct Knob {
    mode: Mutex<FailMode>,
    calls: AtomicUsize,
}

impl Knob {
    fn new() -> Self {
        Self {
            mode: Mutex::new(FailMode::Off),
            calls: AtomicUsize::new(0),
        }
    }

    fn set(&self, mode: FailMode) {
        *self.mode.lock().expect("knob lock") = mode;
        self.calls.store(0, Ordering::SeqCst);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Whether this call should fail; increments the call counter.
    fn should_fail(&self) -> bool {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        match *self.mode.lock().expect("knob lock") {
            FailMode::Off => false,
            FailMode::Always => true,
            FailMode::Nth(k) => n == k,
            FailMode::FromNth(k) => n >= k,
            FailMode::CancelledRow => false,
        }
    }
}

/// Handle kept by the test to toggle faults and inspect call counts.
pub struct FaultHandle {
    inner: Arc<FaultBackend>,
}

impl FaultHandle {
    /// Fail every `get_run` call.
    pub fn fail_get_run(&self, mode: FailMode) {
        self.inner.get_run.set(mode);
    }
    /// Fail `get_run` only when the delegated row's status is `cancelled`.
    pub fn fail_get_run_for_cancelled_row(&self) {
        self.inner.get_run.set(FailMode::CancelledRow);
    }
    pub fn get_run_calls(&self) -> usize {
        self.inner.get_run.calls()
    }
    pub fn fail_get_run_pid(&self, mode: FailMode) {
        self.inner.get_run_pid.set(mode);
    }
    pub fn fail_is_run_cancelled(&self, mode: FailMode) {
        self.inner.is_run_cancelled.set(mode);
    }
    pub fn fail_resolve_api_key(&self, mode: FailMode) {
        self.inner.resolve_api_key.set(mode);
    }
    pub fn fail_get_session(&self, mode: FailMode) {
        self.inner.get_session.set(mode);
    }
    pub fn fail_get_user_by_id(&self, mode: FailMode) {
        self.inner.get_user_by_id.set(mode);
    }
    pub fn fail_get_template(&self, mode: FailMode) {
        self.inner.get_template.set(mode);
    }
    pub fn fail_get_latest_terminal_run_for_pipeline(&self, mode: FailMode) {
        self.inner.get_latest_terminal_run_for_pipeline.set(mode);
    }
    pub fn fail_get_ai_provider_config(&self, mode: FailMode) {
        self.inner.get_ai_provider_config.set(mode);
    }
    pub fn get_ai_provider_config_calls(&self) -> usize {
        self.inner.get_ai_provider_config.calls()
    }
    pub fn fail_get_webhook_config(&self, mode: FailMode) {
        self.inner.get_webhook_config.set(mode);
    }
    /// Make `get_user_by_id` return `Ok(None)` (row genuinely missing) while
    /// delegating everything else — models a deleted owner.
    pub fn user_lookup_returns_none(&self, on: bool) {
        self.inner.user_lookup_none.store(on, Ordering::SeqCst);
    }
    /// Clear every fault knob (healthy backend).
    pub fn clear_all(&self) {
        self.inner.get_run.set(FailMode::Off);
        self.inner.get_run_pid.set(FailMode::Off);
        self.inner.is_run_cancelled.set(FailMode::Off);
        self.inner.resolve_api_key.set(FailMode::Off);
        self.inner.get_session.set(FailMode::Off);
        self.inner.get_user_by_id.set(FailMode::Off);
        self.inner.get_template.set(FailMode::Off);
        self.inner
            .get_latest_terminal_run_for_pipeline
            .set(FailMode::Off);
        self.inner.get_ai_provider_config.set(FailMode::Off);
        self.inner.get_webhook_config.set(FailMode::Off);
        self.inner.user_lookup_none.store(false, Ordering::SeqCst);
    }
}

pub struct FaultBackend {
    inner: Arc<SqliteBackend>,
    get_run: Knob,
    get_run_pid: Knob,
    is_run_cancelled: Knob,
    resolve_api_key: Knob,
    get_session: Knob,
    get_user_by_id: Knob,
    get_template: Knob,
    get_latest_terminal_run_for_pipeline: Knob,
    get_ai_provider_config: Knob,
    get_webhook_config: Knob,
    user_lookup_none: AtomicBool,
}

impl FaultBackend {
    pub fn new(inner: Arc<SqliteBackend>) -> Self {
        Self {
            inner,
            get_run: Knob::new(),
            get_run_pid: Knob::new(),
            is_run_cancelled: Knob::new(),
            resolve_api_key: Knob::new(),
            get_session: Knob::new(),
            get_user_by_id: Knob::new(),
            get_template: Knob::new(),
            get_latest_terminal_run_for_pipeline: Knob::new(),
            get_ai_provider_config: Knob::new(),
            get_webhook_config: Knob::new(),
            user_lookup_none: AtomicBool::new(false),
        }
    }
}

/// Build the backend for a dedicated fault-test binary: open the per-pid
/// scratch SQLite database, run the production schema bootstrap, and install
/// a [`FaultBackend`] as the process-global backend.
///
/// Returns the fault handle and the raw pool (for seeding rows).
///
/// Call at most once per process: the global backend is a `OnceLock` (first
/// install wins) and the SQLite pool registry is process-wide. Binaries with
/// several tests share one install through [`install_once`].
pub async fn install(db_url: &str) -> (FaultHandle, sqlx::SqlitePool) {
    let inner = SqliteBackend::new(db_url).await.expect("sqlite backend");
    inner.init().await.expect("sqlite schema init");
    let pool = inner.inner_pool().clone();
    let backend = Arc::new(FaultBackend::new(Arc::new(inner)));
    let handle = FaultHandle {
        inner: backend.clone(),
    };
    oxo_flow_web::infra::db::set_global_backend(backend);
    (handle, pool)
}

/// Process-wide [`install`] for binaries with more than one test: every test
/// gets the same handle and pool, so the fault knobs it toggles are the ones
/// the installed backend consults. Tests must serialize their knob use
/// (for example with a `tokio::sync::Mutex`) because the shared backend is
/// process-global.
pub async fn install_once(db_url: &str) -> &'static (FaultHandle, sqlx::SqlitePool) {
    static CELL: tokio::sync::OnceCell<(FaultHandle, sqlx::SqlitePool)> =
        tokio::sync::OnceCell::const_new();
    CELL.get_or_init(|| install(db_url)).await
}

#[async_trait]
impl StorageBackend for FaultBackend {
    async fn get_user_by_id(&self, id: &str) -> Result<Option<models::UserRow>, String> {
        if self.get_user_by_id.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        if self.user_lookup_none.load(Ordering::SeqCst) {
            return Ok(None);
        }
        self.inner.get_user_by_id(id).await
    }

    async fn get_run(&self, id: &str) -> Result<Option<models::RunRow>, String> {
        let mode = *self.get_run.mode.lock().expect("knob lock");
        if mode == FailMode::CancelledRow {
            self.get_run.calls.fetch_add(1, Ordering::SeqCst);
            let row = self.inner.get_run(id).await?;
            if row.as_ref().is_some_and(|r| r.status == "cancelled") {
                return Err(FAULT_MESSAGE.to_string());
            }
            return Ok(row);
        }
        if self.get_run.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.get_run(id).await
    }

    async fn get_run_pid(&self, id: &str) -> Result<Option<i64>, String> {
        if self.get_run_pid.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.get_run_pid(id).await
    }

    async fn is_run_cancelled(&self, id: &str) -> Result<bool, String> {
        if self.is_run_cancelled.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.is_run_cancelled(id).await
    }

    async fn get_session(&self, token: &str) -> Result<Option<models::SessionRow>, String> {
        if self.get_session.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.get_session(token).await
    }

    async fn get_template(&self, id: &str) -> Result<Option<models::TemplateRow>, String> {
        if self.get_template.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.get_template(id).await
    }

    async fn get_ai_provider_config(
        &self,
        user_id: Option<&str>,
    ) -> Result<Option<models::AiProviderConfigRow>, String> {
        if self.get_ai_provider_config.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.get_ai_provider_config(user_id).await
    }

    async fn get_webhook_config(&self) -> Result<Option<models::WebhookConfigRow>, String> {
        if self.get_webhook_config.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.get_webhook_config().await
    }

    async fn get_latest_terminal_run_for_pipeline(
        &self,
        pipeline_id: &str,
    ) -> Result<Option<(String, Option<String>)>, String> {
        if self.get_latest_terminal_run_for_pipeline.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner
            .get_latest_terminal_run_for_pipeline(pipeline_id)
            .await
    }

    async fn resolve_api_key(
        &self,
        key_hash: &str,
        touched_at: &str,
    ) -> Result<Option<(String, String)>, String> {
        if self.resolve_api_key.should_fail() {
            return Err(FAULT_MESSAGE.to_string());
        }
        self.inner.resolve_api_key(key_hash, touched_at).await
    }

    // ---- remaining StorageBackend methods: pure delegation ----
    async fn init(&self) -> Result<(), String> {
        self.inner.init().await
    }
    async fn health(&self) -> Result<bool, String> {
        self.inner.health().await
    }
    async fn create_user(
        &self,
        username: &str,
        role: &str,
        password_hash: Option<&str>,
    ) -> Result<models::UserRow, String> {
        self.inner.create_user(username, role, password_hash).await
    }
    async fn get_user_by_username(
        &self,
        username: &str,
    ) -> Result<Option<models::UserRow>, String> {
        self.inner.get_user_by_username(username).await
    }
    async fn list_users(&self) -> Result<Vec<models::UserRow>, String> {
        self.inner.list_users().await
    }
    async fn delete_user(&self, id: &str) -> Result<(), String> {
        self.inner.delete_user(id).await
    }
    async fn save_pipeline(&self, p: &models::PipelineRow) -> Result<models::PipelineRow, String> {
        self.inner.save_pipeline(p).await
    }
    async fn create_pipeline_with_revision(&self, p: &models::PipelineRow) -> Result<(), String> {
        self.inner.create_pipeline_with_revision(p).await
    }
    async fn update_pipeline_cas(
        &self,
        p: &models::PipelineRow,
        expected_revision: Option<i64>,
        snapshot: Option<&models::RevisionSnapshot<'_>>,
    ) -> Result<PipelineWriteOutcome, String> {
        self.inner
            .update_pipeline_cas(p, expected_revision, snapshot)
            .await
    }
    async fn get_pipeline(&self, id: &str) -> Result<Option<models::PipelineRow>, String> {
        self.inner.get_pipeline(id).await
    }
    async fn list_pipelines(
        &self,
        user_id: &str,
        pagination: Pagination,
    ) -> Result<Paginated<models::PipelineRow>, String> {
        self.inner.list_pipelines(user_id, pagination).await
    }
    async fn delete_pipeline(&self, id: &str) -> Result<(), String> {
        self.inner.delete_pipeline(id).await
    }
    async fn create_run(&self, run: &models::RunRow) -> Result<models::RunRow, String> {
        self.inner.create_run(run).await
    }
    async fn create_run_if_workdir_idle(&self, run: &models::RunRow) -> Result<bool, String> {
        self.inner.create_run_if_workdir_idle(run).await
    }
    async fn create_run_if_pipeline_idle(&self, run: &models::RunRow) -> Result<bool, String> {
        self.inner.create_run_if_pipeline_idle(run).await
    }
    async fn update_run_status(&self, id: &str, status: &str, phase: &str) -> Result<(), String> {
        self.inner.update_run_status(id, status, phase).await
    }
    async fn live_run_for_workdir(
        &self,
        workdir: &str,
        exclude_run_id: &str,
    ) -> Result<Option<String>, String> {
        self.inner
            .live_run_for_workdir(workdir, exclude_run_id)
            .await
    }
    async fn list_runs(
        &self,
        user_id: &str,
        pagination: Pagination,
    ) -> Result<Paginated<models::RunRow>, String> {
        self.inner.list_runs(user_id, pagination).await
    }
    async fn mark_run_running(&self, id: &str, started_at: &str) -> Result<bool, String> {
        self.inner.mark_run_running(id, started_at).await
    }
    async fn update_run_pid(&self, id: &str, pid: i64) -> Result<(), String> {
        self.inner.update_run_pid(id, pid).await
    }
    async fn record_run_terminal(
        &self,
        id: &str,
        status: &str,
        phase: &str,
        finished_at: &str,
    ) -> Result<bool, String> {
        self.inner
            .record_run_terminal(id, status, phase, finished_at)
            .await
    }
    async fn transition_run_status(
        &self,
        id: &str,
        from: &[&str],
        to: &str,
        phase: &str,
    ) -> Result<bool, String> {
        self.inner.transition_run_status(id, from, to, phase).await
    }
    async fn record_artifacts_incomplete(&self, id: &str, reason: &str) -> Result<bool, String> {
        self.inner.record_artifacts_incomplete(id, reason).await
    }
    async fn delete_run(&self, id: &str) -> Result<(), String> {
        self.inner.delete_run(id).await
    }
    async fn count_runs_by_status(
        &self,
        user_id: Option<&str>,
    ) -> Result<Vec<(String, i64)>, String> {
        self.inner.count_runs_by_status(user_id).await
    }
    async fn list_runs_cursor(
        &self,
        filters: &models::RunFilters,
    ) -> Result<models::CursorPage<models::RunRow>, String> {
        self.inner.list_runs_cursor(filters).await
    }
    async fn upsert_run_node(&self, node: &models::RunNodeRow) -> Result<(), String> {
        self.inner.upsert_run_node(node).await
    }
    async fn list_run_nodes(&self, run_id: &str) -> Result<Vec<models::RunNodeRow>, String> {
        self.inner.list_run_nodes(run_id).await
    }
    async fn get_cluster(&self, id: &str) -> Result<Option<models::ClusterRow>, String> {
        self.inner.get_cluster(id).await
    }
    async fn create_session(
        &self,
        user_id: &str,
        token: &str,
        expires_at: &str,
    ) -> Result<(), String> {
        self.inner.create_session(user_id, token, expires_at).await
    }
    async fn delete_session(&self, token: &str) -> Result<u64, String> {
        self.inner.delete_session(token).await
    }
    async fn cleanup_expired_sessions(&self) -> Result<u64, String> {
        self.inner.cleanup_expired_sessions().await
    }
    async fn list_templates(&self) -> Result<Vec<models::TemplateRow>, String> {
        self.inner.list_templates().await
    }
    async fn save_template(&self, t: &models::TemplateRow) -> Result<models::TemplateRow, String> {
        self.inner.save_template(t).await
    }
    async fn delete_template(&self, id: &str) -> Result<(), String> {
        self.inner.delete_template(id).await
    }
    async fn create_share(&self, share: &models::ShareRow) -> Result<models::ShareRow, String> {
        self.inner.create_share(share).await
    }
    async fn get_share_by_token(&self, token: &str) -> Result<Option<models::ShareRow>, String> {
        self.inner.get_share_by_token(token).await
    }
    async fn list_shares(&self, pipeline_id: &str) -> Result<Vec<models::ShareRow>, String> {
        self.inner.list_shares(pipeline_id).await
    }
    async fn revoke_share(&self, id: &str) -> Result<(), String> {
        self.inner.revoke_share(id).await
    }
    async fn log_action(&self, user_id: &str, action: &str, target: &str) -> Result<(), String> {
        self.inner.log_action(user_id, action, target).await
    }
    async fn save_ai_provider_config(
        &self,
        config: &models::AiProviderConfigRow,
        preserve_api_key: bool,
    ) -> Result<models::AiProviderConfigRow, String> {
        self.inner
            .save_ai_provider_config(config, preserve_api_key)
            .await
    }
    async fn create_api_key(&self, key: &models::ApiKeyRow) -> Result<models::ApiKeyRow, String> {
        self.inner.create_api_key(key).await
    }
    async fn list_api_keys(&self, user_id: &str) -> Result<Vec<models::ApiKeyRow>, String> {
        self.inner.list_api_keys(user_id).await
    }
    async fn revoke_api_key(&self, id: &str, user_id: &str) -> Result<bool, String> {
        self.inner.revoke_api_key(id, user_id).await
    }
    async fn delete_api_keys_for_user(&self, user_id: &str) -> Result<u64, String> {
        self.inner.delete_api_keys_for_user(user_id).await
    }
    async fn store_oauth_state(
        &self,
        state: &str,
        provider: &str,
        redirect_uri: &str,
        binding_hash: &str,
        created_at: &str,
    ) -> Result<(), String> {
        self.inner
            .store_oauth_state(state, provider, redirect_uri, binding_hash, created_at)
            .await
    }
    async fn consume_oauth_state(
        &self,
        state: &str,
    ) -> Result<Option<models::OAuthStateRow>, String> {
        self.inner.consume_oauth_state(state).await
    }
    async fn cleanup_stale_oauth_states(&self, older_than: &str) -> Result<u64, String> {
        self.inner.cleanup_stale_oauth_states(older_than).await
    }
    async fn ensure_env_user(
        &self,
        username: &str,
        role: &str,
    ) -> Result<Option<(String, String)>, String> {
        self.inner.ensure_env_user(username, role).await
    }
    async fn ensure_oauth_user(
        &self,
        oauth_user_id: &str,
        oauth_username: &str,
        fallback_username: &str,
    ) -> Result<String, String> {
        self.inner
            .ensure_oauth_user(oauth_user_id, oauth_username, fallback_username)
            .await
    }
    async fn log_action_with_metadata(
        &self,
        user_id: &str,
        action: &str,
        target: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        self.inner
            .log_action_with_metadata(user_id, action, target, metadata)
            .await
    }
    async fn record_audit_log(
        &self,
        user_id: &str,
        action: &str,
        target: &str,
        result: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        self.inner
            .record_audit_log(user_id, action, target, result, metadata)
            .await
    }
    async fn begin_audit_intent(
        &self,
        id: &str,
        user_id: &str,
        action: &str,
        target: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        self.inner
            .begin_audit_intent(id, user_id, action, target, metadata)
            .await
    }
    async fn finalize_audit_intent(
        &self,
        id: &str,
        result: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        self.inner.finalize_audit_intent(id, result, metadata).await
    }
    async fn list_audit_logs(
        &self,
        cutoff: &str,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<models::AuditLogRow>, i64), String> {
        self.inner.list_audit_logs(cutoff, limit, offset).await
    }
    async fn list_recent_audit_logs(&self, limit: u32) -> Result<Vec<models::AuditLogRow>, String> {
        self.inner.list_recent_audit_logs(limit).await
    }
    async fn audit_chain_snapshot(&self) -> Result<models::AuditChainSnapshot, String> {
        self.inner.audit_chain_snapshot().await
    }
    async fn get_run_metrics(&self) -> Result<(i64, u64), String> {
        self.inner.get_run_metrics().await
    }
    async fn save_webhook_config(
        &self,
        url: &str,
        secret: Option<&str>,
        enabled: bool,
        events: &str,
        signature_scheme: &str,
    ) -> Result<(), String> {
        self.inner
            .save_webhook_config(url, secret, enabled, events, signature_scheme)
            .await
    }
    async fn is_chat_session_writable(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<bool, String> {
        self.inner
            .is_chat_session_writable(session_id, user_id)
            .await
    }
    async fn save_chat_user_message(
        &self,
        session_id: &str,
        user_id: &str,
        title: &str,
        message: &str,
    ) -> Result<bool, String> {
        self.inner
            .save_chat_user_message(session_id, user_id, title, message)
            .await
    }
    async fn save_chat_assistant_message(
        &self,
        session_id: &str,
        user_id: &str,
        content: &str,
    ) -> Result<bool, String> {
        self.inner
            .save_chat_assistant_message(session_id, user_id, content)
            .await
    }
    async fn list_chat_sessions(
        &self,
        user_id: &str,
        limit: u32,
    ) -> Result<Vec<models::ChatSessionRow>, String> {
        self.inner.list_chat_sessions(user_id, limit).await
    }
    async fn list_clusters(&self) -> Result<Vec<models::ClusterRow>, String> {
        self.inner.list_clusters().await
    }
    async fn save_cluster(
        &self,
        cluster: &models::ClusterRow,
        clear_ssh_key: bool,
    ) -> Result<(), String> {
        self.inner.save_cluster(cluster, clear_ssh_key).await
    }
    async fn delete_cluster(&self, id: &str) -> Result<bool, String> {
        self.inner.delete_cluster(id).await
    }
    async fn record_pipeline_revision(
        &self,
        pipeline_id: &str,
        user_id: &str,
        version: &str,
        toml_content: &str,
    ) -> Result<(), String> {
        self.inner
            .record_pipeline_revision(pipeline_id, user_id, version, toml_content)
            .await
    }
    async fn list_pipeline_revisions(
        &self,
        pipeline_id: &str,
        limit: u32,
    ) -> Result<Vec<models::PipelineRevisionRow>, String> {
        self.inner.list_pipeline_revisions(pipeline_id, limit).await
    }
    async fn get_pipeline_revision(
        &self,
        pipeline_id: &str,
        revision_id: &str,
    ) -> Result<Option<models::PipelineRevisionRow>, String> {
        self.inner
            .get_pipeline_revision(pipeline_id, revision_id)
            .await
    }
    async fn search_pipelines(
        &self,
        query: &str,
        user_id: Option<&str>,
        is_admin: bool,
        limit: u32,
    ) -> Result<Vec<models::PipelineRow>, String> {
        self.inner
            .search_pipelines(query, user_id, is_admin, limit)
            .await
    }
    async fn list_pipelines_visible(
        &self,
        user_id: &str,
        is_admin: bool,
        limit: u32,
    ) -> Result<Vec<models::PipelineRow>, String> {
        self.inner
            .list_pipelines_visible(user_id, is_admin, limit)
            .await
    }
    async fn quota_admit(
        &self,
        run_id: &str,
        user_id: &str,
        threads: u32,
        memory_mb: u64,
        limits: &quota::QuotaConfig,
        now_ms: i64,
    ) -> Result<(bool, quota::QuotaUsage), String> {
        self.inner
            .quota_admit(run_id, user_id, threads, memory_mb, limits, now_ms)
            .await
    }
    async fn quota_release(&self, run_id: &str) -> Result<bool, String> {
        self.inner.quota_release(run_id).await
    }
    async fn quota_usage(&self, user_id: &str, now_ms: i64) -> Result<quota::QuotaUsage, String> {
        self.inner.quota_usage(user_id, now_ms).await
    }
    async fn save_quota_config(&self, config: &quota::QuotaConfig) -> Result<(), String> {
        self.inner.save_quota_config(config).await
    }
    async fn load_quota_config(&self) -> Result<Option<quota::QuotaConfig>, String> {
        self.inner.load_quota_config().await
    }
    async fn quota_stale_reservations(&self) -> Result<Vec<String>, String> {
        self.inner.quota_stale_reservations().await
    }
    async fn claim_run_owner(
        &self,
        run_id: &str,
        instance_id: &str,
        heartbeat_at: &str,
        stale_before: &str,
    ) -> Result<bool, String> {
        self.inner
            .claim_run_owner(run_id, instance_id, heartbeat_at, stale_before)
            .await
    }
    async fn heartbeat_runs(
        &self,
        instance_id: &str,
        run_ids: &[String],
        heartbeat_at: &str,
    ) -> Result<u64, String> {
        self.inner
            .heartbeat_runs(instance_id, run_ids, heartbeat_at)
            .await
    }
    async fn stale_run_leases(
        &self,
        cutoff: &str,
        limit: u32,
    ) -> Result<Vec<models::StaleRunLease>, String> {
        self.inner.stale_run_leases(cutoff, limit).await
    }
}
