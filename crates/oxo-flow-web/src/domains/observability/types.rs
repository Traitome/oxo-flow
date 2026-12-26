use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub mode: String,
    pub uptime_secs: u64,
    pub components: ComponentHealth,
    pub resources: ResourceInfo,
    pub license: LicenseInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ComponentHealth {
    pub database: ComponentStatus,
    pub filesystem: ComponentStatus,
    pub scheduler: Option<ComponentStatus>,
    pub ai_provider: Option<ComponentStatus>,
    /// How third-party AI credentials are stored: `"encrypted"` when
    /// `OXO_FLOW_MASTER_KEY` is set, `"plaintext"` otherwise. `/api/health`
    /// carries the flag so the trade-off is visible to API consumers (issue
    /// #205), not only to whoever reads the server log.
    pub ai_key_storage: String,
    /// The engine CLI the server spawns for runs: version it reported via
    /// `--version` at startup and the resolved binary path (issue #579).
    /// `None` when the probe failed or has not run — check the server log
    /// and the run log header in that case.
    pub engine: Option<EngineBinaryInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EngineBinaryInfo {
    /// Version the engine binary itself reported (e.g. `"0.20.1"`).
    pub version: String,
    /// Resolved binary path (or bare name when found through PATH).
    pub path: String,
    /// Whether the engine's major.minor differs from the server's —
    /// mismatched semantics for runs spawned by this server (issue #579).
    pub version_mismatch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ComponentStatus {
    pub status: String,
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ResourceInfo {
    pub cpu_pct: f64,
    pub memory_used_pct: f64,
    pub disk_used_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LicenseInfo {
    pub license_type: String,
    pub valid: bool,
    pub commercial_use: String,
    pub contact: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SystemInfoResponse {
    pub version: String,
    pub rust_version: String,
    pub os: String,
    pub arch: String,
    pub pid: u32,
    pub uptime_secs: u64,
    /// The engine CLI resolved for run execution (issue #579); `None` when
    /// the startup probe failed. Mirrors `/api/health`'s `components.engine`.
    pub engine: Option<EngineBinaryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RuntimeMetricsResponse {
    pub uptime_secs: u64,
    pub version: String,
    pub pid: u32,
    pub os: String,
    pub arch: String,
    pub cpu_count: usize,
    pub total_requests: u64,
    pub active_workflows: i64,
    pub host: HostResources,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct HostResources {
    pub cpu_usage_percent: f64,
    pub total_memory_mb: u64,
    pub used_memory_mb: u64,
    pub total_swap_mb: u64,
    pub used_swap_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogQuery {
    pub days: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AuditLogResponse {
    pub entries: Vec<AuditEntry>,
    pub days: u8,
    pub page: u32,
    pub per_page: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AuditEntry {
    pub timestamp: String,
    /// The actor's canonical `users.id`, stored verbatim with the row. The
    /// id is a UUID for DB-created/bootstrap accounts and the username
    /// itself for env-password-provisioned identities (`user`, `viewer`)
    /// plus the `default` personal-mode pseudo-user — both shapes are the
    /// same canonical key, not two vocabularies.
    /// See the audit log section of `docs/guide/src/reference/web-api.md`.
    pub user: String,
    pub action: String,
    pub resource: String,
    pub result: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DataAnalysisRequest {
    pub paths: Vec<String>,
    pub max_depth: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DataAnalysisResponse {
    pub files: Vec<FileInfo>,
    pub summary: DataSummary,
    pub suggested_workflow: Option<WorkflowSuggestion>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FileInfo {
    pub path: String,
    pub size: u64,
    pub format: String,
    pub format_confidence: f64,
    /// The mate's path as supplied in the same `/api/data/analyze` request,
    /// when a mutual `_R1`/`_R2` or `_1.`/`_2.` mate is present in the file
    /// name and both files share the same detected (non-unknown) format;
    /// `null` otherwise.
    pub paired_with: Option<String>,
    pub sample_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DataSummary {
    pub total_size: u64,
    pub formats_detected: Vec<String>,
    pub paired_end_detected: bool,
    pub strand_specific: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WorkflowSuggestion {
    pub template: String,
    pub confidence: f64,
    pub reason: String,
}

/// Body of `POST /api/data/reference`.
///
/// `genome` must be a plain build name (`[A-Za-z0-9._-]+`, not `.`/`..`, no
/// `..` substring); each component must be a known name (`fasta`, `gtf`,
/// `star_index`, `bowtie2_index`, `bwa_index`) or a plain basename
/// (`[A-Za-z0-9][A-Za-z0-9._-]*`). Unsafe values fail with `400 REF_ERROR`
/// before any reference path is probed.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ReferenceRequest {
    /// Genome build name (plain name, e.g. `hg38`; no path separators or
    /// `..`).
    pub genome: String,
    /// Component names (`fasta`, `gtf`, `star_index`, `bowtie2_index`,
    /// `bwa_index`) or plain basenames.
    pub components: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ReferenceResponse {
    pub found: Vec<String>,
    pub missing: Vec<String>,
    pub download_commands: Vec<String>,
}

/// Body of `PUT /api/webhook`. Every field is optional: `enabled` defaults
/// to `false`, `url` to `""`, `events` to both terminal events, and an
/// omitted `signature_scheme` preserves the stored one (new rows use
/// `hmac-sha256`). A blank `secret` keeps the stored signing secret.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WebhookConfigRequest {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub secret: Option<String>,
    pub events: Option<Vec<String>>,
    /// `hmac-sha256` or `sha256-keyed`. Deliberately untyped at the serde
    /// layer so a non-string value — including an explicit `null` — keeps
    /// the documented `400 INVALID_SIGNATURE_SCHEME` answer instead of
    /// becoming a generic body error. `deserialize_with` distinguishes an
    /// omitted key (`None`, preserve the stored scheme) from a present
    /// `null` (`Some(Value::Null)`, rejected).
    #[serde(default, deserialize_with = "present_json_value")]
    pub signature_scheme: Option<serde_json::Value>,
}

/// Deserialize any present JSON value (including `null`) as `Some(value)`;
/// `#[serde(default)]` supplies `None` for an omitted key. Without this,
/// `Option<Value>` would map explicit `null` to `None` and silently treat it
/// as omission.
fn present_json_value<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    <serde_json::Value as serde::Deserialize>::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_health_response_roundtrip() {
        let resp = HealthResponse {
            status: "healthy".into(),
            version: "0.8.0".into(),
            mode: "server".into(),
            uptime_secs: 3600,
            components: ComponentHealth {
                database: ComponentStatus {
                    status: "ok".into(),
                    latency_ms: Some(5.0),
                },
                filesystem: ComponentStatus {
                    status: "ok".into(),
                    latency_ms: Some(2.0),
                },
                scheduler: Some(ComponentStatus {
                    status: "ok".into(),
                    latency_ms: Some(1.0),
                }),
                ai_provider: None,
                ai_key_storage: "encrypted".into(),
                engine: None,
            },
            resources: ResourceInfo {
                cpu_pct: 25.0,
                memory_used_pct: 50.0,
                disk_used_pct: 30.0,
            },
            license: LicenseInfo {
                license_type: "MIT".into(),
                valid: true,
                commercial_use: "yes".into(),
                contact: "w_shixiang@163.com".into(),
                message: "ok".into(),
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: HealthResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.status, resp.status);
    }

    #[test]
    fn test_system_info_response_roundtrip() {
        let resp = SystemInfoResponse {
            version: "0.8.0".into(),
            rust_version: "1.75".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            pid: 1234,
            uptime_secs: 3600,
            engine: None,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: SystemInfoResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.version, resp.version);
    }

    #[test]
    fn test_runtime_metrics_response_roundtrip() {
        let resp = RuntimeMetricsResponse {
            uptime_secs: 3600,
            version: "0.8.0".into(),
            pid: 1234,
            os: "linux".into(),
            arch: "x86_64".into(),
            cpu_count: 8,
            total_requests: 100,
            active_workflows: 3,
            host: HostResources {
                cpu_usage_percent: 45.0,
                total_memory_mb: 16000,
                used_memory_mb: 8000,
                total_swap_mb: 4000,
                used_swap_mb: 500,
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: RuntimeMetricsResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.cpu_count, 8);
    }

    #[test]
    fn test_audit_log_response_roundtrip() {
        let resp = AuditLogResponse {
            entries: vec![AuditEntry {
                timestamp: "2024-01-01T00:00:00Z".into(),
                user: "admin".into(),
                action: "create".into(),
                resource: "pipeline/p1".into(),
                result: "success".into(),
            }],
            days: 7,
            page: 1,
            per_page: 50,
            total: 1,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: AuditLogResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.days, 7);
        assert_eq!(back.total, 1);
    }

    #[test]
    fn test_data_analysis_response_roundtrip() {
        let resp = DataAnalysisResponse {
            files: vec![FileInfo {
                path: "/data/sample1.fastq".into(),
                size: 1024,
                format: "fastq".into(),
                format_confidence: 0.99,
                paired_with: Some("/data/sample2.fastq".into()),
                sample_name: Some("sample1".into()),
            }],
            summary: DataSummary {
                total_size: 2048,
                formats_detected: vec!["fastq".into()],
                paired_end_detected: true,
                strand_specific: Some(false),
            },
            suggested_workflow: Some(WorkflowSuggestion {
                template: "rna-seq".into(),
                confidence: 0.95,
                reason: "fastq files detected".into(),
            }),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: DataAnalysisResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.files.len(), 1);
    }

    #[test]
    fn test_reference_response_roundtrip() {
        let resp = ReferenceResponse {
            found: vec!["hg38".into()],
            missing: vec!["genome.fa".into()],
            download_commands: vec!["wget ...".into()],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: ReferenceResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.found.len(), 1);
    }
}
