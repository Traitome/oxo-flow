//! Cluster connection types — SSH endpoints for remote servers/clusters.

use serde::{Deserialize, Serialize};

/// One remote cluster/server connection (SSH endpoint + scheduler).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ClusterInfo {
    pub id: String,
    pub name: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub ssh_user: Option<String>,
    /// SSH key path/material as stored. Never serialized to API responses
    /// (#517) — the field exists so the probe/submit paths can use the
    /// credential in-process; clients see the `ssh_key_set` field instead.
    #[serde(skip_serializing)]
    pub ssh_key: Option<String>,
    /// Whether an SSH key is configured (the key itself is not returned).
    pub ssh_key_set: bool,
    /// slurm | pbs | lsf | sge | auto
    pub scheduler: Option<String>,
    pub remote_dir: Option<String>,
    pub enabled: bool,
    pub created_at: String,
}

/// Create/update payload for the clusters API.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct ClusterUpsertRequest {
    pub id: String,
    pub name: String,
    pub ssh_host: String,
    #[serde(default = "default_port")]
    pub ssh_port: u16,
    pub ssh_user: Option<String>,
    /// SSH key path or key material. Omitting it on an update keeps the
    /// stored (sealed) key (issue #1769) — clients never see the stored
    /// key, so blank means "unchanged", not "delete".
    pub ssh_key: Option<String>,
    /// Remove the stored SSH key regardless of `ssh_key` (default `false`).
    /// Combining `clear_ssh_key: true` with a non-empty `ssh_key` is
    /// rejected with `400 INVALID_CLUSTER`.
    #[serde(default)]
    pub clear_ssh_key: bool,
    pub scheduler: Option<String>,
    pub remote_dir: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_port() -> u16 {
    22
}
fn default_true() -> bool {
    true
}

/// Result of an SSH probe against a cluster endpoint.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ClusterProbeResult {
    pub ok: bool,
    pub hostname: Option<String>,
    /// Detected scheduler on the remote (or "none").
    pub scheduler: Option<String>,
    pub version: Option<String>,
    pub error: Option<String>,
    /// Probe duration in milliseconds.
    pub duration_ms: u64,
}
