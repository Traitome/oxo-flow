use async_trait::async_trait;
use sqlx::SqlitePool;
use sqlx::sqlite::SqlitePoolOptions;
use std::sync::OnceLock;
use uuid::Uuid;

use super::models::{self, SqlPlaceholder};
use super::sql::{clusters as cluster_sql, quota as quota_sql, runs as run_sql};
use super::{Paginated, Pagination, StorageBackend};

/// Global SQLite connection pool for backward compatibility.
static DB_POOL: OnceLock<SqlitePool> = OnceLock::new();

/// Initialize the global pool and run schema migrations.
///
/// Can safely be called multiple times — subsequent calls are no-ops.
pub async fn init_pool(database_url: &str) -> Result<(), String> {
    // Serialize concurrent callers — the runs-table migration drops and
    // renames tables, which must not interleave with another init.
    static INIT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INIT_LOCK.lock().await;

    if DB_POOL.get().is_some() {
        return Ok(());
    }
    // Transient filesystem errors (SQLITE_IOERR) happen on busy ephemeral
    // disks (CI runners under parallel test load); retry a few times before
    // giving up.
    let mut last_err = String::new();
    for attempt in 1..=3 {
        match SqliteBackend::new(database_url).await {
            Ok(backend) => match backend.init().await {
                Ok(()) => {
                    let _ = DB_POOL.set(backend.pool.clone());
                    super::set_global_backend(std::sync::Arc::new(backend));
                    return Ok(());
                }
                Err(e) => last_err = e,
            },
            Err(e) => last_err = e,
        }
        tokio::time::sleep(std::time::Duration::from_millis(100 * attempt as u64)).await;
    }
    Err(format!(
        "Failed to initialize database after 3 attempts: {last_err}"
    ))
}

/// Obtain a reference to the global pool.
///
/// # Panics
/// Panics if `init_pool` has not been called yet.
pub fn pool() -> &'static SqlitePool {
    DB_POOL
        .get()
        .expect("DB pool not initialized — call init_pool() first")
}

/// Try to obtain a reference to the global pool, returning None if not initialized.
pub fn try_pool() -> Result<&'static SqlitePool, String> {
    DB_POOL
        .get()
        .ok_or_else(|| "DB pool not initialized — call init_pool() first".to_string())
}

/// SQLite-backed implementation of [`StorageBackend`].
#[derive(Debug, Clone)]
pub struct SqliteBackend {
    pool: SqlitePool,
}

/// Insert a queued run row only while no live run holds the same value of
/// `guard`. Returns `false` when a live run does — the insert is
/// rejected, not queued behind it. One statement, so concurrent callers
/// serialize on the SQLite write lock instead of racing a read-check-then-
/// insert window. Used for the workdir claim (ad-hoc initial runs, retry,
/// resume) and the saved-pipeline claim (initial runs; audit RB-02).
async fn insert_run_guarded(
    pool: &SqlitePool,
    run: &models::RunRow,
    guard: run_sql::RunGuardColumn,
    guard_value: Option<&str>,
) -> Result<bool, String> {
    // The only interpolated pieces are this module's constants and the guard
    // column NAME (an exhaustive internal enum); all values stay bound.
    let result = sqlx::query(sqlx::AssertSqlSafe(run_sql::guarded_run_insert_sql(
        SqlPlaceholder::QuestionMark,
        guard,
    )))
    .bind(&run.id)
    .bind(&run.user_id)
    .bind(&run.pipeline_id)
    .bind(&run.pipeline_snapshot)
    .bind(&run.workflow_name)
    .bind(&run.status)
    .bind(&run.phase)
    .bind(run.dry_run)
    .bind(run.pid)
    .bind(&run.workdir)
    .bind(&run.config_overrides)
    .bind(&run.artifacts_incomplete)
    .bind(&run.cluster_id)
    .bind(&run.started_at)
    .bind(&run.finished_at)
    .bind(&run.created_at)
    // Owner lease (issue #1402): the inserting process owns the run from
    // the first instant, so a crash before the spawn cannot strand it
    // unowned.
    .bind(crate::infra::run_lease::instance_id())
    .bind(crate::infra::run_lease::heartbeat_timestamp())
    .bind(guard_value)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(result.rows_affected() == 1)
}

/// Insert a queued run row only while its workdir has no live run
/// (`queued`/`running`/`paused`). Returns `false` when a live run holds
/// the workdir — the insert is rejected, not queued behind it. One
/// statement, so concurrent retry/resume requests serialize on the
/// SQLite write lock instead of racing the read-check-then-insert
/// window that let two CLIs onto one checkpoint.
pub async fn create_run_if_workdir_idle(
    pool: &SqlitePool,
    run: &models::RunRow,
) -> Result<bool, String> {
    insert_run_guarded(
        pool,
        run,
        run_sql::RunGuardColumn::Workdir,
        run.workdir.as_deref(),
    )
    .await
}

/// Insert a queued run row only while the same saved pipeline has no live
/// run. Initial runs of one saved pipeline are admitted one at a time
/// (audit RB-02); each admitted run gets its own immutable workdir, so
/// this guard is about a linear run history, not file safety.
pub async fn create_run_if_pipeline_idle(
    pool: &SqlitePool,
    run: &models::RunRow,
) -> Result<bool, String> {
    let pipeline_id = run
        .pipeline_id
        .as_deref()
        .ok_or_else(|| "pipeline guard requires run.pipeline_id".to_string())?;
    insert_run_guarded(
        pool,
        run,
        run_sql::RunGuardColumn::PipelineId,
        Some(pipeline_id),
    )
    .await
}

impl SqliteBackend {
    /// Create a new `SqliteBackend` with a connection pool.
    ///
    /// For in-memory databases (`:memory:`) the pool uses a single persistent
    /// connection so that all queries share the same schema and data.
    /// Otherwise the pool is configured with up to 5 connections.
    pub async fn new(database_url: &str) -> Result<Self, String> {
        // Create the database file if missing — `SqlitePoolOptions::connect`
        // only opens an existing file (code 14 otherwise). The legacy boot
        // layer used to do this before delegating here.
        use sqlx::migrate::MigrateDatabase;
        if !sqlx::Sqlite::database_exists(database_url)
            .await
            .unwrap_or(false)
        {
            sqlx::Sqlite::create_database(database_url)
                .await
                .map_err(|e| e.to_string())?;
        }
        let is_memory = database_url.contains(":memory:");
        // Deliberately keep sqlx's default acquire timeout for SQLite: the
        // measured #1402 hang was a remote PostgreSQL pool, while a local
        // SQLite pool under parallel test load legitimately waits several
        // seconds for one of its five connections (a 5 s bound made the
        // suite flaky). The /api/health probe has its own 4 s bound for
        // both backends.
        let mut opts = SqlitePoolOptions::new().max_connections(if is_memory { 1 } else { 5 });
        if is_memory {
            opts = opts
                .min_connections(1)
                .idle_timeout(None)
                .max_lifetime(None);
        }
        let pool = opts
            .connect(database_url)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Self { pool })
    }

    /// Return a reference to the inner pool.
    pub fn inner_pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Construct a `SqliteBackend` from an existing connection pool.
    pub fn from_pool(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Pin the admission invariant "at most one LIVE run per saved pipeline
    /// and per workdir" with partial unique indexes (audit RB-02).
    ///
    /// Runs after every table migration so the legacy `runs` rebuild cannot
    /// drop the indexes. A pre-#1130 database (PostgreSQL could race the old
    /// `NOT EXISTS` check under READ COMMITTED) may already hold two live
    /// rows for one scope; those rows are demoted to `failed` — keeping the
    /// earliest, exactly like the system-template dedup above — so the
    /// indexes can be created without discarding run history. A clean
    /// database demotes nothing.
    async fn create_admission_indexes(&self) -> Result<(), String> {
        let demoted_pipeline = sqlx::query(
            r#"UPDATE runs
                  SET status = 'failed', phase = 'failed',
                      finished_at = COALESCE(finished_at, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
                WHERE status IN ('queued', 'running', 'paused')
                  AND pipeline_id IS NOT NULL
                  AND id NOT IN (
                      SELECT id FROM (
                          SELECT id,
                                 ROW_NUMBER() OVER (
                                     PARTITION BY pipeline_id ORDER BY created_at, id
                                 ) AS rn
                            FROM runs
                           WHERE status IN ('queued', 'running', 'paused')
                             AND pipeline_id IS NOT NULL
                      ) ranked
                     WHERE rn = 1
                  )"#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("admission migration (pipeline demote): {e}"))?
        .rows_affected();

        let demoted_workdir = sqlx::query(
            r#"UPDATE runs
                  SET status = 'failed', phase = 'failed',
                      finished_at = COALESCE(finished_at, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
                WHERE status IN ('queued', 'running', 'paused')
                  AND workdir IS NOT NULL
                  AND id NOT IN (
                      SELECT id FROM (
                          SELECT id,
                                 ROW_NUMBER() OVER (
                                     PARTITION BY workdir ORDER BY created_at, id
                                 ) AS rn
                            FROM runs
                           WHERE status IN ('queued', 'running', 'paused')
                             AND workdir IS NOT NULL
                      ) ranked
                     WHERE rn = 1
                  )"#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("admission migration (workdir demote): {e}"))?
        .rows_affected();

        if demoted_pipeline + demoted_workdir > 0 {
            tracing::warn!(
                "admission migration demoted {demoted_pipeline} duplicate live pipeline run(s) \
                 and {demoted_workdir} duplicate live workdir run(s) to 'failed'"
            );
        }

        sqlx::query(
            r#"
            CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_live_pipeline
                ON runs(pipeline_id)
             WHERE status IN ('queued', 'running', 'paused') AND pipeline_id IS NOT NULL;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_live_workdir
                ON runs(workdir)
             WHERE status IN ('queued', 'running', 'paused') AND workdir IS NOT NULL;
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("admission indexes: {e}"))?;
        Ok(())
    }

    fn now() -> String {
        chrono::Utc::now().to_rfc3339()
    }

    /// Open the serialized write transaction every audit-chain append uses.
    ///
    /// `BEGIN IMMEDIATE` takes the SQLite write lock up front, so two appenders
    /// cannot both read the head at seq N and then race to insert N+1. The
    /// pool's 5 s busy timeout makes the loser wait instead of failing.
    async fn begin_audit_chain_transaction(
        &self,
    ) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, String> {
        self.pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| format!("audit chain BEGIN IMMEDIATE: {e}"))
    }

    /// Read the chain cursor inside `tx`.
    async fn audit_chain_head_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    ) -> Result<oxo_flow_core::audit_chain::AuditChainHead, String> {
        let row: models::AuditChainHeadRow =
            sqlx::query_as("SELECT seq, hash FROM audit_chain_head WHERE id = 1")
                .fetch_one(&mut **tx)
                .await
                .map_err(|e| format!("read audit chain head: {e}"))?;
        row.into_head()
    }

    /// Append one event and advance the head. The caller already holds the
    /// serialized write transaction opened by
    /// [`Self::begin_audit_chain_transaction`].
    async fn append_audit_chain_event(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        append: oxo_flow_core::audit_chain::AuditChainAppend<'_>,
    ) -> Result<(), String> {
        use oxo_flow_core::audit_chain::{AuditChainAppend, build_event};
        let head = Self::audit_chain_head_in_tx(tx).await?;
        let event = build_event(AuditChainAppend {
            seq: head.seq + 1,
            prev_hash: &head.hash,
            ..append
        });
        sqlx::query(
            "INSERT INTO audit_chain (seq, audit_id, phase, user_id, action, target, result, \
             metadata, timestamp, prev_hash, hash) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(event.seq as i64)
        .bind(&event.audit_id)
        .bind(&event.phase)
        .bind(&event.user_id)
        .bind(&event.action)
        .bind(&event.target)
        .bind(&event.result)
        .bind(event.metadata_text())
        .bind(&event.timestamp)
        .bind(&event.prev_hash)
        .bind(&event.hash)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("append audit chain event: {e}"))?;

        // The guard would only fail if the head moved inside a transaction
        // that holds the SQLite write lock — a logic error, never a race.
        let advanced =
            sqlx::query("UPDATE audit_chain_head SET seq = ?, hash = ? WHERE id = 1 AND seq = ?")
                .bind(event.seq as i64)
                .bind(&event.hash)
                .bind(head.seq as i64)
                .execute(&mut **tx)
                .await
                .map_err(|e| format!("advance audit chain head: {e}"))?;
        if advanced.rows_affected() != 1 {
            return Err("audit chain head moved under a serialized append".into());
        }
        Ok(())
    }

    /// Idempotent column migration: add `column` to `table` if missing.
    ///
    /// The duplicate-column error from a re-run migration is the expected
    /// no-op and stays silent; any other failure (locked DB, disk error) is
    /// logged — swallowing it would make a genuinely failed migration
    /// indistinguishable from the no-op and silently skip the upgrade.
    async fn add_column_if_missing(&self, table: &str, column: &str) {
        let sql = format!("ALTER TABLE {table} ADD COLUMN {column}");
        if let Err(e) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await
        {
            let is_duplicate = e
                .as_database_error()
                .map(|d| d.message().contains("duplicate column name"))
                .unwrap_or(false);
            if !is_duplicate {
                tracing::warn!("schema migration: failed to add {table}.{column}: {e}");
            }
        }
    }

    /// Insert one `pipeline_revisions` row on `conn` and prune that
    /// pipeline's history to the newest 50 — ONE definition shared by the
    /// create write, the compare-and-swap write, and the standalone
    /// `record_pipeline_revision` (issue #1136), so the retention rule can
    /// never drift between paths.
    ///
    /// The caller owns the connection/transaction: every call site runs this
    /// inside a transaction so the snapshot and the pipeline write commit or
    /// roll back together.
    async fn insert_revision_row(
        conn: &mut sqlx::SqliteConnection,
        pipeline_id: &str,
        user_id: &str,
        version: &str,
        toml_content: &str,
        created_at: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO pipeline_revisions (id, pipeline_id, user_id, version, toml_content, created_at)              VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(pipeline_id)
        .bind(user_id)
        .bind(version)
        .bind(toml_content)
        .bind(created_at)
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "DELETE FROM pipeline_revisions WHERE pipeline_id = ? AND id NOT IN              (SELECT id FROM pipeline_revisions WHERE pipeline_id = ?               ORDER BY created_at DESC, id DESC LIMIT 50)",
        )
        .bind(pipeline_id)
        .bind(pipeline_id)
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;

        Ok(())
    }

    /// Rebuild the legacy `runs` table (where `pipeline_id` is NOT NULL)
    /// with the current nullable schema, normalizing invalid '' values.
    /// SQLite cannot relax a NOT NULL constraint in place. Individual
    /// statements (no multi-statement batches — unsupported by sqlx).
    async fn rebuild_runs_table(&self) -> Result<(), String> {
        // Run every statement on ONE dedicated connection: with a pool, DDL
        // statements can land on different connections, and a connection
        // with a stale schema cache fails the rename with "there is already
        // another table or index with this name".
        let mut conn = self.pool.acquire().await.map_err(|e| e.to_string())?;
        sqlx::query("PRAGMA foreign_keys=OFF")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            r#"CREATE TABLE runs_migrated (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                pipeline_id TEXT,
                pipeline_snapshot TEXT NOT NULL,
                workflow_name TEXT,
                status TEXT NOT NULL DEFAULT 'queued',
                phase TEXT NOT NULL DEFAULT 'parsing',
                dry_run INTEGER NOT NULL DEFAULT 0,
                pid INTEGER,
                workdir TEXT,
                config_overrides TEXT,
                artifacts_incomplete TEXT,
                cluster_id TEXT,
                started_at TEXT,
                finished_at TEXT,
                created_at TEXT NOT NULL,
                owner_instance TEXT,
                heartbeat_at TEXT,
                FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
                FOREIGN KEY (pipeline_id) REFERENCES pipelines(id) ON DELETE CASCADE)"#,
        )
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            r#"INSERT INTO runs_migrated
                (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at)
                SELECT id, user_id, NULLIF(pipeline_id, ''), pipeline_snapshot, NULL, status, phase, 0, pid, workdir, NULL, NULL, NULL, started_at, finished_at, created_at, owner_instance, heartbeat_at
                FROM runs"#,
        )
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query("DROP TABLE runs")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("ALTER TABLE runs_migrated RENAME TO runs")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("PRAGMA foreign_keys=ON")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Rebuild a legacy `users` table (where `os_user` is NOT NULL) with the
    /// current nullable schema (issue #1723). DB-created password accounts
    /// and the audit viewer's synthetic rows carry no OS user (`os_user`
    /// NULL); SQLite cannot relax a NOT NULL constraint in place, so the
    /// table is rebuilt copying every row as-is. Same single-connection
    /// `foreign_keys=OFF` pattern as [`Self::rebuild_runs_table`]; the
    /// `username UNIQUE` and `id` primary-key constraints are recreated.
    async fn rebuild_users_table(&self) -> Result<(), String> {
        let mut conn = self.pool.acquire().await.map_err(|e| e.to_string())?;
        sqlx::query("PRAGMA foreign_keys=OFF")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            r#"CREATE TABLE users_migrated (
                id TEXT PRIMARY KEY,
                username TEXT UNIQUE NOT NULL,
                role TEXT NOT NULL,
                auth_type TEXT NOT NULL,
                os_user TEXT,
                password_hash TEXT,
                created_at TEXT NOT NULL
            )"#,
        )
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            r#"INSERT INTO users_migrated
                (id, username, role, auth_type, os_user, password_hash, created_at)
                SELECT id, username, role, auth_type, os_user, password_hash, created_at
                FROM users"#,
        )
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query("DROP TABLE users")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("ALTER TABLE users_migrated RENAME TO users")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("PRAGMA foreign_keys=ON")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[async_trait]
impl StorageBackend for SqliteBackend {
    async fn init(&self) -> Result<(), String> {
        // Enable WAL mode and foreign keys
        sqlx::query("PRAGMA journal_mode=WAL")
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("PRAGMA foreign_keys=ON")
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        // Create all 8 tables
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY,
                username TEXT UNIQUE NOT NULL,
                role TEXT NOT NULL,
                auth_type TEXT NOT NULL,
                os_user TEXT,
                password_hash TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pipelines (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                name TEXT NOT NULL,
                version TEXT NOT NULL,
                toml_content TEXT NOT NULL,
                rules_count INTEGER NOT NULL DEFAULT 0,
                forked_from TEXT,
                visibility TEXT NOT NULL DEFAULT 'private',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                revision INTEGER NOT NULL DEFAULT 1,
                FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                pipeline_id TEXT,
                pipeline_snapshot TEXT NOT NULL,
                workflow_name TEXT,
                status TEXT NOT NULL DEFAULT 'queued',
                phase TEXT NOT NULL DEFAULT 'parsing',
                dry_run INTEGER NOT NULL DEFAULT 0,
                pid INTEGER,
                workdir TEXT,
                config_overrides TEXT,
                artifacts_incomplete TEXT,
                cluster_id TEXT,
                started_at TEXT,
                finished_at TEXT,
                created_at TEXT NOT NULL,
                -- Owner lease (issue #1402): the web process that created
                -- the run renews heartbeat_at; another instance may
                -- finalize the row once the lease expires. NULL only on
                -- rows written before this migration.
                owner_instance TEXT,
                heartbeat_at TEXT,
                FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
                FOREIGN KEY (pipeline_id) REFERENCES pipelines(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS run_nodes (
                run_id TEXT NOT NULL,
                rule_name TEXT NOT NULL,
                status TEXT NOT NULL,
                exit_code INTEGER,
                started_at TEXT,
                finished_at TEXT,
                PRIMARY KEY (run_id, rule_name),
                FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS sessions (
                token TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS templates (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                category TEXT NOT NULL,
                description TEXT NOT NULL,
                tags TEXT NOT NULL,
                toml_content TEXT NOT NULL,
                is_system INTEGER NOT NULL DEFAULT 0,
                created_by TEXT,
                usage_count INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ai_provider_config (
                id TEXT PRIMARY KEY,
                user_id TEXT UNIQUE,
                provider TEXT NOT NULL,
                api_key TEXT,
                api_url TEXT,
                model TEXT,
                search_enabled INTEGER NOT NULL DEFAULT 1,
                monitor_enabled INTEGER NOT NULL DEFAULT 1,
                auto_retry_enabled INTEGER NOT NULL DEFAULT 0,
                max_correction_rounds INTEGER NOT NULL DEFAULT 3,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS shares (
                id TEXT PRIMARY KEY,
                pipeline_id TEXT NOT NULL,
                owner_id TEXT NOT NULL,
                token TEXT UNIQUE NOT NULL,
                visibility TEXT NOT NULL,
                expires_at TEXT,
                created_at TEXT NOT NULL,
                FOREIGN KEY (pipeline_id) REFERENCES pipelines(id) ON DELETE CASCADE,
                FOREIGN KEY (owner_id) REFERENCES users(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS audit_logs (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                action TEXT NOT NULL,
                target TEXT NOT NULL,
                result TEXT NOT NULL DEFAULT 'success',
                metadata TEXT,
                timestamp TEXT NOT NULL,
                FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
            );

            -- Append-only hash chain over audit_logs (issue #1372). No foreign
            -- key to users on purpose: deleting a user cascades the mutable
            -- audit_logs rows, and the immutable chain must outlive them so
            -- verification reports the vanished rows instead of silently
            -- losing them.
            CREATE TABLE IF NOT EXISTS audit_chain (
                seq INTEGER PRIMARY KEY,
                audit_id TEXT NOT NULL,
                -- pending | success | failure; deliberately not a CHECK
                -- constraint so the low-level writer keeps its historical
                -- permissiveness — an unknown phase is a verification
                -- finding (INVALID_PHASE), not a write-time failure.
                phase TEXT NOT NULL,
                user_id TEXT NOT NULL,
                action TEXT NOT NULL,
                target TEXT NOT NULL,
                result TEXT NOT NULL,
                metadata TEXT,
                timestamp TEXT NOT NULL,
                prev_hash TEXT NOT NULL,
                hash TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS audit_chain_head (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                seq INTEGER NOT NULL,
                hash TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS oauth_states (
                state TEXT PRIMARY KEY,
                provider TEXT NOT NULL DEFAULT '',
                redirect_uri TEXT NOT NULL DEFAULT '',
                binding_hash TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS chat_messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                meta TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS chat_sessions (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL DEFAULT 'default',
                title TEXT NOT NULL DEFAULT 'New Chat',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS api_keys (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                name TEXT NOT NULL,
                key_hash TEXT NOT NULL,
                created_at TEXT NOT NULL,
                last_used_at TEXT,
                revoked INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS webhook_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                url TEXT NOT NULL DEFAULT '',
                secret TEXT,
                enabled INTEGER NOT NULL DEFAULT 0,
                events TEXT NOT NULL DEFAULT '[]',
                signature_scheme TEXT NOT NULL DEFAULT 'sha256-keyed',
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pipeline_revisions (
                id TEXT PRIMARY KEY,
                pipeline_id TEXT NOT NULL,
                user_id TEXT NOT NULL DEFAULT 'default',
                version TEXT NOT NULL DEFAULT '0.1.0',
                toml_content TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            -- RB-09 (issue #1133): durable quota state. `quota_usage` holds
            -- per-user counters, `quota_reservations` the per-run resource
            -- claims that release them, and `quota_config` the singleton
            -- limits row (admin PUT /api/quota). All three are idempotent
            -- `IF NOT EXISTS` creations, safe on every boot.
            CREATE TABLE IF NOT EXISTS quota_usage (
                user_id TEXT PRIMARY KEY,
                active_runs INTEGER NOT NULL DEFAULT 0,
                used_threads INTEGER NOT NULL DEFAULT 0,
                used_memory_mb INTEGER NOT NULL DEFAULT 0,
                runs_today INTEGER NOT NULL DEFAULT 0,
                window_started_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS quota_reservations (
                run_id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                threads INTEGER NOT NULL DEFAULT 0,
                memory_mb INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_quota_reservations_user ON quota_reservations(user_id);

            CREATE TABLE IF NOT EXISTS quota_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                max_concurrent_runs INTEGER NOT NULL,
                max_total_threads INTEGER NOT NULL,
                max_total_memory_mb INTEGER NOT NULL,
                max_runs_per_day INTEGER NOT NULL
            );
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        // Indexes
        sqlx::query(
            r#"
            CREATE INDEX IF NOT EXISTS idx_pipelines_user_id ON pipelines(user_id);
            CREATE INDEX IF NOT EXISTS idx_runs_user_id ON runs(user_id);
            CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status);
            CREATE INDEX IF NOT EXISTS idx_runs_created_at ON runs(created_at);
            CREATE INDEX IF NOT EXISTS idx_sessions_expires_at ON sessions(expires_at);
            CREATE INDEX IF NOT EXISTS idx_templates_category ON templates(category);
            -- One-time repair for databases created before seeding was
            -- name-guarded (db.rs): the old seeder minted a fresh UUID per
            -- boot, so restarts stacked same-name system templates. Keep the
            -- oldest row per name, then pin the invariant with a partial
            -- unique index (user templates may still share names).
            DELETE FROM templates
             WHERE is_system = 1
               AND rowid NOT IN (
                   SELECT MIN(rowid) FROM templates WHERE is_system = 1 GROUP BY name
               );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_templates_name
                ON templates(name) WHERE is_system = 1;
            CREATE INDEX IF NOT EXISTS idx_shares_pipeline_id ON shares(pipeline_id);
            CREATE INDEX IF NOT EXISTS idx_chat_sessions_user_id ON chat_sessions(user_id);
            CREATE INDEX IF NOT EXISTS idx_pipeline_revisions_pipeline ON pipeline_revisions(pipeline_id, created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_shares_token ON shares(token);
            CREATE INDEX IF NOT EXISTS idx_audit_logs_user_id ON audit_logs(user_id);

            CREATE TABLE IF NOT EXISTS clusters (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                ssh_host TEXT NOT NULL,
                ssh_port INTEGER NOT NULL DEFAULT 22,
                ssh_user TEXT,
                ssh_key TEXT,
                scheduler TEXT,
                remote_dir TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_audit_logs_timestamp ON audit_logs(timestamp DESC);
            -- A retried finalize must not append a second event for the same
            -- (audit_id, phase); the unique index is the idempotency gate.
            CREATE UNIQUE INDEX IF NOT EXISTS idx_audit_chain_audit_phase ON audit_chain(audit_id, phase);
            CREATE INDEX IF NOT EXISTS idx_api_keys_user ON api_keys(user_id);
            CREATE INDEX IF NOT EXISTS idx_api_keys_hash ON api_keys(key_hash);
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        // Seed the single audit-chain cursor row. Idempotent on every boot;
        // an existing head is never reset (that would destroy the chain).
        sqlx::query("INSERT OR IGNORE INTO audit_chain_head (id, seq, hash) VALUES (1, 0, ?)")
            .bind(oxo_flow_core::audit_chain::GENESIS_HASH)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("audit chain head seed: {e}"))?;

        // Migrations for v0.8: add columns that may be missing from old schema
        // (column definitions are compile-time constants, not user input).
        for col in [
            "pipeline_id TEXT NOT NULL DEFAULT ''",
            "pipeline_snapshot TEXT NOT NULL DEFAULT ''",
            "phase TEXT NOT NULL DEFAULT 'parsing'",
            "workdir TEXT",
            "created_at TEXT NOT NULL DEFAULT ''",
        ] {
            self.add_column_if_missing("runs", col).await;
        }

        // Migration: workflow_name for ad-hoc runs (nullable)
        self.add_column_if_missing("runs", "workflow_name").await;

        // Migration: dry_run flag for plan-only runs (issue #907 P3-14) —
        // historical rows default to 0 (not a dry run).
        self.add_column_if_missing("runs", "dry_run INTEGER NOT NULL DEFAULT 0")
            .await;

        // Migration: config overrides persisted per run (JSON array of
        // KEY=VALUE strings) so retry re-executes with the same configuration.
        self.add_column_if_missing("runs", "config_overrides").await;

        // Migration: per-run note that the artifacts could not be fully
        // pulled back from a remote cluster (issue #1112 / audit RB-05).
        // Historical rows default to NULL (artifacts assumed complete).
        self.add_column_if_missing("runs", "artifacts_incomplete")
            .await;

        // Migration: routing fact for a remote run (issue #1257 / audit
        // RB-05). Persisted at dispatch so cancellation survives a server
        // restart (the in-memory remote registry does not). Local/historical
        // rows default to NULL.
        self.add_column_if_missing("runs", "cluster_id").await;

        // Migration: owner lease (issue #1402). Historical rows default to
        // NULL and are never reaped (they predate the owning process's
        // heartbeat; manual cancel still works). The rebuild below copies
        // both columns, so they must be added before it runs.
        self.add_column_if_missing("runs", "owner_instance").await;
        self.add_column_if_missing("runs", "heartbeat_at").await;

        // Migration (issue #1136): optimistic-concurrency token on pipelines.
        // Historical rows start at revision 1; every later write increments
        // it by one.
        self.add_column_if_missing("pipelines", "revision INTEGER NOT NULL DEFAULT 1")
            .await;

        // Migration: legacy DBs have `pipeline_id TEXT NOT NULL` (ad-hoc runs
        // have no saved pipeline, so the column must be nullable). SQLite
        // cannot relax a NOT NULL constraint in place — rebuild the table,
        // normalizing the legacy invalid '' value to NULL.
        let pipeline_notnull: Option<(i64,)> = match sqlx::query_as(
            r#"SELECT "notnull" FROM pragma_table_info('runs') WHERE name = 'pipeline_id'"#,
        )
        .fetch_optional(&self.pool)
        .await
        {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("runs schema check failed ({e}); skipping runs migration");
                None
            }
        };
        if pipeline_notnull == Some((1,))
            && let Err(e) = self.rebuild_runs_table().await
        {
            tracing::warn!(
                "runs table migration failed ({}); ad-hoc runs may not persist",
                e
            );
        }

        // Sweep index for the owner lease (issue #1402), created after the
        // legacy runs-table rebuild: that rebuild drops every index on the
        // old table. Partial so terminal history does not bloat it.
        if let Err(e) = sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_runs_lease \
             ON runs(heartbeat_at) WHERE status IN ('queued', 'running', 'paused')",
        )
        .execute(&self.pool)
        .await
        {
            tracing::warn!("schema migration: failed to create idx_runs_lease: {e}");
        }
        // Heartbeat lookup: owner_instance + the live set (issue #1402
        // review). The reaper uses the heartbeat_at index above.
        if let Err(e) = sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_runs_owner_lease \
             ON runs(owner_instance) WHERE status IN ('queued', 'running', 'paused')",
        )
        .execute(&self.pool)
        .await
        {
            tracing::warn!("schema migration: failed to create idx_runs_owner_lease: {e}");
        }

        // Migration: add usage_count to templates if missing
        self.add_column_if_missing("templates", "usage_count INTEGER NOT NULL DEFAULT 0")
            .await;

        // Migration (issue #1141): bind pending OAuth states to their
        // provider and redirect URI. Rows written before the binding default
        // to '' and can never pass verification; they age out under the
        // existing 24 h purge.
        self.add_column_if_missing("oauth_states", "provider TEXT NOT NULL DEFAULT ''")
            .await;
        self.add_column_if_missing("oauth_states", "redirect_uri TEXT NOT NULL DEFAULT ''")
            .await;
        // Migration (issue #1197): bind a pending state to the browser that
        // started the flow. Only the digest of the HttpOnly cookie value is
        // stored. Historical rows default to '' and can never verify; they
        // age out under the existing 24 h purge.
        self.add_column_if_missing("oauth_states", "binding_hash TEXT NOT NULL DEFAULT ''")
            .await;

        // Migration: webhook signature scheme. Defaults to the legacy
        // keyed-sha256 so v0.10 consumers keep verifying after upgrade;
        // the UI can opt into hmac-sha256 explicitly.
        self.add_column_if_missing(
            "webhook_config",
            "signature_scheme TEXT NOT NULL DEFAULT 'sha256-keyed'",
        )
        .await;

        // Migration (issue #79 P1-06): user password hashes for DB-created
        // accounts. Idempotent — safe to run on every init.
        self.add_column_if_missing("users", "password_hash").await;

        // Migration (issue #1723): legacy DBs (v0.4–v0.28) declared
        // `os_user TEXT NOT NULL`, so DB-created password accounts and the
        // audit viewer's synthetic rows (os_user NULL) fail with
        // "NOT NULL constraint failed: users.os_user". SQLite cannot relax a
        // NOT NULL constraint in place — rebuild the table with the nullable
        // schema, preserving every row.
        let os_user_notnull: Option<(i64,)> = match sqlx::query_as(
            r#"SELECT "notnull" FROM pragma_table_info('users') WHERE name = 'os_user'"#,
        )
        .fetch_optional(&self.pool)
        .await
        {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("users schema check failed ({e}); skipping users migration");
                None
            }
        };
        if os_user_notnull == Some((1,))
            && let Err(e) = self.rebuild_users_table().await
        {
            tracing::warn!(
                "users table migration failed ({}); password accounts and audit viewer rows may fail",
                e
            );
        }

        // Vocabulary migration: legacy executors wrote `success` for completed
        // runs; the canonical terminal set is completed|failed|cancelled.
        // Idempotent — safe to run on every init.
        if let Err(e) = sqlx::query("UPDATE runs SET status = 'completed' WHERE status = 'success'")
            .execute(&self.pool)
            .await
        {
            tracing::warn!("schema migration: status vocabulary update failed: {e}");
        }

        // Seed admin + default users if users table is empty. `default` is
        // the pseudo-user for personal-mode runs (runs.user_id is a
        // foreign key, so it must exist).
        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        if count.0 == 0 {
            let admin_id = Uuid::new_v4().to_string();
            let now = Self::now();
            sqlx::query(
                "INSERT INTO users (id, username, role, auth_type, os_user, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&admin_id)
            .bind("admin")
            .bind("admin")
            .bind("password")
            .bind(Some("oxo-flow"))
            .bind(&now)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        }

        sqlx::query(
            "INSERT OR IGNORE INTO users (id, username, role, auth_type, os_user, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind("default")
        .bind("default")
        .bind("user")
        .bind("local")
        .bind(Some("oxo-flow"))
        .bind(Self::now())
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        self.create_admission_indexes().await?;

        Ok(())
    }

    async fn health(&self) -> Result<bool, String> {
        let result: Result<(i64,), _> = sqlx::query_as("SELECT 1").fetch_one(&self.pool).await;
        match result {
            Ok(_) => Ok(true),
            Err(e) => Err(e.to_string()),
        }
    }

    // -----------------------------------------------------------------------
    // Users
    // -----------------------------------------------------------------------

    async fn create_user(
        &self,
        username: &str,
        role: &str,
        password_hash: Option<&str>,
    ) -> Result<models::UserRow, String> {
        // The username becomes a workspace path component — reject anything
        // that could escape the per-user tree before it reaches the DB.
        crate::workspace::validate_username(username).map_err(|e| e.to_string())?;
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        let row = models::UserRow {
            id: id.clone(),
            username: username.to_string(),
            role: role.to_string(),
            auth_type: "password".to_string(),
            os_user: None,
            password_hash: password_hash.map(|s| s.to_string()),
            created_at: now.clone(),
        };
        sqlx::query(
            "INSERT INTO users (id, username, role, auth_type, os_user, password_hash, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&row.id)
        .bind(&row.username)
        .bind(&row.role)
        .bind(&row.auth_type)
        .bind(&row.os_user)
        .bind(password_hash)
        .bind(&row.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(row)
    }
    async fn get_user_by_id(&self, id: &str) -> Result<Option<models::UserRow>, String> {
        sqlx::query_as::<_, models::UserRow>("SELECT * FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn get_user_by_username(
        &self,
        username: &str,
    ) -> Result<Option<models::UserRow>, String> {
        sqlx::query_as::<_, models::UserRow>("SELECT * FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn list_users(&self) -> Result<Vec<models::UserRow>, String> {
        sqlx::query_as::<_, models::UserRow>("SELECT * FROM users ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn delete_user(&self, id: &str) -> Result<(), String> {
        // Cascade the user's live credentials (#520) atomically. If any step
        // fails, keep the user row so a retry can finish the cleanup instead
        // of leaving orphaned sessions or API keys behind.
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM api_keys WHERE user_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Pipelines
    // -----------------------------------------------------------------------

    async fn save_pipeline(&self, p: &models::PipelineRow) -> Result<models::PipelineRow, String> {
        let now = Self::now();
        let id = if p.id.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            p.id.clone()
        };

        // An upsert on an EXISTING row still advances the concurrency token
        // (issue #1136): a raw `save_pipeline` must never leave a reader's
        // `revision` token valid across a write. Content writers go through
        // `update_pipeline_cas`; this path is for new rows (create/fork/
        // import) and tests.
        sqlx::query(
            r#"
            INSERT INTO pipelines (id, user_id, name, version, toml_content, rules_count, forked_from, visibility, created_at, updated_at, revision)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                version = excluded.version,
                toml_content = excluded.toml_content,
                rules_count = excluded.rules_count,
                forked_from = excluded.forked_from,
                visibility = excluded.visibility,
                updated_at = excluded.updated_at,
                revision = pipelines.revision + 1
            "#,
        )
        .bind(&id)
        .bind(&p.user_id)
        .bind(&p.name)
        .bind(&p.version)
        .bind(&p.toml_content)
        .bind(p.rules_count)
        .bind(&p.forked_from)
        .bind(&p.visibility)
        .bind(&p.created_at)
        .bind(&now)
        .bind(p.revision.max(1))
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        // Return the saved row
        self.get_pipeline(&id).await.and_then(|opt| {
            opt.ok_or_else(|| "pipeline disappeared after upsert (concurrent delete?)".to_string())
        })
    }

    async fn create_pipeline_with_revision(&self, p: &models::PipelineRow) -> Result<(), String> {
        if p.id.is_empty() {
            return Err("create_pipeline_with_revision requires a caller-assigned id".to_string());
        }
        let now = Self::now();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query(
            r#"
            INSERT INTO pipelines (id, user_id, name, version, toml_content, rules_count, forked_from, visibility, created_at, updated_at, revision)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&p.id)
        .bind(&p.user_id)
        .bind(&p.name)
        .bind(&p.version)
        .bind(&p.toml_content)
        .bind(p.rules_count)
        .bind(&p.forked_from)
        .bind(&p.visibility)
        .bind(&p.created_at)
        .bind(&now)
        .bind(p.revision.max(1))
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        Self::insert_revision_row(
            &mut tx,
            &p.id,
            &p.user_id,
            &p.version,
            &p.toml_content,
            &now,
        )
        .await?;

        tx.commit().await.map_err(|e| e.to_string())
    }

    async fn update_pipeline_cas(
        &self,
        p: &models::PipelineRow,
        expected_revision: Option<i64>,
        snapshot: Option<&models::RevisionSnapshot<'_>>,
    ) -> Result<super::PipelineWriteOutcome, String> {
        use super::PipelineWriteOutcome;

        let now = Self::now();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;

        // One statement, so the compare and the swap cannot interleave. A
        // `None` guard binds SQL NULL and keeps the backward-compatible
        // unconditional case on the same SQL; a numeric guard only matches
        // that exact revision (no sentinel value can ever mean "no guard",
        // so a stray `Some(0)` cannot silently bypass the check).
        let result = sqlx::query(
            r#"
            UPDATE pipelines SET
                name = ?,
                version = ?,
                toml_content = ?,
                rules_count = ?,
                forked_from = ?,
                visibility = ?,
                updated_at = ?,
                revision = revision + 1
            WHERE id = ? AND (? IS NULL OR revision = ?)
            "#,
        )
        .bind(&p.name)
        .bind(&p.version)
        .bind(&p.toml_content)
        .bind(p.rules_count)
        .bind(&p.forked_from)
        .bind(&p.visibility)
        .bind(&now)
        .bind(&p.id)
        .bind(expected_revision)
        .bind(expected_revision)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        if result.rows_affected() == 0 {
            // Nothing was written. Classify outside the read-write
            // transaction: a stale token and a deleted row are different
            // answers (409 vs 404), and reporting the current revision
            // needs no transaction of its own.
            drop(tx);
            let current: Option<(i64,)> =
                sqlx::query_as("SELECT revision FROM pipelines WHERE id = ?")
                    .bind(&p.id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(|e| e.to_string())?;
            return Ok(match current {
                Some((revision,)) => PipelineWriteOutcome::Conflict {
                    current_revision: revision,
                },
                None => PipelineWriteOutcome::NotFound,
            });
        }

        if let Some(snapshot) = snapshot {
            Self::insert_revision_row(
                &mut tx,
                &p.id,
                snapshot.user_id,
                snapshot.version,
                snapshot.toml_content,
                &now,
            )
            .await?;
        }

        let (revision,): (i64,) = sqlx::query_as("SELECT revision FROM pipelines WHERE id = ?")
            .bind(&p.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(PipelineWriteOutcome::Applied { revision })
    }

    async fn get_pipeline(&self, id: &str) -> Result<Option<models::PipelineRow>, String> {
        sqlx::query_as::<_, models::PipelineRow>("SELECT * FROM pipelines WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn list_pipelines(
        &self,
        user_id: &str,
        pagination: Pagination,
    ) -> Result<Paginated<models::PipelineRow>, String> {
        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM pipelines WHERE user_id = ?")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        let total_items = count.0 as u64;
        let per_page = pagination.per_page.max(1);
        let total_pages = if total_items == 0 {
            1
        } else {
            total_items.div_ceil(per_page as u64)
        };
        let offset = (pagination.page.saturating_sub(1)) * per_page;

        let items = sqlx::query_as::<_, models::PipelineRow>(
            "SELECT * FROM pipelines WHERE user_id = ? ORDER BY updated_at DESC LIMIT ? OFFSET ?",
        )
        .bind(user_id)
        .bind(per_page as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(Paginated {
            items,
            page: pagination.page,
            per_page,
            total_items,
            total_pages,
        })
    }

    async fn delete_pipeline(&self, id: &str) -> Result<(), String> {
        // The revision snapshots (up to 50 per pipeline) have no FK on
        // pipeline_id, so the pipeline delete alone would orphan them —
        // read paths 404 while the rows accumulate forever. One transaction
        // removes both, or neither.
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM pipeline_revisions WHERE pipeline_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM pipelines WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Runs
    // -----------------------------------------------------------------------

    async fn create_run(&self, run: &models::RunRow) -> Result<models::RunRow, String> {
        let id = if run.id.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            run.id.clone()
        };
        let now = Self::now();

        let row = models::RunRow {
            id: id.clone(),
            user_id: run.user_id.clone(),
            pipeline_id: run.pipeline_id.clone(),
            pipeline_snapshot: run.pipeline_snapshot.clone(),
            workflow_name: run.workflow_name.clone(),
            status: run.status.clone(),
            phase: run.phase.clone(),
            dry_run: run.dry_run,
            pid: run.pid,
            workdir: run.workdir.clone(),
            config_overrides: run.config_overrides.clone(),
            artifacts_incomplete: run.artifacts_incomplete.clone(),
            cluster_id: run.cluster_id.clone(),
            started_at: run.started_at.clone(),
            finished_at: run.finished_at.clone(),
            created_at: if run.created_at.is_empty() {
                now
            } else {
                run.created_at.clone()
            },
        };

        sqlx::query(sqlx::AssertSqlSafe(run_sql::plain_run_insert_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(&row.id)
        .bind(&row.user_id)
        .bind(&row.pipeline_id)
        .bind(&row.pipeline_snapshot)
        .bind(&row.workflow_name)
        .bind(&row.status)
        .bind(&row.phase)
        .bind(row.dry_run)
        .bind(row.pid)
        .bind(&row.workdir)
        .bind(&row.config_overrides)
        .bind(&row.artifacts_incomplete)
        .bind(&row.cluster_id)
        .bind(&row.started_at)
        .bind(&row.finished_at)
        .bind(&row.created_at)
        .bind(crate::infra::run_lease::instance_id())
        .bind(crate::infra::run_lease::heartbeat_timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(row)
    }

    async fn create_run_if_workdir_idle(&self, run: &models::RunRow) -> Result<bool, String> {
        create_run_if_workdir_idle(&self.pool, run).await
    }

    async fn create_run_if_pipeline_idle(&self, run: &models::RunRow) -> Result<bool, String> {
        create_run_if_pipeline_idle(&self.pool, run).await
    }

    async fn update_run_status(&self, id: &str, status: &str, phase: &str) -> Result<(), String> {
        let now = Self::now();
        // Terminal targets stamp finished_at; a `running` target fills
        // started_at only when absent (COALESCE), so a resume after pause
        // keeps the original start time and duration math reflects the whole
        // run, not the last segment.
        let write = run_sql::RunStatusWrite::for_target(status);
        let sql = run_sql::update_run_status_sql(SqlPlaceholder::QuestionMark, write);
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(status)
            .bind(phase);
        if write != run_sql::RunStatusWrite::Other {
            query = query.bind(&now);
        }
        query
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn get_run(&self, id: &str) -> Result<Option<models::RunRow>, String> {
        sqlx::query_as::<_, models::RunRow>(sqlx::AssertSqlSafe(run_sql::get_run_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn live_run_for_workdir(
        &self,
        workdir: &str,
        exclude_run_id: &str,
    ) -> Result<Option<String>, String> {
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(run_sql::live_run_for_workdir_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(workdir)
        .bind(exclude_run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn list_runs(
        &self,
        user_id: &str,
        pagination: Pagination,
    ) -> Result<Paginated<models::RunRow>, String> {
        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM runs WHERE user_id = ?")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        let total_items = count.0 as u64;
        let per_page = pagination.per_page.max(1);
        let total_pages = if total_items == 0 {
            1
        } else {
            total_items.div_ceil(per_page as u64)
        };
        let offset = (pagination.page.saturating_sub(1)) * per_page;

        let items = sqlx::query_as::<_, models::RunRow>(
            "SELECT * FROM runs WHERE user_id = ? ORDER BY created_at DESC LIMIT ? OFFSET ?",
        )
        .bind(user_id)
        .bind(per_page as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(Paginated {
            items,
            page: pagination.page,
            per_page,
            total_items,
            total_pages,
        })
    }

    async fn mark_run_running(&self, id: &str, started_at: &str) -> Result<bool, String> {
        // The spawner also (re)takes ownership: a queued row created before
        // the lease migration, or inserted by a previous process in a
        // rolling upgrade, is adopted by the process that actually starts
        // the CLI (issue #1402).
        let res = sqlx::query(sqlx::AssertSqlSafe(run_sql::mark_run_running_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(started_at)
        .bind(crate::infra::run_lease::instance_id())
        .bind(crate::infra::run_lease::heartbeat_timestamp())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(res.rows_affected() > 0)
    }

    async fn transition_run_status(
        &self,
        id: &str,
        from: &[&str],
        to: &str,
        phase: &str,
    ) -> Result<bool, String> {
        // Compare-and-set (RB-07 / #1256): the `status IN (…)` predicate
        // makes the read-then-write window atomic, so a pause/resume that
        // raced a cancel/finalize moves nothing instead of clobbering it.
        // Empty `from` is a programming error — a transition with no
        // admissible origin can never move a row.
        debug_assert!(!from.is_empty(), "transition_run_status needs a from set");
        let write = run_sql::RunStatusWrite::for_target(to);
        let sql =
            run_sql::transition_run_status_sql(SqlPlaceholder::QuestionMark, write, from.len());
        // Safe: every dynamic fragment is a fixed SQL keyword or a `?` count
        // derived from `from.len()` — all values ride in binds.
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(to).bind(phase);
        if write != run_sql::RunStatusWrite::Other {
            q = q.bind(Self::now());
        }
        q = q.bind(id);
        for origin in from {
            q = q.bind(*origin);
        }
        let res = q.execute(&self.pool).await.map_err(|e| e.to_string())?;
        Ok(res.rows_affected() > 0)
    }

    async fn update_run_pid(&self, id: &str, pid: i64) -> Result<(), String> {
        sqlx::query(sqlx::AssertSqlSafe(run_sql::update_run_pid_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(pid)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn is_run_cancelled(&self, id: &str) -> Result<bool, String> {
        let count: (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(run_sql::is_run_cancelled_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(count.0 > 0)
    }

    async fn record_run_terminal(
        &self,
        id: &str,
        status: &str,
        phase: &str,
        finished_at: &str,
    ) -> Result<bool, String> {
        // First terminal write wins (mirrors models::is_terminal_run_status):
        // cancel-vs-failed races must never rewrite an already-final row.
        let res = sqlx::query(sqlx::AssertSqlSafe(run_sql::record_run_terminal_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(status)
        .bind(phase)
        .bind(finished_at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(res.rows_affected() > 0)
    }

    async fn record_artifacts_incomplete(&self, id: &str, reason: &str) -> Result<bool, String> {
        // Deliberately status-agnostic: the artifact note rides alongside the
        // terminal state instead of rewriting it, so a run a cancel (or a
        // later finalize) already settled still carries the reason (issue
        // #1112 / audit RB-05).
        let res = sqlx::query(sqlx::AssertSqlSafe(
            run_sql::record_artifacts_incomplete_sql(SqlPlaceholder::QuestionMark),
        ))
        .bind(reason)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_run(&self, id: &str) -> Result<(), String> {
        // RB-03 (#1131): a create-run whose pre-spawn staging fails after the
        // row was inserted compensates by deleting the row, so a run that
        // never started cannot linger as a ghost `queued` row. `run_nodes`
        // cascades (FK ON DELETE CASCADE) under the pool's `foreign_keys=ON`.
        let res = sqlx::query(sqlx::AssertSqlSafe(run_sql::delete_run_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        if res.rows_affected() == 0 {
            return Err(format!("run {id} not found"));
        }
        Ok(())
    }

    async fn get_run_pid(&self, id: &str) -> Result<Option<i64>, String> {
        let row: Option<(Option<i64>,)> = sqlx::query_as(sqlx::AssertSqlSafe(
            run_sql::get_run_pid_sql(SqlPlaceholder::QuestionMark),
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(row.and_then(|r| r.0))
    }

    async fn count_runs_by_status(
        &self,
        user_id: Option<&str>,
    ) -> Result<Vec<(String, i64)>, String> {
        let rows: Vec<(String, i64)> = match user_id {
            Some(uid) => {
                sqlx::query_as(
                    "SELECT status, COUNT(*) FROM runs WHERE user_id = ? GROUP BY status",
                )
                .bind(uid)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query_as("SELECT status, COUNT(*) FROM runs GROUP BY status")
                    .fetch_all(&self.pool)
                    .await
            }
        }
        .map_err(|e| format!("count runs by status: {e}"))?;
        Ok(rows)
    }

    async fn list_runs_cursor(
        &self,
        filters: &models::RunFilters,
    ) -> Result<models::CursorPage<models::RunRow>, String> {
        // Filter/cursor semantics come from the shared assembler in models —
        // the same tested implementation the handler-level tests pin and the
        // PostgreSQL backend renders with `$N` binds.
        let q = models::assemble_run_list_query(filters);

        let limit = filters.limit.clamp(1, 500);
        let sql = format!(
            "SELECT * FROM runs{} ORDER BY created_at DESC LIMIT {}",
            q.page_where_sql,
            limit + 1
        );
        let mut query = sqlx::query_as::<_, models::RunRow>(sqlx::AssertSqlSafe(sql));
        for bind in &q.page_binds {
            query = query.bind(bind);
        }
        let rows: Vec<models::RunRow> = query
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        let has_more = rows.len() as i64 > limit;
        let items = if has_more {
            rows[..limit as usize].to_vec()
        } else {
            rows
        };
        let next_cursor = if has_more {
            items.last().map(|r| r.created_at.clone())
        } else {
            None
        };

        let count_sql = format!("SELECT COUNT(*) FROM runs{}", q.filter_where_sql);
        let mut count_query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql));
        for bind in &q.filter_binds {
            count_query = count_query.bind(bind);
        }
        // Propagate, never swallow: a failed COUNT must not degrade into a
        // fabricated `total: 0` that the client reads as valid data.
        let total: i64 = count_query
            .fetch_one(&self.pool)
            .await
            .map_err(|e| format!("count runs: {e}"))?;

        Ok(models::CursorPage {
            items,
            next_cursor,
            total: total as u64,
        })
    }

    async fn upsert_run_node(&self, node: &models::RunNodeRow) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO run_nodes (run_id, rule_name, status, exit_code, started_at, finished_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(run_id, rule_name) DO UPDATE SET \
                status = excluded.status, \
                exit_code = excluded.exit_code, \
                started_at = COALESCE(excluded.started_at, run_nodes.started_at), \
                finished_at = excluded.finished_at",
        )
        .bind(&node.run_id)
        .bind(&node.rule_name)
        .bind(&node.status)
        .bind(node.exit_code)
        .bind(&node.started_at)
        .bind(&node.finished_at)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn list_run_nodes(&self, run_id: &str) -> Result<Vec<models::RunNodeRow>, String> {
        sqlx::query_as::<_, models::RunNodeRow>(
            "SELECT * FROM run_nodes WHERE run_id = ? ORDER BY rule_name",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn get_cluster(&self, id: &str) -> Result<Option<models::ClusterRow>, String> {
        sqlx::query_as::<_, models::ClusterRow>("SELECT * FROM clusters WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    // -----------------------------------------------------------------------
    // Sessions
    // -----------------------------------------------------------------------

    async fn get_ai_provider_config(
        &self,
        user_id: Option<&str>,
    ) -> Result<Option<models::AiProviderConfigRow>, String> {
        match user_id {
            Some(user_id) => sqlx::query_as::<_, models::AiProviderConfigRow>(
                "SELECT * FROM ai_provider_config WHERE user_id = ? \
                     ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string()),
            None => sqlx::query_as::<_, models::AiProviderConfigRow>(
                "SELECT * FROM ai_provider_config WHERE user_id IS NULL \
                     ORDER BY updated_at DESC LIMIT 1",
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string()),
        }
    }

    async fn save_ai_provider_config(
        &self,
        config: &models::AiProviderConfigRow,
        preserve_api_key: bool,
    ) -> Result<models::AiProviderConfigRow, String> {
        let id = if config.id.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            config.id.clone()
        };
        let now = Self::now();
        let saved = models::AiProviderConfigRow {
            id,
            updated_at: now,
            ..config.clone()
        };

        if let Some(user_id) = &saved.user_id {
            sqlx::query(
                r#"
                INSERT INTO ai_provider_config (
                    id, user_id, provider, api_key, api_url, model,
                    search_enabled, monitor_enabled, auto_retry_enabled,
                    max_correction_rounds, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(user_id) DO UPDATE SET
                    provider = excluded.provider,
                    api_key = CASE
                        WHEN ? = 1 AND lower(ai_provider_config.provider) = lower(excluded.provider)
                            THEN ai_provider_config.api_key
                        ELSE excluded.api_key
                    END,
                    api_url = excluded.api_url,
                    model = excluded.model,
                    search_enabled = excluded.search_enabled,
                    monitor_enabled = excluded.monitor_enabled,
                    auto_retry_enabled = excluded.auto_retry_enabled,
                    max_correction_rounds = excluded.max_correction_rounds,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(&saved.id)
            .bind(user_id)
            .bind(&saved.provider)
            .bind(&saved.api_key)
            .bind(&saved.api_url)
            .bind(&saved.model)
            .bind(saved.search_enabled)
            .bind(saved.monitor_enabled)
            .bind(saved.auto_retry_enabled)
            .bind(saved.max_correction_rounds)
            .bind(&saved.created_at)
            .bind(&saved.updated_at)
            .bind(i64::from(preserve_api_key))
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        } else {
            let updated = sqlx::query(
                "UPDATE ai_provider_config SET provider = ?, \
                 api_key = CASE \
                     WHEN ? = 1 AND lower(provider) = lower(?) THEN ai_provider_config.api_key \
                     ELSE ? \
                 END, \
                 api_url = ?, model = ?, search_enabled = ?, monitor_enabled = ?, \
                 auto_retry_enabled = ?, max_correction_rounds = ?, updated_at = ? \
                 WHERE user_id IS NULL",
            )
            .bind(&saved.provider)
            .bind(i64::from(preserve_api_key))
            .bind(&saved.provider)
            .bind(&saved.api_key)
            .bind(&saved.api_url)
            .bind(&saved.model)
            .bind(saved.search_enabled)
            .bind(saved.monitor_enabled)
            .bind(saved.auto_retry_enabled)
            .bind(saved.max_correction_rounds)
            .bind(&saved.updated_at)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

            if updated.rows_affected() == 0 {
                sqlx::query(
                    "INSERT INTO ai_provider_config (id, user_id, provider, api_key, api_url, model, \
                     search_enabled, monitor_enabled, auto_retry_enabled, \
                     max_correction_rounds, created_at, updated_at) \
                     VALUES (?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&saved.id)
                .bind(&saved.provider)
                .bind(&saved.api_key)
                .bind(&saved.api_url)
                .bind(&saved.model)
                .bind(saved.search_enabled)
                .bind(saved.monitor_enabled)
                .bind(saved.auto_retry_enabled)
                .bind(saved.max_correction_rounds)
                .bind(&saved.created_at)
                .bind(&saved.updated_at)
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
            }
        }

        self.get_ai_provider_config(saved.user_id.as_deref())
            .await?
            .ok_or_else(|| "AI provider config disappeared after save".to_string())
    }

    async fn create_session(
        &self,
        user_id: &str,
        token: &str,
        expires_at: &str,
    ) -> Result<(), String> {
        let now = Self::now();
        sqlx::query(
            "INSERT INTO sessions (token, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
        )
        .bind(token)
        .bind(user_id)
        .bind(&now)
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn get_session(&self, token: &str) -> Result<Option<models::SessionRow>, String> {
        let now = Self::now();
        sqlx::query_as::<_, models::SessionRow>(
            "SELECT * FROM sessions WHERE token = ? AND expires_at > ?",
        )
        .bind(token)
        .bind(&now)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn delete_session(&self, token: &str) -> Result<u64, String> {
        let result = sqlx::query("DELETE FROM sessions WHERE token = ?")
            .bind(token)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(result.rows_affected())
    }

    async fn cleanup_expired_sessions(&self) -> Result<u64, String> {
        let now = Self::now();
        let result = sqlx::query("DELETE FROM sessions WHERE expires_at < ?")
            .bind(&now)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(result.rows_affected())
    }

    // -----------------------------------------------------------------------
    // Templates
    // -----------------------------------------------------------------------

    async fn list_templates(&self) -> Result<Vec<models::TemplateRow>, String> {
        sqlx::query_as::<_, models::TemplateRow>(
            "SELECT * FROM templates ORDER BY category, name ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn get_template(&self, id: &str) -> Result<Option<models::TemplateRow>, String> {
        sqlx::query_as::<_, models::TemplateRow>(
            "SELECT * FROM templates WHERE id = ? OR name = ? LIMIT 1",
        )
        .bind(id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn save_template(&self, t: &models::TemplateRow) -> Result<models::TemplateRow, String> {
        let now = Self::now();
        let id = if t.id.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            t.id.clone()
        };

        sqlx::query(
            "INSERT INTO templates (id, name, category, description, tags, toml_content, is_system, created_by, usage_count, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET name = excluded.name, category = excluded.category, description = excluded.description, tags = excluded.tags, toml_content = excluded.toml_content, is_system = excluded.is_system, created_by = excluded.created_by, usage_count = excluded.usage_count, updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(&t.name)
        .bind(&t.category)
        .bind(&t.description)
        .bind(&t.tags)
        .bind(&t.toml_content)
        .bind(t.is_system)
        .bind(&t.created_by)
        .bind(t.usage_count)
        .bind(&t.created_at)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        self.get_template(&id).await.and_then(|opt| {
            opt.ok_or_else(|| "template disappeared after upsert (concurrent delete?)".to_string())
        })
    }

    async fn delete_template(&self, id: &str) -> Result<(), String> {
        sqlx::query("DELETE FROM templates WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Shares
    // -----------------------------------------------------------------------

    async fn create_share(&self, share: &models::ShareRow) -> Result<models::ShareRow, String> {
        let id = if share.id.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            share.id.clone()
        };
        let token = if share.token.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            share.token.clone()
        };

        let now = Self::now();
        let row = models::ShareRow {
            id,
            pipeline_id: share.pipeline_id.clone(),
            owner_id: share.owner_id.clone(),
            token,
            visibility: share.visibility.clone(),
            expires_at: share.expires_at.clone(),
            created_at: now,
        };

        sqlx::query(
            "INSERT INTO shares (id, pipeline_id, owner_id, token, visibility, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&row.id)
        .bind(&row.pipeline_id)
        .bind(&row.owner_id)
        .bind(&row.token)
        .bind(&row.visibility)
        .bind(&row.expires_at)
        .bind(&row.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(row)
    }

    async fn get_share_by_token(&self, token: &str) -> Result<Option<models::ShareRow>, String> {
        sqlx::query_as::<_, models::ShareRow>("SELECT * FROM shares WHERE token = ?")
            .bind(token)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn list_shares(&self, pipeline_id: &str) -> Result<Vec<models::ShareRow>, String> {
        sqlx::query_as::<_, models::ShareRow>(
            "SELECT * FROM shares WHERE pipeline_id = ? ORDER BY created_at DESC",
        )
        .bind(pipeline_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn revoke_share(&self, id: &str) -> Result<(), String> {
        sqlx::query("DELETE FROM shares WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Audit Logs
    // -----------------------------------------------------------------------

    async fn log_action(&self, user_id: &str, action: &str, target: &str) -> Result<(), String> {
        self.log_action_with_metadata(user_id, action, target, None)
            .await
    }

    async fn log_action_with_metadata(
        &self,
        user_id: &str,
        action: &str,
        target: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        self.record_audit_log(user_id, action, target, "success", metadata)
            .await
    }

    // -----------------------------------------------------------------------
    // API Keys
    // -----------------------------------------------------------------------

    async fn create_api_key(&self, key: &models::ApiKeyRow) -> Result<models::ApiKeyRow, String> {
        sqlx::query(
            "INSERT INTO api_keys (id, user_id, name, key_hash, created_at, last_used_at, revoked)              VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&key.id)
        .bind(&key.user_id)
        .bind(&key.name)
        .bind(&key.key_hash)
        .bind(&key.created_at)
        .bind(&key.last_used_at)
        .bind(key.revoked)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(key.clone())
    }

    async fn list_api_keys(&self, user_id: &str) -> Result<Vec<models::ApiKeyRow>, String> {
        let rows = sqlx::query_as::<_, models::ApiKeyRow>(
            "SELECT id, user_id, name, key_hash, created_at, last_used_at, revoked              FROM api_keys              WHERE user_id = ? AND revoked = 0              ORDER BY created_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(rows)
    }

    async fn revoke_api_key(&self, id: &str, user_id: &str) -> Result<bool, String> {
        let result = sqlx::query("UPDATE api_keys SET revoked = 1 WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        Ok(result.rows_affected() > 0)
    }

    async fn resolve_api_key(
        &self,
        key_hash: &str,
        touched_at: &str,
    ) -> Result<Option<(String, String)>, String> {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT k.user_id, u.role FROM api_keys k              LEFT JOIN users u ON u.id = k.user_id              WHERE k.key_hash = ? AND k.revoked = 0",
        )
        .bind(key_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let Some((user_id, role)) = row else {
            return Ok(None);
        };

        if let Err(error) = sqlx::query("UPDATE api_keys SET last_used_at = ? WHERE key_hash = ?")
            .bind(touched_at)
            .bind(key_hash)
            .execute(&self.pool)
            .await
        {
            tracing::warn!(
                error = %error,
                "API key authenticated but last_used_at could not be updated"
            );
        }

        Ok(Some((user_id, role)))
    }

    async fn delete_api_keys_for_user(&self, user_id: &str) -> Result<u64, String> {
        let res = sqlx::query("DELETE FROM api_keys WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(res.rows_affected())
    }

    // -----------------------------------------------------------------------
    // OAuth CSRF State
    // -----------------------------------------------------------------------

    async fn store_oauth_state(
        &self,
        state: &str,
        provider: &str,
        redirect_uri: &str,
        binding_hash: &str,
        created_at: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO oauth_states (state, provider, redirect_uri, binding_hash, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(state)
        .bind(provider)
        .bind(redirect_uri)
        .bind(binding_hash)
        .bind(created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn consume_oauth_state(
        &self,
        state: &str,
    ) -> Result<Option<models::OAuthStateRow>, String> {
        // DELETE ... RETURNING consumes the state atomically: concurrent
        // callbacks cannot both validate the same CSRF token. A delete error
        // fails the callback closed instead of accepting a reusable state.
        let row: Option<models::OAuthStateRow> = sqlx::query_as(
            "DELETE FROM oauth_states WHERE state = ? \
             RETURNING state, provider, redirect_uri, binding_hash, created_at",
        )
        .bind(state)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(row)
    }

    async fn cleanup_stale_oauth_states(&self, older_than: &str) -> Result<u64, String> {
        let res = sqlx::query("DELETE FROM oauth_states WHERE created_at < ?")
            .bind(older_than)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(res.rows_affected())
    }

    // -----------------------------------------------------------------------
    // Auth Identity Provisioning & OAuth User Synchronization
    // -----------------------------------------------------------------------

    async fn ensure_env_user(
        &self,
        username: &str,
        role: &str,
    ) -> Result<Option<(String, String)>, String> {
        let now = Self::now();
        sqlx::query(
            "INSERT OR IGNORE INTO users (id, username, role, auth_type, os_user, created_at)              VALUES (?, ?, ?, 'password', '', ?)",
        )
        .bind(username)
        .bind(username)
        .bind(role)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let row: Option<(String, String)> =
            sqlx::query_as("SELECT id, role FROM users WHERE id = ?")
                .bind(username)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?;

        Ok(row)
    }

    async fn ensure_oauth_user(
        &self,
        oauth_user_id: &str,
        oauth_username: &str,
        fallback_username: &str,
    ) -> Result<String, String> {
        if oauth_user_id.is_empty() || fallback_username.is_empty() {
            return Err("OAuth identity is missing its unique id".into());
        }

        let existing = sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = ?")
            .bind(oauth_user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("OAuth user lookup failed: {e}"))?;
        if let Some(name) = existing {
            return Ok(name);
        }

        let now = Self::now();
        match sqlx::query(
            "INSERT INTO users (id, username, role, auth_type, os_user, created_at)              VALUES (?, ?, 'user', 'oauth', '', ?)",
        )
        .bind(oauth_user_id)
        .bind(oauth_username)
        .bind(&now)
        .execute(&self.pool)
        .await
        {
            Ok(_) => Ok(oauth_username.to_string()),
            Err(first_err) => {
                let retry =
                    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE username = ?")
                        .bind(oauth_username)
                        .fetch_one(&self.pool)
                        .await
                        .map(|n| n > 0)
                        .unwrap_or(false);
                if !retry {
                    return Err(format!("Failed to create OAuth user record: {first_err}"));
                }
                sqlx::query(
                    "INSERT INTO users (id, username, role, auth_type, os_user, created_at)                      VALUES (?, ?, 'user', 'oauth', '', ?)",
                )
                .bind(oauth_user_id)
                .bind(fallback_username)
                .bind(&now)
                .execute(&self.pool)
                .await
                .map_err(|e| format!("Failed to create OAuth user record: {e}"))?;
                Ok(fallback_username.to_string())
            }
        }
    }

    async fn record_audit_log(
        &self,
        user_id: &str,
        action: &str,
        target: &str,
        result: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        use oxo_flow_core::audit_chain::{AuditChainAppend, canonical_metadata_text};

        let id = Uuid::new_v4().to_string();
        let now = oxo_flow_core::audit_chain::now_canonical_timestamp();
        let metadata = canonical_metadata_text(metadata);
        // The audit_logs.user_id FK (REFERENCES users(id), enforced via
        // PRAGMA foreign_keys=ON) rejects any id without a users row — and
        // authenticated ids are not limited to the seeded 'default' user
        // (OAuth/env-provisioned users never pass through here). The
        // synthetic viewer row is therefore functionally required, not
        // bookkeeping garnish; INSERT OR IGNORE keeps repeat audits of the
        // same id race-tolerant. (PostgreSQL record_audit_log mirrors this
        // with ON CONFLICT (id) DO NOTHING — keep the two in step.)
        //
        // The synthetic-user seed, the audit row, and the terminal chain
        // event commit together (issue #1311 + #1372): a failure can no
        // longer leave a seeded user with no audit row, and no audit row can
        // exist without its chain event.
        let mut tx = self.begin_audit_chain_transaction().await?;
        sqlx::query(
            "INSERT OR IGNORE INTO users (id, username, role, auth_type, os_user, created_at) VALUES (?, ?, 'viewer', 'audit', NULL, ?)",
        )
        .bind(user_id)
        .bind(user_id)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO audit_logs (id, user_id, action, target, result, metadata, timestamp) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(action)
        .bind(target)
        .bind(result)
        .bind(metadata.as_deref())
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        if let Err(error) = Self::append_audit_chain_event(
            &mut tx,
            AuditChainAppend {
                seq: 0, // replaced inside the helper from the durable head
                prev_hash: "",
                audit_id: &id,
                phase: result,
                user_id,
                action,
                target,
                result,
                metadata: metadata.as_deref(),
                timestamp: &now,
            },
        )
        .await
        {
            let _ = tx.rollback().await;
            return Err(error);
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn begin_audit_intent(
        &self,
        id: &str,
        user_id: &str,
        action: &str,
        target: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        use oxo_flow_core::audit_chain::{
            AuditChainAppend, PHASE_PENDING, canonical_metadata_text,
        };

        // Write-ahead audit intent (issue #1311): the `pending` row and its
        // chain event are committed BEFORE the handler runs, so a crash
        // between the mutation and its outcome write leaves a durable,
        // chained row for the action — the trail is never shorter than the set
        // of mutations. One serialized transaction covers the synthetic-user
        // seed, the row, and the chain event (see record_audit_log).
        let now = oxo_flow_core::audit_chain::now_canonical_timestamp();
        let metadata = canonical_metadata_text(metadata);
        let mut tx = self.begin_audit_chain_transaction().await?;
        sqlx::query(
            "INSERT OR IGNORE INTO users (id, username, role, auth_type, os_user, created_at) VALUES (?, ?, 'viewer', 'audit', NULL, ?)",
        )
        .bind(user_id)
        .bind(user_id)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO audit_logs (id, user_id, action, target, result, metadata, timestamp) VALUES (?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(id)
        .bind(user_id)
        .bind(action)
        .bind(target)
        .bind(metadata.as_deref())
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        if let Err(error) = Self::append_audit_chain_event(
            &mut tx,
            AuditChainAppend {
                seq: 0, // replaced inside the helper from the durable head
                prev_hash: "",
                audit_id: id,
                phase: PHASE_PENDING,
                user_id,
                action,
                target,
                result: PHASE_PENDING,
                metadata: metadata.as_deref(),
                timestamp: &now,
            },
        )
        .await
        {
            let _ = tx.rollback().await;
            return Err(error);
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn finalize_audit_intent(
        &self,
        id: &str,
        result: &str,
        metadata: Option<&str>,
    ) -> Result<(), String> {
        use oxo_flow_core::audit_chain::{
            AuditChainAppend, PHASE_PENDING, canonical_metadata_text,
        };

        // Replace the write-ahead intent's `pending` marker with the observed
        // outcome and append the terminal chain event in the SAME serialized
        // transaction. Idempotence / first-wins (issue #1372):
        //
        // - missing row            → error (the intent was durable; its
        //                            disappearance means the trail is broken),
        // - already terminal same  → Ok, no event (a retried finalize),
        // - already terminal other → Ok, no event (first terminal write wins;
        //                            the conflicting outcome is not recorded
        //                            as a second terminal event).
        //
        // All finalizes serialize on the chain head, so two concurrent
        // finalizes of one intent cannot both observe `pending`.
        let mut tx = self.begin_audit_chain_transaction().await?;
        let row: Option<models::AuditLogRow> = sqlx::query_as(
            "SELECT id, user_id, action, target, result, metadata, timestamp \
             FROM audit_logs WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        let Some(row) = row else {
            let _ = tx.rollback().await;
            return Err(format!("audit intent row {id} not found to finalize"));
        };
        if row.result != PHASE_PENDING {
            // A retry or a losing conflicting finalize: nothing to append.
            tx.commit().await.map_err(|e| e.to_string())?;
            return Ok(());
        }

        let metadata = canonical_metadata_text(metadata);
        let updated = sqlx::query(
            "UPDATE audit_logs SET result = ?, metadata = ? WHERE id = ? AND result = 'pending'",
        )
        .bind(result)
        .bind(metadata.as_deref())
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        if updated.rows_affected() != 1 {
            let _ = tx.rollback().await;
            return Err(format!(
                "audit intent row {id} changed state inside its finalize transaction"
            ));
        }

        if let Err(error) = Self::append_audit_chain_event(
            &mut tx,
            AuditChainAppend {
                seq: 0, // replaced inside the helper from the durable head
                prev_hash: "",
                audit_id: id,
                phase: result,
                user_id: &row.user_id,
                action: &row.action,
                target: &row.target,
                result,
                metadata: metadata.as_deref(),
                timestamp: &row.timestamp,
            },
        )
        .await
        {
            let _ = tx.rollback().await;
            return Err(error);
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn audit_chain_snapshot(&self) -> Result<models::AuditChainSnapshot, String> {
        // One read transaction: the head, events, and log rows describe the
        // same instant. In WAL mode this read snapshot coexists with writers;
        // the head row is read first so the snapshot is fixed before the
        // (potentially large) table reads.
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        let head = Self::audit_chain_head_in_tx(&mut tx).await?;
        let rows: Vec<models::AuditChainEventRow> = sqlx::query_as(
            "SELECT seq, audit_id, phase, user_id, action, target, result, metadata, \
             timestamp, prev_hash, hash FROM audit_chain ORDER BY seq ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| format!("read audit chain events: {e}"))?;
        let logs: Vec<models::AuditLogRow> = sqlx::query_as(
            "SELECT id, user_id, action, target, result, metadata, timestamp \
             FROM audit_logs ORDER BY id ASC",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| format!("read audit_logs snapshot: {e}"))?;
        tx.commit().await.map_err(|e| e.to_string())?;

        let events = rows
            .into_iter()
            .map(models::AuditChainEventRow::into_event)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(models::AuditChainSnapshot { head, events, logs })
    }

    async fn list_audit_logs(
        &self,
        cutoff: &str,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<models::AuditLogRow>, i64), String> {
        let rows: Vec<models::AuditLogRow> = sqlx::query_as(
            "SELECT id, user_id, action, target, result, metadata, timestamp FROM audit_logs WHERE timestamp >= ? ORDER BY timestamp DESC LIMIT ? OFFSET ?",
        )
        .bind(cutoff)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE timestamp >= ?")
            .bind(cutoff)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        Ok((rows, total))
    }

    async fn list_recent_audit_logs(&self, limit: u32) -> Result<Vec<models::AuditLogRow>, String> {
        sqlx::query_as(
            "SELECT id, user_id, action, target, result, metadata, timestamp FROM audit_logs ORDER BY timestamp DESC LIMIT ?",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn get_run_metrics(&self) -> Result<(i64, u64), String> {
        // Both COUNTs propagate: the trait already returns Result, and the
        // caller owns the display-tier degrade — swallowing here would make
        // that fallback dead code.
        let active: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE status IN ('running', 'queued')")
                .fetch_one(&self.pool)
                .await
                .map_err(|e| format!("count active runs: {e}"))?;
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| format!("count runs: {e}"))?;
        Ok((active, total as u64))
    }

    async fn get_webhook_config(&self) -> Result<Option<models::WebhookConfigRow>, String> {
        sqlx::query_as(
            "SELECT id, url, secret, enabled, events, signature_scheme, updated_at FROM webhook_config WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn save_webhook_config(
        &self,
        url: &str,
        secret: Option<&str>,
        enabled: bool,
        events: &str,
        signature_scheme: &str,
    ) -> Result<(), String> {
        let now = Self::now();
        sqlx::query(
            "INSERT INTO webhook_config (id, url, secret, enabled, events, signature_scheme, updated_at)              VALUES (1, ?, ?, ?, ?, ?, ?)              ON CONFLICT(id) DO UPDATE SET              url = excluded.url,              secret = COALESCE(excluded.secret, webhook_config.secret),              enabled = excluded.enabled,              events = excluded.events,              signature_scheme = excluded.signature_scheme,              updated_at = excluded.updated_at",
        )
        .bind(url)
        .bind(secret)
        .bind(enabled as i64)
        .bind(events)
        .bind(signature_scheme)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn is_chat_session_writable(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT 1 FROM chat_sessions WHERE id = ? AND user_id != ?)",
        )
        .bind(session_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn save_chat_user_message(
        &self,
        session_id: &str,
        user_id: &str,
        title: &str,
        message: &str,
    ) -> Result<bool, String> {
        let now = Self::now();
        let msg_id = Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        let session = sqlx::query(
            "INSERT INTO chat_sessions (id, user_id, title, created_at, updated_at)              VALUES (?, ?, ?, ?, ?)              ON CONFLICT(id) DO UPDATE SET title = excluded.title, updated_at = excluded.updated_at              WHERE chat_sessions.user_id = excluded.user_id",
        )
        .bind(session_id)
        .bind(user_id)
        .bind(title)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        if session.rows_affected() == 0 {
            return Ok(false);
        }

        sqlx::query(
            "INSERT INTO chat_messages (id, session_id, role, content, meta, created_at)              VALUES (?, ?, 'user', ?, NULL, ?)",
        )
        .bind(&msg_id)
        .bind(session_id)
        .bind(message)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;

        Ok(true)
    }

    async fn save_chat_assistant_message(
        &self,
        session_id: &str,
        user_id: &str,
        content: &str,
    ) -> Result<bool, String> {
        let now = Self::now();
        let msg_id = Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        let session =
            sqlx::query("UPDATE chat_sessions SET updated_at = ? WHERE id = ? AND user_id = ?")
                .bind(&now)
                .bind(session_id)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        if session.rows_affected() == 0 {
            return Ok(false);
        }

        sqlx::query(
            "INSERT INTO chat_messages (id, session_id, role, content, meta, created_at)              VALUES (?, ?, 'assistant', ?, NULL, ?)",
        )
        .bind(&msg_id)
        .bind(session_id)
        .bind(content)
        .bind(&now)
        .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;

        Ok(true)
    }

    async fn list_chat_sessions(
        &self,
        user_id: &str,
        limit: u32,
    ) -> Result<Vec<models::ChatSessionRow>, String> {
        sqlx::query_as(
            "SELECT id, user_id, title, created_at, updated_at FROM chat_sessions WHERE user_id = ? ORDER BY updated_at DESC LIMIT ?",
        )
        .bind(user_id)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn list_clusters(&self) -> Result<Vec<models::ClusterRow>, String> {
        sqlx::query_as("SELECT * FROM clusters ORDER BY name")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
    }

    async fn save_cluster(
        &self,
        cluster: &models::ClusterRow,
        clear_ssh_key: bool,
    ) -> Result<(), String> {
        sqlx::query(sqlx::AssertSqlSafe(cluster_sql::cluster_upsert_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(&cluster.id)
        .bind(&cluster.name)
        .bind(&cluster.ssh_host)
        .bind(cluster.ssh_port)
        .bind(&cluster.ssh_user)
        .bind(&cluster.ssh_key)
        .bind(&cluster.scheduler)
        .bind(&cluster.remote_dir)
        .bind(cluster.enabled as i64)
        .bind(&cluster.created_at)
        .bind(i64::from(clear_ssh_key))
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn delete_cluster(&self, id: &str) -> Result<bool, String> {
        let affected = sqlx::query("DELETE FROM clusters WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected();
        Ok(affected > 0)
    }

    async fn get_latest_terminal_run_for_pipeline(
        &self,
        pipeline_id: &str,
    ) -> Result<Option<(String, Option<String>)>, String> {
        // Terminal set rendered from `models::TERMINAL_RUN_STATUSES`.
        sqlx::query_as(sqlx::AssertSqlSafe(
            run_sql::latest_terminal_run_for_pipeline_sql(SqlPlaceholder::QuestionMark),
        ))
        .bind(pipeline_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn record_pipeline_revision(
        &self,
        pipeline_id: &str,
        user_id: &str,
        version: &str,
        toml_content: &str,
    ) -> Result<(), String> {
        let now = Self::now();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        Self::insert_revision_row(&mut tx, pipeline_id, user_id, version, toml_content, &now)
            .await?;
        tx.commit().await.map_err(|e| e.to_string())
    }

    async fn list_pipeline_revisions(
        &self,
        pipeline_id: &str,
        limit: u32,
    ) -> Result<Vec<models::PipelineRevisionRow>, String> {
        sqlx::query_as(
            "SELECT id, pipeline_id, user_id, version, toml_content, created_at FROM pipeline_revisions              WHERE pipeline_id = ? ORDER BY created_at DESC, id DESC LIMIT ?",
        )
        .bind(pipeline_id)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn get_pipeline_revision(
        &self,
        pipeline_id: &str,
        revision_id: &str,
    ) -> Result<Option<models::PipelineRevisionRow>, String> {
        sqlx::query_as(
            "SELECT id, pipeline_id, user_id, version, toml_content, created_at FROM pipeline_revisions              WHERE pipeline_id = ? AND id = ?",
        )
        .bind(pipeline_id)
        .bind(revision_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }

    async fn search_pipelines(
        &self,
        query: &str,
        user_id: Option<&str>,
        is_admin: bool,
        limit: u32,
    ) -> Result<Vec<models::PipelineRow>, String> {
        let pattern = format!("%{}%", query);
        if is_admin {
            sqlx::query_as(
                "SELECT * FROM pipelines WHERE name LIKE ? OR toml_content LIKE ? ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(&pattern)
            .bind(&pattern)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
        } else {
            let uid = user_id.unwrap_or("");
            sqlx::query_as(
                "SELECT * FROM pipelines WHERE (user_id = ? OR visibility = 'workspace')                  AND (name LIKE ? OR toml_content LIKE ?) ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(uid)
            .bind(&pattern)
            .bind(&pattern)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
        }
    }

    async fn list_pipelines_visible(
        &self,
        user_id: &str,
        is_admin: bool,
        limit: u32,
    ) -> Result<Vec<models::PipelineRow>, String> {
        if is_admin {
            sqlx::query_as("SELECT * FROM pipelines ORDER BY updated_at DESC LIMIT ?")
                .bind(limit as i64)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| e.to_string())
        } else {
            sqlx::query_as(
                "SELECT * FROM pipelines WHERE user_id = ? OR visibility = 'workspace' ORDER BY updated_at DESC LIMIT ?",
            )
            .bind(user_id)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())
        }
    }

    // ── Durable quota state (RB-09 / issue #1133) ───────────────────────

    async fn quota_admit(
        &self,
        run_id: &str,
        user_id: &str,
        threads: u32,
        memory_mb: u64,
        limits: &crate::infra::quota::QuotaConfig,
        now_ms: i64,
    ) -> Result<(bool, crate::infra::quota::QuotaUsage), String> {
        let cutoff = now_ms - crate::infra::quota::QUOTA_WINDOW_MS;
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        // The reservation insert is the idempotency gate: a run id that is
        // already reserved is a replay, not a second admission. The shared
        // builder scopes the conflict target to the one constraint
        // (`ON CONFLICT (run_id)`), exactly like the PostgreSQL statement —
        // a bare `INSERT OR IGNORE` would map ANY constraint violation to
        // "replay allowed".
        let reserved = sqlx::query(sqlx::AssertSqlSafe(quota_sql::reservation_insert_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(run_id)
        .bind(user_id)
        .bind(i64::from(threads))
        .bind(memory_mb as i64)
        .bind(now_ms)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        if reserved.rows_affected() == 0 {
            let usage = read_quota_usage(&mut tx, user_id, now_ms).await?;
            tx.commit().await.map_err(|e| e.to_string())?;
            return Ok((true, usage));
        }
        // ONE statement checks every limit on BOTH paths: the DO UPDATE
        // WHERE guards the increment against the user's existing row, and
        // the INSERT…SELECT WHERE guards the first-ever row (a plain
        // VALUES insert would admit an over-limit first run — the exact
        // drift quota::evaluate rejects). The condition and the increment
        // cannot be split by a concurrent admission (RB-09). The SELECT's
        // WHERE is also what disambiguates the upsert from the SELECT in
        // SQLite's grammar.
        let admitted = sqlx::query(sqlx::AssertSqlSafe(quota_sql::usage_upsert_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(user_id)
        .bind(i64::from(threads))
        .bind(memory_mb as i64)
        .bind(now_ms)
        // Fresh-row guards: the inserted row's usage is (0,0,0) plus this run.
        .bind(i64::from(limits.max_concurrent_runs))
        .bind(i64::from(threads))
        .bind(i64::from(limits.max_total_threads))
        .bind(memory_mb as i64)
        .bind(limits.max_total_memory_mb as i64)
        .bind(i64::from(limits.max_runs_per_day))
        .bind(cutoff)
        .bind(cutoff)
        .bind(i64::from(limits.max_concurrent_runs))
        .bind(i64::from(limits.max_total_threads))
        .bind(limits.max_total_memory_mb as i64)
        .bind(cutoff)
        .bind(i64::from(limits.max_runs_per_day))
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        if admitted.rows_affected() == 1 {
            let usage = read_quota_usage(&mut tx, user_id, now_ms).await?;
            tx.commit().await.map_err(|e| e.to_string())?;
            Ok((true, usage))
        } else {
            // Roll back the reservation insert with the rejected increment:
            // nothing was claimed, so nothing can leak.
            tx.rollback().await.map_err(|e| e.to_string())?;
            let usage = self.quota_usage(user_id, now_ms).await?;
            Ok((false, usage))
        }
    }

    async fn quota_release(&self, run_id: &str) -> Result<bool, String> {
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        // The DELETE ... RETURNING is both the reservation lookup and the
        // release gate: a concurrent release that already removed the row
        // returns nothing here and must not decrement again. It is also the
        // transaction's FIRST statement, so the write lock is taken up front
        // (a read-then-write upgrade can fail with SQLITE_BUSY_SNAPSHOT under
        // a concurrent admission in WAL mode).
        let reservation: Option<(String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(
            quota_sql::reservation_delete_sql(SqlPlaceholder::QuestionMark),
        ))
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        let Some((user_id, threads, memory_mb)) = reservation else {
            tx.commit().await.map_err(|e| e.to_string())?;
            return Ok(false);
        };
        sqlx::query(sqlx::AssertSqlSafe(quota_sql::usage_release_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(threads)
        .bind(threads)
        .bind(memory_mb)
        .bind(memory_mb)
        .bind(&user_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(true)
    }

    async fn quota_usage(
        &self,
        user_id: &str,
        now_ms: i64,
    ) -> Result<crate::infra::quota::QuotaUsage, String> {
        let mut conn = self.pool.acquire().await.map_err(|e| e.to_string())?;
        read_quota_usage(&mut conn, user_id, now_ms).await
    }

    async fn save_quota_config(
        &self,
        config: &crate::infra::quota::QuotaConfig,
    ) -> Result<(), String> {
        sqlx::query(sqlx::AssertSqlSafe(quota_sql::config_upsert_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(i64::from(config.max_concurrent_runs))
        .bind(i64::from(config.max_total_threads))
        .bind(config.max_total_memory_mb as i64)
        .bind(i64::from(config.max_runs_per_day))
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn load_quota_config(&self) -> Result<Option<crate::infra::quota::QuotaConfig>, String> {
        let row: Option<(i64, i64, i64, i64)> = sqlx::query_as(quota_sql::CONFIG_SELECT_SQL)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(quota_sql::config_from_row(row))
    }

    async fn quota_stale_reservations(&self) -> Result<Vec<String>, String> {
        let rows: Vec<(String,)> =
            sqlx::query_as(sqlx::AssertSqlSafe(quota_sql::stale_reservations_sql()))
                .fetch_all(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    async fn claim_run_owner(
        &self,
        run_id: &str,
        instance_id: &str,
        heartbeat_at: &str,
        stale_before: &str,
    ) -> Result<bool, String> {
        let res = sqlx::query(sqlx::AssertSqlSafe(run_sql::claim_run_owner_sql(
            SqlPlaceholder::QuestionMark,
        )))
        .bind(instance_id)
        .bind(heartbeat_at)
        .bind(run_id)
        .bind(instance_id)
        .bind(stale_before)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(res.rows_affected() > 0)
    }

    async fn heartbeat_runs(
        &self,
        instance_id: &str,
        run_ids: &[String],
        heartbeat_at: &str,
    ) -> Result<u64, String> {
        if run_ids.is_empty() {
            return Ok(0);
        }
        // Only the placeholder count is generated; every value is bound.
        let sql = run_sql::heartbeat_runs_sql(SqlPlaceholder::QuestionMark, run_ids.len());
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(heartbeat_at)
            .bind(instance_id);
        for run_id in run_ids {
            query = query.bind(run_id);
        }
        let res = query.execute(&self.pool).await.map_err(|e| e.to_string())?;
        Ok(res.rows_affected())
    }

    async fn stale_run_leases(
        &self,
        cutoff: &str,
        limit: u32,
    ) -> Result<Vec<models::StaleRunLease>, String> {
        // heartbeat_at is always written by `run_lease::heartbeat_timestamp`
        // (UTC RFC 3339 with a fixed `+00:00` suffix), so lexicographic
        // ordering is chronological ordering here. Self-owned rows are
        // included; the reaper filters the ones it is still monitoring.
        sqlx::query_as::<_, models::StaleRunLease>(sqlx::AssertSqlSafe(
            run_sql::stale_run_leases_sql(SqlPlaceholder::QuestionMark),
        ))
        .bind(cutoff)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())
    }
}

/// Read a user's durable quota counters inside (or outside) a transaction.
///
/// `runs_today` is normalized against the rolling window at read time, so an
/// expired window reports 0 without a write.
async fn read_quota_usage(
    conn: &mut sqlx::SqliteConnection,
    user_id: &str,
    now_ms: i64,
) -> Result<crate::infra::quota::QuotaUsage, String> {
    let row: Option<(i64, i64, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(
        quota_sql::usage_select_sql(SqlPlaceholder::QuestionMark),
    ))
    .bind(now_ms - crate::infra::quota::QUOTA_WINDOW_MS)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| e.to_string())?;
    Ok(quota_sql::usage_from_row(row))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::db::Pagination;
    use crate::infra::db::models;
    use uuid::Uuid;

    /// A pre-fix database must be migrated on init(): runs.pipeline_id
    /// becomes nullable and workflow_name appears.
    #[tokio::test]
    async fn test_legacy_runs_schema_migrated() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("Failed to create in-memory backend");
        // Legacy schema: pipeline_id NOT NULL, no workflow_name, no dry_run
        // (pre-#907 P3-14). Individual statements (sqlx does not batch
        // multi-statement SQL).
        for stmt in [
            "CREATE TABLE users (id TEXT PRIMARY KEY, username TEXT UNIQUE NOT NULL, role TEXT NOT NULL, auth_type TEXT NOT NULL, os_user TEXT, password_hash TEXT, created_at TEXT NOT NULL)",
            "CREATE TABLE pipelines (id TEXT PRIMARY KEY, user_id TEXT NOT NULL, name TEXT NOT NULL, version TEXT NOT NULL, toml_content TEXT NOT NULL, rules_count INTEGER NOT NULL DEFAULT 0, forked_from TEXT, visibility TEXT NOT NULL DEFAULT 'private', created_at TEXT NOT NULL, updated_at TEXT NOT NULL, FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE)",
            "CREATE TABLE runs (id TEXT PRIMARY KEY, user_id TEXT NOT NULL, pipeline_id TEXT NOT NULL, pipeline_snapshot TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'queued', phase TEXT NOT NULL DEFAULT 'parsing', pid INTEGER, workdir TEXT, started_at TEXT, finished_at TEXT, created_at TEXT NOT NULL, FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE, FOREIGN KEY (pipeline_id) REFERENCES pipelines(id) ON DELETE CASCADE)",
        ] {
            sqlx::query(stmt)
                .execute(backend.inner_pool())
                .await
                .expect("legacy schema setup");
        }

        backend.init().await.expect("migration should succeed");

        // Ad-hoc run insert (the shape the handler uses) must now work.
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind("run-1")
        .bind("default")
        .bind(Option::<String>::None)
        .bind("[workflow]")
        .bind(Some("legacy-test"))
        .bind("queued")
        .bind("parsing")
        .bind(None::<i64>)
        .bind(None::<String>)
        .bind(None::<String>)
        .bind(None::<String>)
        .bind(&now)
        .execute(backend.inner_pool())
        .await
        .expect("ad-hoc run insert must work after migration");

        let row: (Option<String>, Option<String>) =
            sqlx::query_as("SELECT pipeline_id, workflow_name FROM runs WHERE id = 'run-1'")
                .fetch_one(backend.inner_pool())
                .await
                .unwrap();
        assert_eq!(row.0, None);
        assert_eq!(row.1.as_deref(), Some("legacy-test"));
    }

    /// A pre-fix database (v0.4–v0.28 schema) must be migrated on init():
    /// users.os_user becomes nullable, legacy rows survive, and creating a
    /// password account (os_user NULL) works (issue #1723).
    #[tokio::test]
    async fn test_legacy_users_os_user_not_null_migrated() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("Failed to create in-memory backend");
        // Legacy schema: os_user NOT NULL, DATETIME created_at (pre-#997).
        for stmt in [
            "CREATE TABLE users (id TEXT PRIMARY KEY, username TEXT UNIQUE NOT NULL, role TEXT NOT NULL, auth_type TEXT NOT NULL, os_user TEXT NOT NULL, password_hash TEXT, created_at DATETIME NOT NULL)",
            "INSERT INTO users (id, username, role, auth_type, os_user, created_at) VALUES ('u-legacy-admin', 'admin', 'admin', 'password', 'oxo-flow', '2026-01-01T00:00:00Z')",
            "INSERT INTO users (id, username, role, auth_type, os_user, created_at) VALUES ('u-legacy-user', 'alice', 'user', 'password', 'alice', '2026-01-02T00:00:00Z')",
        ] {
            sqlx::query(stmt)
                .execute(backend.inner_pool())
                .await
                .expect("legacy schema setup");
        }

        backend.init().await.expect("migration should succeed");

        // users.os_user must now be nullable.
        let (os_user_notnull,): (i64,) = sqlx::query_as(
            r#"SELECT "notnull" FROM pragma_table_info('users') WHERE name = 'os_user'"#,
        )
        .fetch_one(backend.inner_pool())
        .await
        .unwrap();
        assert_eq!(os_user_notnull, 0, "os_user must be nullable");

        // Legacy rows survive the rebuild with their values intact.
        let legacy = backend
            .get_user_by_username("alice")
            .await
            .expect("get_user_by_username should succeed")
            .expect("legacy user must survive the rebuild");
        assert_eq!(legacy.id, "u-legacy-user");
        assert_eq!(legacy.role, "user");
        assert_eq!(legacy.os_user.as_deref(), Some("alice"));

        // A DB-created password account (os_user NULL) must insert cleanly.
        let created = backend
            .create_user("newuser1", "user", Some("$2b$12$hash"))
            .await
            .expect("create_user must work after migration");
        assert_eq!(created.username, "newuser1");
        assert_eq!(created.auth_type, "password");
        assert_eq!(created.os_user, None);
        assert_eq!(created.password_hash.as_deref(), Some("$2b$12$hash"));

        // The username UNIQUE constraint must be recreated: duplicates reject.
        assert!(
            backend.create_user("alice", "user", None).await.is_err(),
            "duplicate username must hit the UNIQUE constraint"
        );
    }

    async fn create_backend() -> SqliteBackend {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("Failed to create in-memory backend");
        backend.init().await.expect("Failed to init schema");
        backend
    }

    /// Create a simple user row for testing.
    async fn create_test_user(backend: &SqliteBackend, username: &str) -> models::UserRow {
        let role = if username == "admin" { "admin" } else { "user" };
        backend
            .create_user(username, role, None)
            .await
            .unwrap_or_else(|e| panic!("Failed to create user '{username}': {e}"))
    }

    /// Create a simple pipeline row for testing.
    async fn create_test_pipeline(
        backend: &SqliteBackend,
        user_id: &str,
        name: &str,
    ) -> models::PipelineRow {
        let id = Uuid::new_v4().to_string();
        let now = chrono::Utc::now().to_rfc3339();
        let pipeline = models::PipelineRow {
            id,
            user_id: user_id.to_string(),
            name: name.to_string(),
            version: "1.0.0".to_string(),
            toml_content: format!("[workflow]\nname = \"{name}\"\nversion = \"1.0.0\""),
            rules_count: 2,
            forked_from: None,
            visibility: "private".to_string(),
            created_at: now.clone(),
            updated_at: now,
            revision: 1,
        };
        backend
            .save_pipeline(&pipeline)
            .await
            .expect("Failed to save pipeline")
    }

    // -----------------------------------------------------------------------
    // Test: init creates all 8 tables
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_init_creates_tables() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("Failed to create backend");
        backend.init().await.expect("Failed to init");

        // Verify the core tables exist by querying sqlite_master
        let expected_tables = [
            "users",
            "pipelines",
            "runs",
            "sessions",
            "templates",
            "shares",
            "audit_logs",
            // The hash chain (issue #1372) is written with every audit row.
            "audit_chain",
            "audit_chain_head",
        ];

        for table in &expected_tables {
            let row: (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?")
                    .bind(table)
                    .fetch_one(backend.inner_pool())
                    .await
                    .unwrap_or_else(|_| panic!("Failed to query for table '{table}'"));
            assert_eq!(
                row.0, 1,
                "Table '{table}' should exist after init but was not found"
            );
        }

        // Verify admin user was seeded
        let admin = backend.get_user_by_username("admin").await.unwrap();
        assert!(admin.is_some(), "Admin user should be seeded");
        assert_eq!(admin.unwrap().role, "admin");
    }

    // -----------------------------------------------------------------------
    // Test: create_user + get_user_by_id roundtrip
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_create_user_roundtrip() {
        let backend = create_backend().await;

        let user = create_test_user(&backend, "alice").await;
        assert_eq!(user.username, "alice");
        assert_eq!(user.role, "user");
        assert_eq!(user.auth_type, "password");
        assert!(user.os_user.is_none());
        assert!(!user.id.is_empty());
        assert!(!user.created_at.is_empty());

        // Fetch by id
        let fetched = backend.get_user_by_id(&user.id).await.unwrap();
        assert!(fetched.is_some());
        let fetched = fetched.unwrap();
        assert_eq!(fetched.username, "alice");
        assert_eq!(fetched.role, "user");

        // Fetch by username
        let by_username = backend.get_user_by_username("alice").await.unwrap();
        assert!(by_username.is_some());
        assert_eq!(by_username.unwrap().id, user.id);

        // List users (seeded admin + default pseudo-user + alice)
        let users = backend.list_users().await.unwrap();
        assert_eq!(users.len(), 3, "Expected admin + default + alice");

        // Delete user
        backend.delete_user(&user.id).await.unwrap();
        let deleted = backend.get_user_by_id(&user.id).await.unwrap();
        assert!(deleted.is_none());
    }

    // -----------------------------------------------------------------------
    // Test: save_pipeline + get_pipeline roundtrip
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_save_pipeline_roundtrip() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "bob").await;

        let pipeline = create_test_pipeline(&backend, &user.id, "my-pipeline").await;
        assert_eq!(pipeline.name, "my-pipeline");
        assert!(!pipeline.id.is_empty());

        // Fetch by id
        let fetched = backend.get_pipeline(&pipeline.id).await.unwrap();
        assert!(fetched.is_some());
        assert_eq!(fetched.unwrap().name, "my-pipeline");

        // Upsert: update name
        let updated = models::PipelineRow {
            name: "my-pipeline-v2".to_string(),
            ..pipeline.clone()
        };
        let saved = backend.save_pipeline(&updated).await.unwrap();
        assert_eq!(saved.name, "my-pipeline-v2");
        // updated_at should have changed
        assert!(saved.updated_at > pipeline.updated_at || saved.updated_at != pipeline.updated_at);

        // Fetch again
        let fetched = backend.get_pipeline(&pipeline.id).await.unwrap().unwrap();
        assert_eq!(fetched.name, "my-pipeline-v2");

        // Delete
        backend.delete_pipeline(&pipeline.id).await.unwrap();
        let deleted = backend.get_pipeline(&pipeline.id).await.unwrap();
        assert!(deleted.is_none());
    }

    // -----------------------------------------------------------------------
    // Test: list_pipelines pagination
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_list_pipelines_pagination() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "paginator").await;

        // Create 5 pipelines
        for i in 0..5 {
            create_test_pipeline(&backend, &user.id, &format!("pipeline-{i}")).await;
        }

        // Page 1: 3 items per page
        let pag = Pagination {
            page: 1,
            per_page: 3,
        };
        let result = backend.list_pipelines(&user.id, pag).await.unwrap();
        assert_eq!(result.items.len(), 3);
        assert_eq!(result.total_items, 5);
        assert_eq!(result.total_pages, 2);
        assert_eq!(result.page, 1);

        // Page 2: 3 items per page (should have 2 remaining)
        let pag = Pagination {
            page: 2,
            per_page: 3,
        };
        let result = backend.list_pipelines(&user.id, pag).await.unwrap();
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.page, 2);

        // Page beyond results
        let pag = Pagination {
            page: 10,
            per_page: 3,
        };
        let result = backend.list_pipelines(&user.id, pag).await.unwrap();
        assert_eq!(result.items.len(), 0);
    }

    // -----------------------------------------------------------------------
    // Test: create_run + update_run_status
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_create_run_and_status() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "runner").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "run-test").await;

        // Create a run
        let run = models::RunRow {
            id: String::new(),
            user_id: user.id.clone(),
            pipeline_id: Some(pipeline.id.clone()),
            pipeline_snapshot: pipeline.toml_content.clone(),
            workflow_name: Some("run-test".to_string()),
            status: "queued".to_string(),
            phase: "parsing".to_string(),
            dry_run: false,
            pid: None,
            workdir: Some("/tmp/workdir".to_string()),
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: None,
            finished_at: None,
            created_at: String::new(),
        };
        let created_run = backend.create_run(&run).await.unwrap();
        assert!(!created_run.id.is_empty());
        assert_eq!(created_run.status, "queued");
        assert_eq!(created_run.phase, "parsing");

        // Update status to running
        backend
            .update_run_status(&created_run.id, "running", "executing")
            .await
            .unwrap();

        let running = backend.get_run(&created_run.id).await.unwrap().unwrap();
        assert_eq!(running.status, "running");
        assert!(running.started_at.is_some());

        // List runs for user
        let pag = Pagination::default();
        let runs = backend.list_runs(&user.id, pag).await.unwrap();
        assert_eq!(runs.items.len(), 1);
        assert_eq!(runs.total_items, 1);
    }

    // -----------------------------------------------------------------------
    // Test: template CRUD
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_template_crud() {
        let backend = create_backend().await;

        let now = chrono::Utc::now().to_rfc3339();
        let template = models::TemplateRow {
            id: String::new(),
            name: "test-template".to_string(),
            category: "test".to_string(),
            description: "A test template".to_string(),
            tags: "[\"test\", \"demo\"]".to_string(),
            toml_content: "[workflow]\nname = \"test\"\nversion = \"1.0.0\"".to_string(),
            is_system: 0,
            created_by: None,
            usage_count: 0,
            created_at: now.clone(),
            updated_at: now,
        };

        // Save template
        let saved = backend.save_template(&template).await.unwrap();
        assert!(!saved.id.is_empty());
        assert_eq!(saved.name, "test-template");

        // Get template
        let fetched = backend.get_template(&saved.id).await.unwrap().unwrap();
        assert_eq!(fetched.name, "test-template");

        // List templates
        let templates = backend.list_templates().await.unwrap();
        let our_template = templates.iter().find(|t| t.id == saved.id);
        assert!(our_template.is_some());

        // Update template
        let updated = models::TemplateRow {
            name: "updated-template".to_string(),
            usage_count: 5,
            ..saved
        };
        backend.save_template(&updated).await.unwrap();
        let fetched = backend.get_template(&updated.id).await.unwrap().unwrap();
        assert_eq!(fetched.name, "updated-template");
        assert_eq!(fetched.usage_count, 5);

        // Delete template
        backend.delete_template(&updated.id).await.unwrap();
        let deleted = backend.get_template(&updated.id).await.unwrap();
        assert!(deleted.is_none());
    }

    // -----------------------------------------------------------------------
    // Test: session create + get + delete + cleanup
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_session_flow() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "session-test").await;

        let token = Uuid::new_v4().to_string();
        let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let past = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();

        // Create valid session
        backend
            .create_session(&user.id, &token, &future)
            .await
            .unwrap();

        // Get valid session
        let session = backend.get_session(&token).await.unwrap();
        assert!(session.is_some());
        assert_eq!(session.unwrap().user_id, user.id);

        // Create expired session
        let expired_token = Uuid::new_v4().to_string();
        backend
            .create_session(&user.id, &expired_token, &past)
            .await
            .unwrap();

        // Expired session should not be retrievable
        let expired = backend.get_session(&expired_token).await.unwrap();
        assert!(
            expired.is_none(),
            "Expired session should not be retrievable"
        );

        // Cleanup expired sessions
        let cleaned = backend.cleanup_expired_sessions().await.unwrap();
        assert_eq!(cleaned, 1, "Should clean up 1 expired session");

        // Delete valid session: reports one row actually removed (#1135).
        assert_eq!(backend.delete_session(&token).await.unwrap(), 1);
        let deleted = backend.get_session(&token).await.unwrap();
        assert!(deleted.is_none());
        // Second delete of the same token removes nothing (benign no-op),
        // which logout distinguishes from a real revoke.
        assert_eq!(backend.delete_session(&token).await.unwrap(), 0);
    }

    // -----------------------------------------------------------------------
    // Test: share CRUD
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_share_crud() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "share-test").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "shared-pipeline").await;

        // Create share
        let share_token = Uuid::new_v4().to_string();
        let share = models::ShareRow {
            id: String::new(),
            pipeline_id: pipeline.id.clone(),
            owner_id: user.id.clone(),
            token: share_token.clone(),
            visibility: "link".to_string(),
            expires_at: None,
            created_at: String::new(), // will be overwritten
        };
        let created = backend.create_share(&share).await.unwrap();
        assert!(!created.id.is_empty());
        assert_eq!(created.token, share_token);

        // Get share by token
        let by_token = backend.get_share_by_token(&share_token).await.unwrap();
        assert!(by_token.is_some());
        assert_eq!(by_token.unwrap().pipeline_id, pipeline.id);

        // List shares for pipeline
        let shares = backend.list_shares(&pipeline.id).await.unwrap();
        assert_eq!(shares.len(), 1);

        // Revoke share
        backend.revoke_share(&created.id).await.unwrap();
        let shares = backend.list_shares(&pipeline.id).await.unwrap();
        assert_eq!(shares.len(), 0);
    }

    // -----------------------------------------------------------------------
    // Test: audit log
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_audit_log() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "audit-test").await;

        backend
            .log_action(&user.id, "run_workflow", "pipeline-123")
            .await
            .unwrap();

        // Verify by querying directly
        let rows: Vec<models::AuditLogRow> =
            sqlx::query_as("SELECT * FROM audit_logs WHERE user_id = ? ORDER BY timestamp DESC")
                .bind(&user.id)
                .fetch_all(backend.inner_pool())
                .await
                .unwrap();

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, "run_workflow");
        assert_eq!(rows[0].target, "pipeline-123");
    }

    // -----------------------------------------------------------------------
    // Test: health
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_health() {
        let backend = create_backend().await;
        let healthy = backend.health().await.unwrap();
        assert!(healthy);
    }

    // -----------------------------------------------------------------------
    // Test: record_run_terminal (cancelled)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_record_run_terminal_cancelled() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "cancel-test").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "cancel-pipeline").await;

        let run = models::RunRow {
            id: String::new(),
            user_id: user.id.clone(),
            pipeline_id: Some(pipeline.id.clone()),
            pipeline_snapshot: pipeline.toml_content.clone(),
            workflow_name: None,
            status: "running".to_string(),
            phase: "executing".to_string(),
            dry_run: false,
            pid: None,
            workdir: None,
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: Some(chrono::Utc::now().to_rfc3339()),
            finished_at: None,
            created_at: String::new(),
        };
        let created = backend.create_run(&run).await.unwrap();

        let applied = backend
            .record_run_terminal(
                &created.id,
                "cancelled",
                "cancelled",
                &chrono::Utc::now().to_rfc3339(),
            )
            .await
            .unwrap();
        assert!(applied, "first terminal write must apply");
        let cancelled = backend.get_run(&created.id).await.unwrap().unwrap();
        assert_eq!(cancelled.status, "cancelled");
        assert_eq!(cancelled.phase, "cancelled");
        assert!(cancelled.finished_at.is_some());
    }

    // -----------------------------------------------------------------------
    // Test: first terminal state wins (cancel vs. late failure race)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_terminal_state_is_never_overwritten_by_late_failure() {
        // Arrange — a running run cancelled by the user.
        let backend = create_backend().await;
        let user = create_test_user(&backend, "terminal-race").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "terminal-race-pipeline").await;

        let run = models::RunRow {
            id: String::new(),
            user_id: user.id.clone(),
            pipeline_id: Some(pipeline.id.clone()),
            pipeline_snapshot: pipeline.toml_content.clone(),
            workflow_name: None,
            status: "running".to_string(),
            phase: "executing".to_string(),
            dry_run: false,
            pid: None,
            workdir: None,
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: Some(chrono::Utc::now().to_rfc3339()),
            finished_at: None,
            created_at: String::new(),
        };
        let created = backend.create_run(&run).await.unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        assert!(
            backend
                .record_run_terminal(&created.id, "cancelled", "cancelled", &now)
                .await
                .unwrap()
        );

        // Act — the remote launch/poll failure path fires late.
        let applied = backend
            .record_run_terminal(&created.id, "failed", "failed", &now)
            .await
            .unwrap();

        // Assert — the cancelled terminal state survives untouched.
        assert!(!applied, "a late failure must not rewrite a terminal row");
        let row = backend.get_run(&created.id).await.unwrap().unwrap();
        assert_eq!(row.status, "cancelled");
        assert_eq!(row.phase, "cancelled");
    }

    // -----------------------------------------------------------------------
    // Test: transition_run_status CAS semantics (RB-07 / #1256)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_transition_run_status_is_compare_and_set() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "cas-transition").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "cas-pipeline").await;

        let run = models::RunRow {
            id: String::new(),
            user_id: user.id.clone(),
            pipeline_id: Some(pipeline.id.clone()),
            pipeline_snapshot: pipeline.toml_content.clone(),
            workflow_name: None,
            status: "running".to_string(),
            phase: "executing".to_string(),
            dry_run: false,
            pid: None,
            workdir: None,
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: Some(chrono::Utc::now().to_rfc3339()),
            finished_at: None,
            created_at: String::new(),
        };
        let created = backend.create_run(&run).await.unwrap();

        // Move running -> paused: the admissible origin matches, so the row
        // moves and the call reports it.
        let moved = backend
            .transition_run_status(&created.id, &["running"], "paused", "paused: user")
            .await
            .unwrap();
        assert!(moved, "running is an admissible origin — row must move");
        let paused = backend.get_run(&created.id).await.unwrap().unwrap();
        assert_eq!(paused.status, "paused");
        assert_eq!(paused.phase, "paused: user");

        // A second transition from the now-stale origin moves nothing: this
        // is the lost race the guard exists for.
        let clobbered = backend
            .transition_run_status(&created.id, &["running"], "paused", "paused: again")
            .await
            .unwrap();
        assert!(!clobbered, "a stale origin must not move the row");
        let row = backend.get_run(&created.id).await.unwrap().unwrap();
        assert_eq!(row.phase, "paused: user", "the row is unchanged");

        // Concurrent cancel vs. finalize: only the first terminal write wins,
        // and a blocked CAS from `running` cannot resurrect a paused row.
        let now = chrono::Utc::now().to_rfc3339();
        assert!(
            backend
                .record_run_terminal(&created.id, "cancelled", "cancelled", &now)
                .await
                .unwrap()
        );
        let late = backend
            .transition_run_status(&created.id, &["paused"], "running", "executing")
            .await
            .unwrap();
        assert!(!late, "a paused origin no longer holds — resume must lose");
        let row = backend.get_run(&created.id).await.unwrap().unwrap();
        assert_eq!(row.status, "cancelled");
    }

    #[tokio::test]
    async fn test_transition_run_status_unknown_id_moves_nothing() {
        let backend = create_backend().await;
        let moved = backend
            .transition_run_status("no-such-run", &["running"], "paused", "paused")
            .await
            .unwrap();
        assert!(!moved, "an absent row never reports a move");
    }

    // -----------------------------------------------------------------------
    // Test: latest terminal run lookup renders the shared terminal set
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_latest_terminal_run_for_pipeline_reads_the_shared_terminal_set() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "terminal-lookup").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "terminal-lookup-pipeline").await;

        let make_run = |status: &str, created_at: &str| models::RunRow {
            id: String::new(),
            user_id: user.id.clone(),
            pipeline_id: Some(pipeline.id.clone()),
            pipeline_snapshot: pipeline.toml_content.clone(),
            workflow_name: None,
            status: status.to_string(),
            phase: "executing".to_string(),
            dry_run: false,
            pid: None,
            workdir: None,
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: None,
            finished_at: None,
            created_at: created_at.to_string(),
        };

        // A live run is not terminal, so the lookup finds nothing.
        let run = backend
            .create_run(&make_run("queued", "2026-01-01T00:00:00Z"))
            .await
            .unwrap();
        assert!(
            backend
                .get_latest_terminal_run_for_pipeline(&pipeline.id)
                .await
                .unwrap()
                .is_none(),
            "a live run must not satisfy the terminal lookup"
        );

        // Finalizing it makes it terminal; finished_at is returned.
        assert!(
            backend
                .record_run_terminal(&run.id, "completed", "completed", "2026-01-02T01:00:00Z")
                .await
                .unwrap()
        );
        let (status, finished_at) = backend
            .get_latest_terminal_run_for_pipeline(&pipeline.id)
            .await
            .unwrap()
            .expect("a terminal run exists");
        assert_eq!(status, "completed");
        assert_eq!(finished_at.as_deref(), Some("2026-01-02T01:00:00Z"));
    }

    // -----------------------------------------------------------------------
    // Test: list_runs pagination
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_list_runs_pagination() {
        let backend = create_backend().await;
        let user = create_test_user(&backend, "list-runs").await;
        let pipeline = create_test_pipeline(&backend, &user.id, "list-runs-pipeline").await;

        for _i in 0..7 {
            let run = models::RunRow {
                id: String::new(),
                user_id: user.id.clone(),
                pipeline_id: Some(pipeline.id.clone()),
                pipeline_snapshot: pipeline.toml_content.clone(),
                workflow_name: None,
                status: "completed".to_string(),
                phase: "reporting".to_string(),
                dry_run: false,
                pid: None,
                workdir: None,
                config_overrides: None,
                artifacts_incomplete: None,
                cluster_id: None,
                started_at: None,
                finished_at: None,
                created_at: String::new(),
            };
            backend.create_run(&run).await.unwrap();
        }

        let pag = Pagination {
            page: 1,
            per_page: 4,
        };
        let result = backend.list_runs(&user.id, pag).await.unwrap();
        assert_eq!(result.items.len(), 4);
        assert_eq!(result.total_items, 7);
        assert_eq!(result.total_pages, 2);

        let pag = Pagination {
            page: 2,
            per_page: 4,
        };
        let result = backend.list_runs(&user.id, pag).await.unwrap();
        assert_eq!(result.items.len(), 3);
    }

    // -----------------------------------------------------------------------
    // Test: legacy 'success' status migrates to 'completed'
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_legacy_success_status_migrates_to_completed() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("Failed to create in-memory backend");
        backend.init().await.expect("schema init");

        sqlx::query(
            "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at)
             VALUES ('legacy-1', 'default', '', 'wf', 'success', 'executing', NULL, '', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', '2026-01-01T00:00:00Z')",
        )
        .execute(backend.inner_pool())
        .await
        .unwrap();

        // Re-init is idempotent and re-runs the migration.
        backend.init().await.expect("re-init");
        let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = 'legacy-1'")
            .fetch_one(backend.inner_pool())
            .await
            .unwrap();
        assert_eq!(status, "completed");

        // Non-success rows are untouched.
        sqlx::query("UPDATE runs SET status = 'failed' WHERE id = 'legacy-1'")
            .execute(backend.inner_pool())
            .await
            .unwrap();
        backend.init().await.expect("re-init again");
        let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = 'legacy-1'")
            .fetch_one(backend.inner_pool())
            .await
            .unwrap();
        assert_eq!(status, "failed");
    }

    // -----------------------------------------------------------------------
    // Test: init_pool global singleton
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn test_global_pool() {
        // Reset: use a fresh in-memory URL
        let url = "sqlite::memory:";
        init_pool(url).await.expect("in-memory pool init");
        let p = pool();
        let row: (i64,) = sqlx::query_as("SELECT 1").fetch_one(p).await.unwrap();
        assert_eq!(row.0, 1);
    }

    #[tokio::test]
    async fn test_run_nodes_and_cursor_pagination() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("memory backend");
        backend.init().await.expect("init");

        let user = backend
            .create_user("alice", "user", None)
            .await
            .expect("user create");

        let run = models::RunRow {
            id: "run-nodes-test".into(),
            user_id: user.id.clone(),
            pipeline_id: None,
            pipeline_snapshot: "[workflow]\nname = \"test\"".into(),
            workflow_name: Some("test".into()),
            status: "running".into(),
            phase: "executing".into(),
            dry_run: false,
            pid: Some(12345),
            workdir: Some("/tmp/test".into()),
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: Some("timestamp-start".into()),
            finished_at: None,
            created_at: "timestamp-created-1".into(),
        };
        backend.create_run(&run).await.expect("create run");

        let node = models::RunNodeRow {
            run_id: run.id.clone(),
            rule_name: "fastp_trim".into(),
            status: "running".into(),
            exit_code: None,
            started_at: Some("timestamp-node-start".into()),
            finished_at: None,
        };
        backend.upsert_run_node(&node).await.expect("upsert node");

        let nodes = backend.list_run_nodes(&run.id).await.expect("list nodes");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].rule_name, "fastp_trim");
        assert_eq!(nodes[0].status, "running");

        let updated_node = models::RunNodeRow {
            run_id: run.id.clone(),
            rule_name: "fastp_trim".into(),
            status: "completed".into(),
            exit_code: Some(0),
            started_at: None,
            finished_at: Some("timestamp-node-end".into()),
        };
        backend
            .upsert_run_node(&updated_node)
            .await
            .expect("update node");

        let nodes = backend.list_run_nodes(&run.id).await.expect("list nodes");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].status, "completed");
        assert_eq!(nodes[0].exit_code, Some(0));
        assert_eq!(nodes[0].started_at, Some("timestamp-node-start".into()));
        assert_eq!(nodes[0].finished_at, Some("timestamp-node-end".into()));

        let filters = models::RunFilters {
            user_id: Some(user.id.clone()),
            status: Some("running".into()),
            q: None,
            cursor: None,
            limit: 10,
        };
        let page = backend.list_runs_cursor(&filters).await.expect("page");
        assert_eq!(page.total, 1);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, "run-nodes-test");
    }
}

#[cfg(test)]
mod workdir_guard_tests {
    use super::*;
    use crate::infra::db::models;

    fn pipeline_row(id: &str, pipeline_id: &str, workdir: &str) -> models::RunRow {
        models::RunRow {
            pipeline_id: Some(pipeline_id.into()),
            ..row(id, "queued", workdir)
        }
    }

    /// Runs carry FKs to `users` and `pipelines`; seed both so the guarded
    /// insert is exercised against a schema-valid row.
    async fn seed_run_parents(backend: &SqliteBackend, pipeline_id: &str) {
        let pool = backend.inner_pool();
        sqlx::query(
            "INSERT OR IGNORE INTO users (id, username, role, auth_type, created_at) \
             VALUES ('default', 'default', 'admin', 'password', '2026-01-01T00:00:00Z')",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT OR IGNORE INTO pipelines (id, user_id, name, version, toml_content, created_at, updated_at) \
             VALUES (?, 'default', 'guarded', '1.0.0', '[workflow]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(pipeline_id)
        .execute(pool)
        .await
        .unwrap();
    }

    fn row(id: &str, status: &str, workdir: &str) -> models::RunRow {
        models::RunRow {
            id: id.into(),
            user_id: "default".into(),
            pipeline_id: None,
            pipeline_snapshot: "[workflow]".into(),
            workflow_name: Some("wf".into()),
            status: status.into(),
            phase: "parsing".into(),
            dry_run: false,
            pid: None,
            workdir: Some(workdir.into()),
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: None,
            finished_at: None,
            created_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    #[tokio::test]
    async fn workdir_guard_rejects_a_second_live_run() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        let pool = backend.inner_pool();

        // The first insert claims the idle workdir via the StorageBackend trait.
        assert!(
            backend
                .create_run_if_workdir_idle(&row("r1", "queued", "/wd"))
                .await
                .unwrap()
        );
        // A second live run for the SAME workdir is rejected — the atomic
        // guard is what stops concurrent retries from double-spawning.
        assert!(
            !backend
                .create_run_if_workdir_idle(&row("r2", "queued", "/wd"))
                .await
                .unwrap()
        );
        // A different workdir is unaffected.
        assert!(
            backend
                .create_run_if_workdir_idle(&row("r3", "queued", "/other"))
                .await
                .unwrap()
        );
        // Terminal runs do not hold the workdir: everything failed → free.
        sqlx::query("UPDATE runs SET status = 'failed'")
            .execute(pool)
            .await
            .unwrap();
        assert!(
            backend
                .create_run_if_workdir_idle(&row("r4", "queued", "/wd"))
                .await
                .unwrap()
        );
    }

    /// Audit RB-02: one live run per saved pipeline, even though each run's
    /// workdir is unique (the workdir guard would admit both).
    #[tokio::test]
    async fn pipeline_guard_rejects_a_second_live_run_of_the_same_pipeline() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        let pool = backend.inner_pool();
        seed_run_parents(&backend, "pipe-a").await;
        seed_run_parents(&backend, "pipe-b").await;

        assert!(
            backend
                .create_run_if_pipeline_idle(&pipeline_row("p1", "pipe-a", "/run-1"))
                .await
                .unwrap()
        );
        // Different workdir, same pipeline: still rejected.
        assert!(
            !backend
                .create_run_if_pipeline_idle(&pipeline_row("p2", "pipe-a", "/run-2"))
                .await
                .unwrap()
        );
        // Independent pipelines are unaffected.
        assert!(
            backend
                .create_run_if_pipeline_idle(&pipeline_row("p3", "pipe-b", "/run-2"))
                .await
                .unwrap()
        );
        // Terminal runs release the pipeline.
        sqlx::query("UPDATE runs SET status = 'failed'")
            .execute(pool)
            .await
            .unwrap();
        assert!(
            backend
                .create_run_if_pipeline_idle(&pipeline_row("p4", "pipe-a", "/run-3"))
                .await
                .unwrap()
        );
    }

    /// The guarded insert is a single statement: two concurrent creates for
    /// one pipeline produce exactly one admitted row.
    #[tokio::test]
    async fn pipeline_guard_is_atomic_under_concurrent_inserts() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        seed_run_parents(&backend, "pipe-c").await;

        let first = pipeline_row("c1", "pipe-c", "/c-1");
        let second = pipeline_row("c2", "pipe-c", "/c-2");
        let (a, b) = tokio::join!(
            backend.create_run_if_pipeline_idle(&first),
            backend.create_run_if_pipeline_idle(&second)
        );
        let admitted = [a.unwrap(), b.unwrap()];
        assert_eq!(
            admitted.iter().filter(|admitted| **admitted).count(),
            1,
            "exactly one concurrent create may be admitted: {admitted:?}"
        );
    }

    /// The guarded insert must serialize across a POOLED, file-backed
    /// database (multiple connections), not just the single-connection
    /// in-memory fixture: two concurrent claims still admit exactly one row
    /// and the loser sees `false`, never a `SQLITE_BUSY` error. This checks
    /// the guard's cross-connection behavior only — it does NOT isolate the
    /// partial unique index (the claim is already covered by `NOT EXISTS` on
    /// SQLite; see `pipeline_unique_index_blocks_the_other_guard_column` and
    /// `live_admission_indexes_reject_bare_duplicate_live_rows` for the
    /// index mechanism).
    #[tokio::test]
    async fn pipeline_guard_serializes_across_pooled_connections() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!(
            "sqlite:{}?mode=rwc",
            dir.path().join("admission.db").display()
        );
        let backend = SqliteBackend::new(&url).await.expect("file-backed backend");
        backend.init().await.expect("schema init");
        seed_run_parents(&backend, "pipe-pooled").await;

        let first = pipeline_row("pooled-1", "pipe-pooled", "/pooled-1");
        let second = pipeline_row("pooled-2", "pipe-pooled", "/pooled-2");
        let (a, b) = tokio::join!(
            backend.create_run_if_pipeline_idle(&first),
            backend.create_run_if_pipeline_idle(&second)
        );
        let admitted = [a.unwrap(), b.unwrap()];
        assert_eq!(
            admitted.iter().filter(|admitted| **admitted).count(),
            1,
            "exactly one pooled concurrent create may be admitted: {admitted:?}"
        );

        let live: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM runs WHERE pipeline_id = 'pipe-pooled' \
             AND status IN ('queued', 'running', 'paused')",
        )
        .fetch_one(backend.inner_pool())
        .await
        .unwrap();
        assert_eq!(live, 1, "only one live row may exist for the pipeline");
    }

    /// F2 isolation (review of #1218): the guard COLUMN and the partial
    /// unique INDEX are two independent mechanisms, and each alone rejects
    /// the loser. The end-to-end concurrency test cannot tell them apart —
    /// on SQLite either one is sufficient — so this pins the interplay
    /// directly:
    ///
    /// 1. a WORKDIR-guarded claim (the "wrong" column for a saved-pipeline
    ///    run) still loses when the row collides on `pipeline_id`, because
    ///    `idx_runs_live_pipeline` rejects it — the index alone protects a
    ///    future `claim_run_row` refactor;
    /// 2. a PIPELINE-guarded claim is likewise rejected against an existing
    ///    live row both when it collides on `pipeline_id` (the `NOT EXISTS`
    ///    predicate) and when it collides on `workdir` (the workdir index).
    ///
    /// If `idx_runs_live_pipeline` is dropped or made non-unique, step 1
    /// admits the second row and this test fails — the property the reviewer
    /// found unprotected.
    #[tokio::test]
    async fn pipeline_unique_index_blocks_the_other_guard_column() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        seed_run_parents(&backend, "pipe-f2").await;

        // A live saved-pipeline run exists.
        assert!(
            backend
                .create_run_if_pipeline_idle(&pipeline_row("f2-live", "pipe-f2", "/f2-live"))
                .await
                .unwrap()
        );

        // (1) Same pipeline, DIFFERENT workdir, but claimed through the
        // WORKDIR guard: the `NOT EXISTS` predicate on workdir passes, so
        // only the partial unique index on pipeline_id can reject it.
        assert!(
            !backend
                .create_run_if_workdir_idle(&pipeline_row("f2-loser", "pipe-f2", "/f2-other"))
                .await
                .unwrap(),
            "idx_runs_live_pipeline must reject a same-pipeline row even when the \
             guard column is `workdir`"
        );

        // (2a) The PIPELINE guard rejects a pipeline_id collision via
        // `NOT EXISTS`, independent of any index.
        assert!(
            !backend
                .create_run_if_pipeline_idle(&pipeline_row("f2-loser", "pipe-f2", "/f2-other"))
                .await
                .unwrap(),
            "the pipeline guard's NOT EXISTS must reject a same-pipeline row"
        );

        // (2b) A workdir collision under the PIPELINE guard is rejected by
        // `idx_runs_live_workdir` (different pipeline, same workdir).
        assert!(
            !backend
                .create_run_if_pipeline_idle(&pipeline_row("f2-loser", "pipe-f2", "/f2-live"))
                .await
                .unwrap(),
            "idx_runs_live_workdir must reject a same-workdir row even when the \
             guard column is `pipeline_id`"
        );

        let live: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM runs WHERE status IN ('queued', 'running', 'paused')",
        )
        .fetch_one(backend.inner_pool())
        .await
        .unwrap();
        assert_eq!(live, 1, "only the first live row may exist");
    }

    /// The partial unique indexes are the enforcement layer, not just a
    /// micro-optimization: a raw insert that bypasses the guarded statement
    /// cannot stack a second live row on the same pipeline or workdir, while
    /// a terminal row releases the slot.
    #[tokio::test]
    async fn live_admission_indexes_reject_bare_duplicate_live_rows() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        seed_run_parents(&backend, "pipe-idx").await;
        let pool = backend.inner_pool();

        assert!(
            backend
                .create_run_if_pipeline_idle(&pipeline_row("idx-1", "pipe-idx", "/idx-1"))
                .await
                .unwrap()
        );
        let duplicate = sqlx::query(
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, status, phase, workdir, created_at) \
             VALUES ('idx-2', 'default', 'pipe-idx', '[workflow]', 'queued', 'parsing', '/idx-2', '2026-01-01T00:00:00Z')",
        )
        .execute(pool)
        .await
        .expect_err("a second live row for the pipeline must violate the partial unique index");
        assert!(
            duplicate.to_string().contains("UNIQUE"),
            "expected a UNIQUE violation, got: {duplicate}"
        );

        // Terminal transitions leave the partial index scope.
        sqlx::query("UPDATE runs SET status = 'completed' WHERE id = 'idx-1'")
            .execute(pool)
            .await
            .unwrap();
        assert!(
            backend
                .create_run_if_pipeline_idle(&pipeline_row("idx-3", "pipe-idx", "/idx-3"))
                .await
                .unwrap()
        );

        // Same contract for the workdir scope (ad-hoc runs).
        assert!(
            backend
                .create_run_if_workdir_idle(&row("wd-1", "queued", "/shared-wd"))
                .await
                .unwrap()
        );
        let duplicate = sqlx::query(
            "INSERT INTO runs (id, user_id, pipeline_snapshot, status, phase, workdir, created_at) \
             VALUES ('wd-2', 'default', '[workflow]', 'queued', 'parsing', '/shared-wd', '2026-01-01T00:00:00Z')",
        )
        .execute(pool)
        .await
        .expect_err("a second live row for the workdir must violate the partial unique index");
        assert!(
            duplicate.to_string().contains("UNIQUE"),
            "expected a UNIQUE violation, got: {duplicate}"
        );
        sqlx::query("UPDATE runs SET status = 'failed' WHERE id = 'wd-1'")
            .execute(pool)
            .await
            .unwrap();
        assert!(
            backend
                .create_run_if_workdir_idle(&row("wd-3", "queued", "/shared-wd"))
                .await
                .unwrap()
        );
    }

    /// A pipeline guard without a pipeline id fails loudly instead of
    /// degrading into an unguarded insert.
    #[tokio::test]
    async fn pipeline_guard_requires_a_pipeline_id() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        let err = backend
            .create_run_if_pipeline_idle(&row("no-pipe", "queued", "/wd"))
            .await
            .expect_err("missing pipeline id must be rejected");
        assert!(err.contains("pipeline_id"), "{err}");
    }

    /// `live_run_for_workdir` finds the live successor sharing a terminal
    /// predecessor's workdir, ignores the excluded run itself, and only
    /// reports live (`queued`/`running`/`paused`) rows.
    #[tokio::test]
    async fn live_run_for_workdir_reports_the_other_live_successor() {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        let pool = backend.inner_pool();

        // Terminal predecessor and live successor share one workdir — the
        // retry / resume-checkpoint / apply-repair shape.
        assert!(
            backend
                .create_run_if_workdir_idle(&row("pred", "completed", "/shared"))
                .await
                .unwrap()
        );
        assert!(
            backend
                .create_run_if_workdir_idle(&row("succ", "running", "/shared"))
                .await
                .unwrap()
        );
        assert_eq!(
            backend
                .live_run_for_workdir("/shared", "pred")
                .await
                .unwrap(),
            Some("succ".to_string()),
            "the terminal predecessor must see its live successor"
        );
        assert_eq!(
            backend
                .live_run_for_workdir("/shared", "succ")
                .await
                .unwrap(),
            None,
            "a live run excluding itself has no other live run on the workdir"
        );
        // A different workdir never matches.
        assert_eq!(
            backend
                .live_run_for_workdir("/elsewhere", "pred")
                .await
                .unwrap(),
            None
        );

        // Every live status counts; terminal successors do not.
        for status in ["queued", "paused"] {
            sqlx::query("UPDATE runs SET status = ? WHERE id = 'succ'")
                .bind(status)
                .execute(pool)
                .await
                .unwrap();
            assert_eq!(
                backend
                    .live_run_for_workdir("/shared", "pred")
                    .await
                    .unwrap(),
                Some("succ".to_string()),
                "status {status} is live"
            );
        }
        for status in ["completed", "failed", "cancelled"] {
            sqlx::query("UPDATE runs SET status = ? WHERE id = 'succ'")
                .bind(status)
                .execute(pool)
                .await
                .unwrap();
            assert_eq!(
                backend
                    .live_run_for_workdir("/shared", "pred")
                    .await
                    .unwrap(),
                None,
                "status {status} is terminal and must not count as live"
            );
        }
    }
}

#[cfg(test)]
mod ai_provider_config_tests {
    use super::*;
    use crate::infra::db::models;

    async fn backend() -> SqliteBackend {
        let backend = SqliteBackend::new("sqlite::memory:")
            .await
            .expect("in-memory backend");
        backend.init().await.expect("schema init");
        backend
    }

    fn row(user_id: Option<&str>, provider: &str, api_key: &str) -> models::AiProviderConfigRow {
        let now = chrono::Utc::now().to_rfc3339();
        models::AiProviderConfigRow {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.map(str::to_string),
            provider: provider.to_string(),
            api_key: Some(api_key.to_string()),
            api_url: Some("https://ai.example.test".to_string()),
            model: Some("test-model".to_string()),
            search_enabled: 1,
            monitor_enabled: 1,
            auto_retry_enabled: 0,
            max_correction_rounds: 3,
            created_at: now.clone(),
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn server_config_upsert_is_idempotent_and_can_preserve_key() {
        let backend = backend().await;

        let saved = backend
            .save_ai_provider_config(&row(None, "openai", "first-key"), false)
            .await
            .expect("first server save");
        assert_eq!(saved.provider, "openai");

        // Same provider + preserve keeps the stored key.
        let same = backend
            .save_ai_provider_config(&row(None, "openai", "ignored-same-key"), true)
            .await
            .expect("same-provider preserve");
        assert_eq!(same.provider, "openai");
        assert_eq!(same.api_key.as_deref(), Some("first-key"));

        // Provider switch + preserve MUST NOT keep the old vendor's key
        // (issue #1694): the new provider gets the row's supplied key.
        let update = row(None, "claude", "ignored-new-key");
        let saved = backend
            .save_ai_provider_config(&update, true)
            .await
            .expect("server update");
        assert_eq!(saved.provider, "claude");
        assert_eq!(saved.api_key.as_deref(), Some("ignored-new-key"));

        let count: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM ai_provider_config WHERE user_id IS NULL")
                .fetch_one(backend.inner_pool())
                .await
                .expect("server row count");
        assert_eq!(count.0, 1);

        let replaced = backend
            .save_ai_provider_config(&row(None, "ollama", "replacement"), false)
            .await
            .expect("server key replacement");
        assert_eq!(replaced.api_key.as_deref(), Some("replacement"));
    }

    #[tokio::test]
    async fn user_configs_upsert_without_cross_scope_leakage() {
        let backend = backend().await;
        let alice = backend.create_user("alice", "user", None).await.unwrap();
        let bob = backend.create_user("bob", "user", None).await.unwrap();

        backend
            .save_ai_provider_config(&row(Some(&alice.id), "openai", "alice-key"), false)
            .await
            .unwrap();
        // Same provider + preserve keeps the stored key.
        let same = backend
            .save_ai_provider_config(&row(Some(&alice.id), "openai", "ignored-same"), true)
            .await
            .unwrap();
        assert_eq!(same.provider, "openai");
        assert_eq!(same.api_key.as_deref(), Some("alice-key"));
        // Provider switch + preserve MUST NOT carry the old key across.
        let update = row(Some(&alice.id), "claude", "ignored");
        let saved = backend
            .save_ai_provider_config(&update, true)
            .await
            .unwrap();
        assert_eq!(saved.provider, "claude");
        assert_eq!(saved.api_key.as_deref(), Some("ignored"));

        backend
            .save_ai_provider_config(&row(Some(&bob.id), "openai", "bob-key"), false)
            .await
            .unwrap();
        let alice_row = backend
            .get_ai_provider_config(Some(&alice.id))
            .await
            .unwrap()
            .expect("alice row");
        let bob_row = backend
            .get_ai_provider_config(Some(&bob.id))
            .await
            .unwrap()
            .expect("bob row");
        assert_eq!(alice_row.api_key.as_deref(), Some("ignored"));
        assert_eq!(bob_row.api_key.as_deref(), Some("bob-key"));

        let server = backend.get_ai_provider_config(None).await.unwrap();
        assert!(server.is_none(), "user writes must not create a server row");
    }

    #[tokio::test]
    async fn api_key_lifecycle_and_touch() {
        let backend = backend().await;
        let alice = backend
            .create_user("alice_key", "user", None)
            .await
            .unwrap();

        let key = models::ApiKeyRow {
            id: Uuid::new_v4().to_string(),
            user_id: alice.id.clone(),
            name: "ci-key".to_string(),
            key_hash: "hash_alice_123".to_string(),
            created_at: SqliteBackend::now(),
            last_used_at: None,
            revoked: 0,
        };
        let created = backend.create_api_key(&key).await.expect("create key");
        assert_eq!(created.name, "ci-key");

        // List keys
        let keys = backend.list_api_keys(&alice.id).await.expect("list keys");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].name, "ci-key");
        assert!(keys[0].last_used_at.is_none());

        // Resolve key
        let touch_time = SqliteBackend::now();
        let resolved = backend
            .resolve_api_key("hash_alice_123", &touch_time)
            .await
            .expect("resolve key");
        assert_eq!(resolved, Some((alice.id.clone(), "user".to_string())));

        // Touch updated last_used_at
        let keys = backend.list_api_keys(&alice.id).await.expect("list keys");
        assert_eq!(keys[0].last_used_at.as_deref(), Some(touch_time.as_str()));

        // Revoke key
        let revoked = backend
            .revoke_api_key(&key.id, &alice.id)
            .await
            .expect("revoke key");
        assert!(revoked);

        // After revocation, resolve yields None and list is empty
        let resolved = backend
            .resolve_api_key("hash_alice_123", &touch_time)
            .await
            .expect("resolve revoked");
        assert!(resolved.is_none());
        let keys = backend.list_api_keys(&alice.id).await.expect("list keys");
        assert!(keys.is_empty());
    }

    #[tokio::test]
    async fn oauth_state_lifecycle_and_cleanup() {
        let backend = backend().await;
        let now = SqliteBackend::now();

        backend
            .store_oauth_state(
                "state-one",
                "orcid",
                "https://flows.example/cb",
                "binding-digest",
                &now,
            )
            .await
            .expect("store state");
        let consumed = backend
            .consume_oauth_state("state-one")
            .await
            .expect("consume state")
            .expect("state exists");
        assert_eq!(consumed.created_at, now);
        assert_eq!(consumed.provider, "orcid");
        assert_eq!(consumed.redirect_uri, "https://flows.example/cb");
        assert_eq!(consumed.binding_hash, "binding-digest");

        // Single use
        let second = backend
            .consume_oauth_state("state-one")
            .await
            .expect("consume again");
        assert!(second.is_none());

        // Pruning
        let old = (chrono::Utc::now() - chrono::Duration::hours(25)).to_rfc3339();
        backend
            .store_oauth_state(
                "state-old",
                "orcid",
                "https://flows.example/cb",
                "binding-digest",
                &old,
            )
            .await
            .expect("store old");
        backend
            .store_oauth_state(
                "state-fresh",
                "orcid",
                "https://flows.example/cb",
                "binding-digest",
                &now,
            )
            .await
            .expect("store fresh");

        let cutoff = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let pruned = backend
            .cleanup_stale_oauth_states(&cutoff)
            .await
            .expect("cleanup");
        assert_eq!(pruned, 1);

        assert!(
            backend
                .consume_oauth_state("state-old")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            backend
                .consume_oauth_state("state-fresh")
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn oauth_state_is_consumed_at_most_once_under_concurrency() {
        let backend = backend().await;
        let now = SqliteBackend::now();
        backend
            .store_oauth_state(
                "concurrent-state",
                "orcid",
                "https://flows.example/cb",
                "binding-digest",
                &now,
            )
            .await
            .expect("store state");

        let (first, second) = tokio::join!(
            backend.consume_oauth_state("concurrent-state"),
            backend.consume_oauth_state("concurrent-state")
        );
        let consumed = usize::from(first.expect("first consume").is_some())
            + usize::from(second.expect("second consume").is_some());
        assert_eq!(
            consumed, 1,
            "a CSRF state must be accepted by exactly one callback"
        );
    }

    #[tokio::test]
    async fn user_deletion_cascades_credentials() {
        let backend = backend().await;
        let charlie = backend
            .create_user("charlie_cred", "user", None)
            .await
            .unwrap();

        let token = "session_charlie_tok";
        let expires = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        backend
            .create_session(&charlie.id, token, &expires)
            .await
            .unwrap();

        let key = models::ApiKeyRow {
            id: Uuid::new_v4().to_string(),
            user_id: charlie.id.clone(),
            name: "charlie-key".to_string(),
            key_hash: "hash_charlie_456".to_string(),
            created_at: SqliteBackend::now(),
            last_used_at: None,
            revoked: 0,
        };
        backend.create_api_key(&key).await.unwrap();

        // Delete charlie
        backend
            .delete_user(&charlie.id)
            .await
            .expect("delete charlie");

        // Sessions cascaded
        assert!(backend.get_session(token).await.unwrap().is_none());

        // API keys cascaded
        assert!(backend.list_api_keys(&charlie.id).await.unwrap().is_empty());
        let touch = SqliteBackend::now();
        assert!(
            backend
                .resolve_api_key("hash_charlie_456", &touch)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn audit_log_extended_and_metrics() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        // Initial metrics
        let (active, total) = backend.get_run_metrics().await.unwrap();
        assert_eq!(active, 0);
        assert_eq!(total, 0);

        // Record audit logs
        let past = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        backend
            .record_audit_log(
                "alice",
                "POST /api/runs",
                "/api/runs",
                "success",
                Some("{\"status\":200}"),
            )
            .await
            .unwrap();
        backend
            .record_audit_log(
                "bob",
                "DELETE /api/runs/1",
                "/api/runs/1",
                "failure",
                Some("{\"status\":403}"),
            )
            .await
            .unwrap();

        let (entries, total_entries) = backend.list_audit_logs(&past, 10, 0).await.unwrap();
        assert_eq!(total_entries, 2);
        assert_eq!(entries.len(), 2);

        let recent = backend.list_recent_audit_logs(1).await.unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].user_id, "bob");
    }

    #[tokio::test]
    async fn webhook_config_extended() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        assert!(backend.get_webhook_config().await.unwrap().is_none());

        backend
            .save_webhook_config(
                "https://example.com/webhook",
                Some("secret123"),
                true,
                "[\"workflow_completed\"]",
                "hmac-sha256",
            )
            .await
            .unwrap();

        let cfg = backend
            .get_webhook_config()
            .await
            .unwrap()
            .expect("webhook cfg");
        assert_eq!(cfg.url, "https://example.com/webhook");
        assert_eq!(cfg.secret.as_deref(), Some("secret123"));
        assert_eq!(cfg.enabled, 1);
        assert_eq!(cfg.signature_scheme, "hmac-sha256");

        // Update without changing secret
        backend
            .save_webhook_config(
                "https://example.com/webhook2",
                None,
                false,
                "[]",
                "sha256-keyed",
            )
            .await
            .unwrap();

        let updated = backend
            .get_webhook_config()
            .await
            .unwrap()
            .expect("updated webhook cfg");
        assert_eq!(updated.url, "https://example.com/webhook2");
        assert_eq!(updated.secret.as_deref(), Some("secret123")); // Preserved by COALESCE
        assert_eq!(updated.enabled, 0);
        assert_eq!(updated.signature_scheme, "sha256-keyed");
    }

    #[tokio::test]
    async fn chat_persistence_lifecycle() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        let session_id = "test-chat-session-1";
        assert!(
            backend
                .is_chat_session_writable(session_id, "user-alice")
                .await
                .unwrap()
        );

        // Alice sends a message
        let ok = backend
            .save_chat_user_message(
                session_id,
                "user-alice",
                "Help me build RNA-seq",
                "Can you build an RNA-seq workflow?",
            )
            .await
            .unwrap();
        assert!(ok);

        // Assistant replies
        let ok = backend
            .save_chat_assistant_message(session_id, "user-alice", "Here is your workflow: ...")
            .await
            .unwrap();
        assert!(ok);

        // Bob cannot write to Alice's session
        assert!(
            !backend
                .is_chat_session_writable(session_id, "user-bob")
                .await
                .unwrap()
        );
        let rejected = backend
            .save_chat_user_message(session_id, "user-bob", "Hijack", "Hijacking message")
            .await
            .unwrap();
        assert!(!rejected);

        let sessions = backend.list_chat_sessions("user-alice", 10).await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, session_id);
        assert_eq!(sessions[0].title, "Help me build RNA-seq");

        assert!(
            backend
                .list_chat_sessions("user-bob", 10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn concurrent_chat_session_claim_has_exactly_one_owner() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        for trial in 0..32 {
            let session_id = format!("contested-chat-session-{trial}");
            let (alice, bob) = tokio::join!(
                backend.save_chat_user_message(&session_id, "user-alice", "Alice", "hello"),
                backend.save_chat_user_message(&session_id, "user-bob", "Bob", "hello")
            );
            let accepted =
                usize::from(alice.expect("Alice write")) + usize::from(bob.expect("Bob write"));
            assert_eq!(
                accepted, 1,
                "a session id must be claimed by exactly one concurrent writer"
            );
        }

        let alice_sessions = backend.list_chat_sessions("user-alice", 100).await.unwrap();
        let bob_sessions = backend.list_chat_sessions("user-bob", 100).await.unwrap();
        assert_eq!(
            alice_sessions.len() + bob_sessions.len(),
            32,
            "each session must appear only in one user's history"
        );
    }

    #[tokio::test]
    async fn cluster_persistence_lifecycle() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        assert!(backend.list_clusters().await.unwrap().is_empty());

        let cluster = models::ClusterRow {
            id: "cluster-alpha".to_string(),
            name: "Alpha HPC".to_string(),
            ssh_host: "alpha.hpc.org".to_string(),
            ssh_port: 22,
            ssh_user: Some("slurm_user".to_string()),
            ssh_key: None,
            scheduler: Some("slurm".to_string()),
            remote_dir: Some("/scratch/runs".to_string()),
            enabled: true,
            created_at: SqliteBackend::now(),
        };

        backend.save_cluster(&cluster, false).await.unwrap();
        let list = backend.list_clusters().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "cluster-alpha");

        let fetched = backend
            .get_cluster("cluster-alpha")
            .await
            .unwrap()
            .expect("fetched");
        assert_eq!(fetched.name, "Alpha HPC");

        let deleted = backend.delete_cluster("cluster-alpha").await.unwrap();
        assert!(deleted);
        assert!(
            backend
                .get_cluster("cluster-alpha")
                .await
                .unwrap()
                .is_none()
        );
        assert!(!backend.delete_cluster("cluster-alpha").await.unwrap());
    }

    /// Issue #1769: the upsert keeps a stored SSH key when the incoming row
    /// carries `ssh_key = None` (an admin editing the endpoint without
    /// retyping the key), replaces it with `Some(new)`, and removes it only
    /// on `clear_ssh_key = true`.
    #[tokio::test]
    async fn cluster_upsert_preserves_replaces_and_clears_ssh_key() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        let base = models::ClusterRow {
            id: "cluster-key".to_string(),
            name: "Keyed HPC".to_string(),
            ssh_host: "hpc.example.org".to_string(),
            ssh_port: 22,
            ssh_user: Some("bioinf".to_string()),
            ssh_key: Some("v1:sealed-original".to_string()),
            scheduler: Some("slurm".to_string()),
            remote_dir: None,
            enabled: true,
            created_at: SqliteBackend::now(),
        };
        backend.save_cluster(&base, false).await.unwrap();
        assert_eq!(
            backend
                .get_cluster("cluster-key")
                .await
                .unwrap()
                .expect("stored")
                .ssh_key
                .as_deref(),
            Some("v1:sealed-original")
        );

        // Edit the endpoint without sending a key: the stored key survives.
        let renamed = models::ClusterRow {
            name: "Renamed HPC".to_string(),
            ssh_key: None,
            ..base.clone()
        };
        backend.save_cluster(&renamed, false).await.unwrap();
        let fetched = backend
            .get_cluster("cluster-key")
            .await
            .unwrap()
            .expect("stored after keyless update");
        assert_eq!(fetched.name, "Renamed HPC");
        assert_eq!(
            fetched.ssh_key.as_deref(),
            Some("v1:sealed-original"),
            "omitting ssh_key must keep the stored key"
        );

        // A new key replaces the old one.
        let replaced = models::ClusterRow {
            ssh_key: Some("v1:sealed-replacement".to_string()),
            ..renamed.clone()
        };
        backend.save_cluster(&replaced, false).await.unwrap();
        assert_eq!(
            backend
                .get_cluster("cluster-key")
                .await
                .unwrap()
                .expect("stored after replace")
                .ssh_key
                .as_deref(),
            Some("v1:sealed-replacement")
        );

        // Explicit clear removes it — even though the incoming key is NULL
        // it wins over the COALESCE preserve (`clear_ssh_key` flag = 1).
        let cleared = models::ClusterRow {
            ssh_key: None,
            ..replaced.clone()
        };
        backend.save_cluster(&cleared, true).await.unwrap();
        assert_eq!(
            backend
                .get_cluster("cluster-key")
                .await
                .unwrap()
                .expect("stored after clear")
                .ssh_key,
            None,
            "clear_ssh_key must remove the stored key"
        );

        // A clear request whose bound value is non-NULL still clears (the
        // handler rejects that combination; the storage contract is
        // unconditional on the flag).
        backend.save_cluster(&replaced, false).await.unwrap();
        backend.save_cluster(&replaced, true).await.unwrap();
        assert_eq!(
            backend
                .get_cluster("cluster-key")
                .await
                .unwrap()
                .expect("stored after flagged clear")
                .ssh_key,
            None
        );

        // A fresh insert with NULL stays NULL (no preserve on insert).
        let keyless = models::ClusterRow {
            id: "cluster-keyless".to_string(),
            ssh_key: None,
            ..base
        };
        backend.save_cluster(&keyless, false).await.unwrap();
        assert_eq!(
            backend
                .get_cluster("cluster-keyless")
                .await
                .unwrap()
                .expect("stored keyless")
                .ssh_key,
            None
        );
    }

    #[tokio::test]
    async fn pipeline_revision_and_search_lifecycle() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();

        let user = backend
            .create_user("researcher", "user", None)
            .await
            .unwrap();

        let pipe = models::PipelineRow {
            id: "pipe-100".to_string(),
            user_id: user.id.clone(),
            name: "Variant Discovery".to_string(),
            version: "0.1.0".to_string(),
            toml_content: "[workflow]\nname = \"Variant Discovery\"\n".to_string(),
            rules_count: 5,
            forked_from: None,
            visibility: "private".to_string(),
            created_at: SqliteBackend::now(),
            updated_at: SqliteBackend::now(),
            revision: 1,
        };
        backend.save_pipeline(&pipe).await.unwrap();

        // Revision tracking
        backend
            .record_pipeline_revision(
                "pipe-100",
                &user.id,
                "0.1.0",
                "[workflow]\nname = \"Variant Discovery\"\n",
            )
            .await
            .unwrap();
        backend
            .record_pipeline_revision(
                "pipe-100",
                &user.id,
                "0.2.0",
                "[workflow]\nname = \"Variant Discovery v2\"\n",
            )
            .await
            .unwrap();

        let revs = backend
            .list_pipeline_revisions("pipe-100", 10)
            .await
            .unwrap();
        assert_eq!(revs.len(), 2);
        assert_eq!(revs[0].version, "0.2.0");

        let rev = backend
            .get_pipeline_revision("pipe-100", &revs[0].id)
            .await
            .unwrap()
            .expect("rev");
        assert_eq!(rev.version, "0.2.0");

        // Search
        let matches = backend
            .search_pipelines("Discovery", Some(&user.id), false, 10)
            .await
            .unwrap();
        assert_eq!(matches.len(), 1);

        let visible = backend
            .list_pipelines_visible(&user.id, false, 10)
            .await
            .unwrap();
        assert_eq!(visible.len(), 1);
    }
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    /// RB-09 (#1133): the durable quota surface — atomic admission,
    /// idempotent replay/release, rolling daily window, config round-trip,
    /// and stale-reservation reporting.
    #[tokio::test]
    async fn quota_admission_is_atomic_durable_and_releasable() {
        let backend = SqliteBackend::new("sqlite::memory:").await.unwrap();
        backend.init().await.unwrap();
        let limits = crate::infra::quota::QuotaConfig {
            max_concurrent_runs: 1,
            max_total_threads: 4,
            max_total_memory_mb: 1000,
            max_runs_per_day: 2,
        };
        let now = 1_000_000_000_000i64;

        let (allowed, usage) = backend
            .quota_admit("run-1", "u1", 2, 100, &limits, now)
            .await
            .unwrap();
        assert!(allowed);
        assert_eq!(usage.active_runs, 1);
        assert_eq!(usage.used_threads, 2);
        assert_eq!(usage.used_memory_mb, 100);
        assert_eq!(usage.runs_today, 1);

        // A second run is refused by the same statement that would record
        // it — the row must stay exactly as the first admission left it.
        let (allowed, usage) = backend
            .quota_admit("run-2", "u1", 2, 100, &limits, now)
            .await
            .unwrap();
        assert!(!allowed, "max_concurrent_runs=1 must reject the second run");
        assert_eq!(usage.active_runs, 1, "a rejected admission records nothing");

        // Re-admitting the reserved run id is an idempotent replay.
        let (allowed, usage) = backend
            .quota_admit("run-1", "u1", 2, 100, &limits, now)
            .await
            .unwrap();
        assert!(allowed);
        assert_eq!(usage.active_runs, 1);

        // Release decrements once; a second release is a no-op.
        assert!(backend.quota_release("run-1").await.unwrap());
        assert!(!backend.quota_release("run-1").await.unwrap());
        let usage = backend.quota_usage("u1", now).await.unwrap();
        assert_eq!(usage.active_runs, 0);
        assert_eq!(usage.used_threads, 0);
        assert_eq!(
            usage.runs_today, 1,
            "completion does not erase the daily count"
        );

        // The daily window resets lazily on the next admission.
        let later = now + crate::infra::quota::QUOTA_WINDOW_MS + 1;
        let (allowed, usage) = backend
            .quota_admit("run-3", "u1", 1, 100, &limits, later)
            .await
            .unwrap();
        assert!(allowed);
        assert_eq!(usage.runs_today, 1, "a new 24h window starts at one run");

        // Limits round-trip through the singleton config row.
        assert_eq!(backend.load_quota_config().await.unwrap(), None);
        backend.save_quota_config(&limits).await.unwrap();
        assert_eq!(
            backend.load_quota_config().await.unwrap(),
            Some(limits),
            "persisted limits are the authority across restarts"
        );

        // run-3 was never inserted as a run row: it must be reclaimable.
        assert_eq!(
            backend.quota_stale_reservations().await.unwrap(),
            vec!["run-3".to_string()]
        );
    }
}
