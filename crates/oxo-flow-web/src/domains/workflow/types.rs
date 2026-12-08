use serde::{Deserialize, Serialize};

/// Request to parse a TOML workflow into a structured pipeline representation.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ParseRequest {
    pub toml_content: String,
    pub format_version: Option<String>,
}

/// Request to validate a workflow. `toml_content` is optional at the serde
/// layer so a missing field keeps the historical `400 MISSING_FIELD`
/// contract instead of becoming a body-deserialization error; the handler
/// rejects its absence.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ValidatePipelineRequest {
    pub toml_content: Option<String>,
    /// Workspace-relative directory for missing-input existence checks.
    pub base_dir: Option<String>,
}

/// Request to prepare a workflow (wildcard expansion + environment setup).
/// `toml_content` is required at runtime (`400 MISSING_FIELD` when absent).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PreparePipelineRequest {
    pub toml_content: Option<String>,
    pub resolve_wildcards: Option<bool>,
    pub apply_defaults: Option<bool>,
}

/// Request to build the DAG for an inline workflow definition.
/// `toml_content` is required at runtime (`400 MISSING_FIELD` when absent).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagRequest {
    pub toml_content: Option<String>,
}

/// Result of parsing a workflow: pipeline identity, rules, DAG, and statistics.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ParseResponse {
    pub pipeline_id: String,
    pub name: String,
    pub version: String,
    pub rules: Vec<RuleSummary>,
    pub dag: DagJsonResponse,
    pub stats: WorkflowStatsResponse,
}

/// Summary of a single rule in a pipeline (name, I/O, environment, threads).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RuleSummary {
    pub name: String,
    pub shell: Option<String>,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub environment: Option<String>,
    pub threads: Option<u32>,
}

/// A node in the DAG visualization (id, label, color-coded status).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagJsonNode {
    pub id: String,
    pub label: String,
    pub color: String,
    /// Environment backend kind (system/conda/mamba/docker/singularity/venv/modules).
    pub environment: String,
    /// The complete serialized rule — the canvas and inspector read display
    /// and prefill data from here, so no second source of truth exists.
    pub rule: serde_json::Value,
}

/// A directed edge between two DAG nodes.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagJsonEdge {
    pub from: String,
    pub to: String,
    /// `"declared"` = explicit `depends_on`; `"file"` = inferred from an
    /// exact input/output string match (engine DAG semantics).
    pub kind: String,
}

/// Full DAG representation: nodes, edges, parallel groups, critical path, metrics.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagJsonResponse {
    pub nodes: Vec<DagJsonNode>,
    pub edges: Vec<DagJsonEdge>,
    pub parallel_groups: Vec<Vec<String>>,
    pub critical_path: Vec<String>,
    pub metrics: DagMetrics,
}

/// Aggregate DAG metrics: node/edge counts, depth, width, and parallelism.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagMetrics {
    pub node_count: usize,
    pub edge_count: usize,
    pub max_depth: usize,
    pub max_width: usize,
    pub critical_path_length: usize,
    pub parallel_group_count: usize,
}

/// Aggregate workflow statistics (rules, dependencies, environments, wildcards).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WorkflowStatsResponse {
    pub rule_count: usize,
    pub shell_rules: usize,
    pub script_rules: usize,
    pub dependency_count: usize,
    pub parallel_groups: usize,
    pub max_depth: usize,
    pub environments: Vec<String>,
    pub total_threads: u32,
    pub wildcard_count: usize,
    pub wildcard_names: Vec<String>,
}

/// Validation result (empty errors = valid pipeline). The extra fields
/// mirror the CLI's `validate --json` envelope (issue #81 parity).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ValidateResponse {
    pub valid: bool,
    pub errors: Vec<ValidationError>,
    #[serde(default)]
    pub rules: usize,
    #[serde(default)]
    pub dependencies: usize,
    /// Non-wildcard inputs that no rule produces and that do not exist
    /// relative to the request's base_dir (default: server cwd).
    #[serde(default)]
    pub missing_inputs: Vec<String>,
    /// Lint-level findings, kept separate from errors (the CLI keeps
    /// `lint` its own command — issue #81).
    #[serde(default)]
    pub warnings: Vec<ValidationError>,
}

/// A single validation error with error code, message, and optional fix suggestion.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ValidationError {
    pub code: String,
    pub message: String,
    pub rule: Option<String>,
    pub suggestion: Option<String>,
    /// Synthesized conversion command for a fixable BioTypes violation
    /// (issue #1322). Omitted when the checker could not synthesize one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coercion_rule: Option<String>,
    /// 1-based source line when the error is a TOML syntax problem
    /// (issue #82 P2-8: editor highlights the failing line).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

/// Result of pipeline preparation: expanded rules, wildcard combinations, env commands.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PrepareResponse {
    pub pipeline_id: String,
    pub expanded_rules_count: usize,
    pub wildcard_combinations: usize,
    pub environment_setup_cmds: Vec<String>,
}

/// Request to diff two pipelines: inline TOML, or saved-pipeline ids the
/// server resolves (issue #82 P1-10: the client sent ids while the
/// handler required inline TOML — the two shapes never agreed).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DiffRequest {
    #[serde(default)]
    pub toml_a: Option<String>,
    #[serde(default)]
    pub toml_b: Option<String>,
    #[serde(default)]
    pub pipeline_a_id: Option<String>,
    #[serde(default)]
    pub pipeline_b_id: Option<String>,
}

/// A single structural difference between two pipeline versions.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DiffEntry {
    pub path: String,
    pub category: String,
    pub description: String,
    pub severity: String,
}

/// Result of diffing two pipelines: a list of structural differences.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DiffResponse {
    pub diffs: Vec<DiffEntry>,
}

/// Request to search pipelines by query and optional scope.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SearchRequest {
    pub query: String,
    pub scope: Option<String>,
}

/// A single search result with relevance score and match reason.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SearchResult {
    pub id: String,
    pub name: String,
    pub source: String,
    pub category: Option<String>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    pub match_reason: String,
    pub score: f64,
}

/// Search results with query echo and total count.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SearchResponse {
    pub query: String,
    pub total: usize,
    pub results: Vec<SearchResult>,
}

/// Request to export a pipeline as Dockerfile or Singularity definition.
///
/// Either `toml_content` or `pipeline_id` must be provided.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExportRequest {
    #[serde(default)]
    pub toml_content: String,
    pub format: Option<String>,
    pub pipeline_id: Option<String>,
}

/// Exported container definition (format + content string).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExportResponse {
    pub format: String,
    pub content: String,
}

/// Canonical TOML formatting result.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FormatResponse {
    pub formatted: String,
}

/// Request to save a new pipeline. `toml_content` is required at runtime
/// (`400 MISSING` when absent); `name` defaults to `"untitled"` and
/// `visibility` to `"private"`.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SavePipelineRequest {
    pub toml_content: Option<String>,
    pub name: Option<String>,
    /// One of `private`, `workspace`, or `link` (default `private`).
    pub visibility: Option<String>,
}

/// Request to update a pipeline. Every field is optional; an omitted field
/// keeps the stored value. `visibility` must be one of `private`,
/// `workspace`, or `link` when present.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct UpdatePipelineRequest {
    pub name: Option<String>,
    pub toml_content: Option<String>,
    pub visibility: Option<String>,
}

/// Request to roll a pipeline back to a recorded revision.
/// `revision_id` is the snapshot's UUID (from the revisions list), not an
/// ordinal — it is required (`400 MISSING` when absent).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RollbackPipelineRequest {
    pub revision_id: Option<String>,
}

/// A saved pipeline with full metadata, ownership, visibility, and TOML content.
///
/// The optimistic-concurrency token (issue #1136) is NOT a body field: it
/// travels in the HTTP `ETag` response header (the monotonic stored
/// revision) and back in `If-Match`, so the JSON contract — mirrored by
/// `frontend/src/api/types.ts` — stays unchanged.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Pipeline {
    pub id: String,
    pub user_id: String,
    pub name: String,
    /// The workflow's declared `[workflow] version` — TOML is the source of
    /// truth, and this is NOT the concurrency token; see the `ETag` header.
    pub version: String,
    pub toml_content: String,
    pub rules_count: usize,
    pub forked_from: Option<String>,
    pub visibility: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Request to create or update a template. `name` and `toml_content` are
/// required at runtime (`400 MISSING` when absent); supplying an `id`
/// updates that template, omitting it creates one.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SaveTemplateRequest {
    pub id: Option<String>,
    pub name: Option<String>,
    pub category: Option<String>,
    pub description: Option<String>,
    pub toml_content: Option<String>,
    pub tags: Option<Vec<String>>,
    /// System templates are shared resources; only admins may set this.
    pub is_system: Option<bool>,
}

/// A pipeline template with metadata, tags, usage count, and optional TOML content.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub tags: Vec<String>,
    pub toml_content: Option<String>,
    pub is_system: bool,
    pub created_by: Option<String>,
    pub usage_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

// ---- Data perception types ----

/// Request to perceive a dataset from workspace-relative paths or a free-text
/// description. A non-empty `paths` list takes precedence; `description` is
/// the fallback when paths are absent or empty.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PerceiveDataRequest {
    pub paths: Option<Vec<String>>,
    pub description: Option<String>,
}

/// Request to parse a samplesheet. The CSV/TSV text travels inline in
/// `content`; an empty body is rejected by the parser (`400
/// INVALID_SAMPLESHEET`).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ParseSamplesheetRequest {
    pub content: Option<String>,
}

// ---- Plugin validation types ----

/// Request to validate a plugin manifest and optionally verify its signature.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ValidatePluginRequest {
    /// Plugin manifest as a JSON object.
    #[schema(value_type = Object)]
    pub manifest: oxo_flow_core::plugin::PluginManifest,
    /// Optional trusted keys for signature verification (key_id -> hex-encoded key).
    pub trusted_keys: Option<std::collections::HashMap<String, String>>,
}

/// Plugin validation result: validity, parsed metadata, signature status, and errors.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ValidatePluginResponse {
    /// Whether the manifest is valid.
    pub valid: bool,
    /// Parsed plugin name.
    pub name: Option<String>,
    /// Parsed plugin version.
    pub version: Option<String>,
    /// Parsed plugin type.
    pub plugin_type: Option<String>,
    /// Signature verification result.
    pub signature_valid: Option<bool>,
    /// List of validation errors.
    pub errors: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_request_roundtrip() {
        let req = ParseRequest {
            toml_content: "[workflow]\nname = \"test\"".into(),
            format_version: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: ParseRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.toml_content, req.toml_content);
    }

    #[test]
    fn test_parse_response_roundtrip() {
        let resp = ParseResponse {
            pipeline_id: "p1".into(),
            name: "test".into(),
            version: "1.0".into(),
            rules: vec![RuleSummary {
                name: "rule1".into(),
                shell: None,
                inputs: vec!["in.txt".into()],
                outputs: vec!["out.txt".into()],
                environment: Some("conda".into()),
                threads: Some(4),
            }],
            dag: DagJsonResponse {
                nodes: vec![DagJsonNode {
                    id: "n1".into(),
                    label: "Rule 1".into(),
                    color: "#ff0".into(),
                    environment: "system".into(),
                    rule: serde_json::json!({"name": "n1"}),
                }],
                edges: vec![DagJsonEdge {
                    from: "n1".into(),
                    to: "n2".into(),
                    kind: "file".into(),
                }],
                parallel_groups: vec![vec!["n1".into()]],
                critical_path: vec!["n1".into()],
                metrics: DagMetrics {
                    node_count: 1,
                    edge_count: 1,
                    max_depth: 1,
                    max_width: 1,
                    critical_path_length: 1,
                    parallel_group_count: 1,
                },
            },
            stats: WorkflowStatsResponse {
                rule_count: 1,
                shell_rules: 1,
                script_rules: 0,
                dependency_count: 1,
                parallel_groups: 1,
                max_depth: 1,
                environments: vec!["conda".into()],
                total_threads: 4,
                wildcard_count: 0,
                wildcard_names: vec![],
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: ParseResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pipeline_id, resp.pipeline_id);
    }

    #[test]
    fn test_validate_response_roundtrip() {
        let resp = ValidateResponse {
            valid: false,
            errors: vec![ValidationError {
                code: "E001".into(),
                message: "missing input".into(),
                rule: Some("rule1".into()),
                suggestion: Some("add input".into()),
                coercion_rule: None,
                line: Some(3),
            }],
            rules: 1,
            dependencies: 0,
            missing_inputs: vec!["in.txt".into()],
            warnings: vec![],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: ValidateResponse = serde_json::from_str(&json).unwrap();
        assert!(!back.valid);
        assert_eq!(back.errors[0].code, "E001");
    }

    #[test]
    fn test_prepare_response_roundtrip() {
        let resp = PrepareResponse {
            pipeline_id: "p1".into(),
            expanded_rules_count: 10,
            wildcard_combinations: 5,
            environment_setup_cmds: vec!["conda activate".into()],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: PrepareResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pipeline_id, resp.pipeline_id);
    }

    #[test]
    fn test_diff_response_roundtrip() {
        let resp = DiffResponse {
            diffs: vec![DiffEntry {
                path: "rule1".into(),
                category: "env".into(),
                description: "env changed".into(),
                severity: "low".into(),
            }],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: DiffResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.diffs.len(), 1);
    }

    #[test]
    fn test_search_response_roundtrip() {
        let resp = SearchResponse {
            query: "test".into(),
            total: 1,
            results: vec![SearchResult {
                id: "s1".into(),
                name: "result1".into(),
                source: "local".into(),
                category: Some("pipeline".into()),
                description: Some("desc".into()),
                tags: Some(vec!["rna".into()]),
                match_reason: "name match".into(),
                score: 0.95,
            }],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: SearchResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.total, 1);
    }

    #[test]
    fn test_pipeline_roundtrip() {
        let p = Pipeline {
            id: "p1".into(),
            user_id: "u1".into(),
            name: "test".into(),
            version: "1.0".into(),
            toml_content: "content".into(),
            rules_count: 5,
            forked_from: None,
            visibility: "public".into(),
            created_at: "2024-01-01".into(),
            updated_at: "2024-01-02".into(),
        };
        let json = serde_json::to_string(&p).unwrap();
        let back: Pipeline = serde_json::from_str(&json).unwrap();
        assert_eq!(back.id, p.id);
    }

    #[test]
    fn test_template_roundtrip() {
        let t = Template {
            id: "t1".into(),
            name: "RNA-seq".into(),
            category: "bioinformatics".into(),
            description: "RNA-seq pipeline".into(),
            tags: vec!["rna".into(), "seq".into()],
            toml_content: Some("[workflow]".into()),
            is_system: true,
            created_by: Some("admin".into()),
            usage_count: 42,
            created_at: "2024-01-01".into(),
            updated_at: "2024-01-02".into(),
        };
        let json = serde_json::to_string(&t).unwrap();
        let back: Template = serde_json::from_str(&json).unwrap();
        assert_eq!(back.id, t.id);
    }

    /// Pin the workflow-DAG wire contract (`POST /api/pipelines/dag`,
    /// `POST /api/pipelines/parse`). The run-DAG response
    /// (`execution::types::DagStatusResponse`) is a DELIBERATELY different
    /// schema — execution nodes carry status/timing/tail fields, edges are
    /// `{source,target}`, and metrics count run states — so the two cannot
    /// be unified without changing JSON clients see. This test freezes the
    /// workflow side; the execution-side twin lives in `execution/types.rs`.
    #[test]
    fn dag_json_wire_shape_is_pinned() {
        let response = DagJsonResponse {
            nodes: vec![DagJsonNode {
                id: "align".into(),
                label: "align".into(),
                color: "#888".into(),
                environment: "system".into(),
                rule: serde_json::json!({"name": "align"}),
            }],
            edges: vec![DagJsonEdge {
                from: "trim".into(),
                to: "align".into(),
                kind: "declared".into(),
            }],
            parallel_groups: vec![vec!["trim".into()]],
            critical_path: vec!["trim".into(), "align".into()],
            metrics: DagMetrics {
                node_count: 2,
                edge_count: 1,
                max_depth: 2,
                max_width: 1,
                critical_path_length: 2,
                parallel_group_count: 1,
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value["nodes"][0],
            serde_json::json!({
                "id": "align",
                "label": "align",
                "color": "#888",
                "environment": "system",
                "rule": {"name": "align"},
            }),
            "workflow DAG node keys are a client contract: {value}"
        );
        assert_eq!(
            value["edges"][0],
            serde_json::json!({"from": "trim", "to": "align", "kind": "declared"}),
            "workflow DAG edges use from/to/kind: {value}"
        );
        assert_eq!(
            value["metrics"],
            serde_json::json!({
                "node_count": 2,
                "edge_count": 1,
                "max_depth": 2,
                "max_width": 1,
                "critical_path_length": 2,
                "parallel_group_count": 1,
            }),
            "workflow DAG metrics are structural, not run-state counts: {value}"
        );
    }
}
