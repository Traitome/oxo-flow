//! Embedded bioinformatics pipeline knowledge graph.
//!
//! Workflow skills and data-flow transitions (skill A → skill B, annotated
//! with the data types that pass between them: BAM, VCF, FASTQ,
//! COUNT_MATRIX, etc.) from the Pipette.bio SkillGraph — each edge backed
//! by literature paper counts. [`graph_stats`] derives the node/edge
//! counts from the embedded data at runtime; never hardcode them.
//!
//! The graph answers "what feeds into X?" and "how do I get from A to B?"
//! for pipeline design. It is embedded at build time and queried on demand
//! — never injected wholesale into prompts.

use std::collections::HashMap;
use std::sync::LazyLock;

/// Compact JSONL: skill nodes {i,n,t,o} + edges {f,t,d,p}.
const GRAPH_RAW: &str = include_str!("pipeline_graph.jsonl");

/// One skill node in the pipeline graph.
#[derive(Debug, Clone)]
pub struct GraphNode {
    pub id: String,
    pub name: String,
    pub tools: String,
    pub overview: String,
}

/// One data-flow transition between skills.
#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    /// Data types flowing between the skills (e.g. "BAM, CRAM").
    pub data_types: String,
    /// Number of literature papers backing the edge.
    pub papers: u64,
}

struct Graph {
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
}

impl Graph {
    fn new() -> Self {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        for line in GRAPH_RAW.lines() {
            let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if rec.get("i").is_some() {
                nodes.push(GraphNode {
                    id: rec["i"].as_str().unwrap_or("").to_string(),
                    name: rec["n"].as_str().unwrap_or("").to_string(),
                    tools: rec["t"].as_str().unwrap_or("").to_string(),
                    overview: rec["o"].as_str().unwrap_or("").to_string(),
                });
            } else {
                edges.push(GraphEdge {
                    from: rec["f"].as_str().unwrap_or("").to_string(),
                    to: rec["t"].as_str().unwrap_or("").to_string(),
                    data_types: rec["d"].as_str().unwrap_or("").to_string(),
                    papers: rec["p"].as_u64().unwrap_or(0),
                });
            }
        }
        Self { nodes, edges }
    }
}

static GRAPH: LazyLock<Graph> = LazyLock::new(Graph::new);

/// Number of skill nodes and transitions in the embedded graph.
pub fn graph_stats() -> (usize, usize) {
    (GRAPH.nodes.len(), GRAPH.edges.len())
}

/// Look up a skill node by ID (case-insensitive) or name fragment.
///
/// An empty or whitespace-only query matches nothing — before the guard,
/// `contains("")` matched the first node in the graph.
pub fn find_node(query: &str) -> Option<&'static GraphNode> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    GRAPH
        .nodes
        .iter()
        .find(|n| n.id.to_lowercase() == q || n.name.to_lowercase() == q)
        .or_else(|| {
            GRAPH
                .nodes
                .iter()
                .find(|n| n.id.to_lowercase().contains(&q) || n.name.to_lowercase().contains(&q))
        })
}

/// Normalize a node key: lowercase alphanumerics only, so `variant-calling`,
/// `Variant Calling`, and `variant_calling` compare equal.
fn normalize_node_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Look up a skill node by exact normalized id or name (`variant_calling`
/// and `Variant Calling` both match `variant-calling`, and the bioSkills
/// domain `atac-seq` matches the `atacseq` node).
///
/// Unlike [`find_node`], there is no substring fallback: callers scoring
/// candidates (e.g. `ai explain` grounding) must not let a partial rule name
/// like `align` outrank a tool hint.
pub fn find_node_exact(query: &str) -> Option<&'static GraphNode> {
    let q = normalize_node_key(query);
    if q.is_empty() {
        return None;
    }
    GRAPH
        .nodes
        .iter()
        .find(|n| normalize_node_key(&n.id) == q || normalize_node_key(&n.name) == q)
}

/// Upstream transitions (skills that feed into this one).
pub fn upstream(skill_id: &str) -> Vec<&'static GraphEdge> {
    let id = find_node(skill_id)
        .map(|n| n.id.as_str())
        .unwrap_or(skill_id);
    GRAPH.edges.iter().filter(|e| e.to == id).collect()
}

/// Downstream transitions (skills this one feeds into).
pub fn downstream(skill_id: &str) -> Vec<&'static GraphEdge> {
    let id = find_node(skill_id)
        .map(|n| n.id.as_str())
        .unwrap_or(skill_id);
    GRAPH.edges.iter().filter(|e| e.from == id).collect()
}

/// BFS shortest path between two skills, returning (node_id, data_types_in)
/// for each hop.
pub fn find_path(from: &str, to: &str) -> Option<Vec<(String, String, u64)>> {
    let from_node = find_node(from)?;
    let to_id = find_node(to)?.id.clone();

    // Build adjacency
    let mut adj: HashMap<&str, Vec<&GraphEdge>> = HashMap::new();
    for e in &GRAPH.edges {
        adj.entry(e.from.as_str()).or_default().push(e);
    }

    let mut queue = std::collections::VecDeque::new();
    let mut prev: HashMap<String, (String, String, u64)> = HashMap::new();
    let mut visited = std::collections::HashSet::new();
    queue.push_back(from_node.id.clone());
    visited.insert(from_node.id.clone());

    while let Some(cur) = queue.pop_front() {
        if cur == to_id {
            // Reconstruct path
            let mut path = vec![(to_id.clone(), String::new(), 0)];
            let mut c = &path[0].0;
            while let Some((p, dt, papers)) = prev.get(c) {
                path.push((p.clone(), dt.clone(), *papers));
                c = p;
            }
            path.reverse();
            // Fix data types: each hop's data type is the edge from i to i+1
            let mut fixed = Vec::new();
            for i in 0..path.len() {
                if i + 1 < path.len() {
                    let edge = GRAPH
                        .edges
                        .iter()
                        .find(|e| e.from == path[i].0 && e.to == path[i + 1].0);
                    if let Some(e) = edge {
                        fixed.push((path[i].0.clone(), e.data_types.clone(), e.papers));
                    } else {
                        fixed.push(path[i].clone());
                    }
                } else {
                    fixed.push(path[i].clone());
                }
            }
            return Some(fixed);
        }
        if let Some(neighbors) = adj.get(cur.as_str()) {
            for e in neighbors {
                if visited.insert(e.to.clone()) {
                    prev.insert(e.to.clone(), (cur.clone(), e.data_types.clone(), e.papers));
                    queue.push_back(e.to.clone());
                }
            }
        }
    }
    None
}

/// Structured transition rows for one skill node: upstream rows first, then
/// downstream rows, filtered by `direction` (`"upstream"`, `"downstream"`,
/// or anything else for both).
///
/// Rows carry no header, label, or blank lines — callers that embed the
/// transitions (e.g. `ai explain`'s JSON graph ref) render them directly,
/// while [`format_transitions`] wraps the same rows with its prompt layout.
/// An unknown skill yields an empty vector.
pub fn transition_rows(skill_id: &str, direction: &str) -> Vec<String> {
    let Some(node) = find_node(skill_id) else {
        return Vec::new();
    };
    let show_upstream = direction != "downstream";
    let show_downstream = direction != "upstream";
    let mut rows: Vec<String> = Vec::new();
    if show_upstream {
        for e in upstream(&node.id) {
            let name = find_node(&e.from)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| e.from.clone());
            rows.push(format!(
                "← {name} (`{}`) via [{}] — {} papers",
                e.from, e.data_types, e.papers
            ));
        }
    }
    if show_downstream {
        for e in downstream(&node.id) {
            let name = find_node(&e.to)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| e.to.clone());
            rows.push(format!(
                "→ {name} (`{}`) via [{}] — {} papers",
                e.to, e.data_types, e.papers
            ));
        }
    }
    rows
}

/// Format graph query results for AI prompts.
///
/// Upstream rows name the feeding skill (`← X via [BAM]`), downstream rows
/// name the consuming skill (`→ X via [VCF]`) — the queried node itself is
/// never repeated.
pub fn format_transitions(skill_id: &str, direction: &str) -> String {
    let node = match find_node(skill_id) {
        Some(n) => n,
        None => return format!("Skill '{}' not found in the pipeline graph.", skill_id),
    };
    let mut s = format!(
        "## {} (`{}`) — {} tools\n{}\n\n",
        node.name, node.id, node.tools, node.overview
    );

    let rows = transition_rows(&node.id, direction);
    if rows.is_empty() {
        s.push_str("No transitions found.\n");
        return s;
    }
    let label = match direction {
        "upstream" => "Upstream (feeds in)",
        "downstream" => "Downstream (feeds out)",
        _ => "Transitions",
    };
    s.push_str(&format!("{}:\n", label));
    for row in rows {
        s.push_str(&row);
        s.push('\n');
    }
    s
}

/// Format a shortest-path result.
pub fn format_path(from: &str, to: &str) -> String {
    match find_path(from, to) {
        None => format!("No pipeline path found from '{}' to '{}'.", from, to),
        Some(path) => {
            // find_path includes both endpoints, so hops = entries - 1.
            let steps = path.len().saturating_sub(1);
            let mut s = format!(
                "Pipeline path: {} → {} ({} step{})\n",
                from,
                to,
                steps,
                if steps == 1 { "" } else { "s" }
            );
            for (node_id, data_types, papers) in &path {
                let name = find_node(node_id)
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| node_id.clone());
                if data_types.is_empty() {
                    s.push_str(&format!("  {name}\n"));
                } else {
                    s.push_str(&format!("  {name} —({data_types}, {papers} papers)→\n"));
                }
            }
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_is_embedded() {
        let (nodes, edges) = graph_stats();
        assert!(nodes >= 70, "expected 70+ nodes, got {nodes}");
        assert!(edges >= 400, "expected 400+ edges, got {edges}");
    }

    #[test]
    fn every_edge_references_real_nodes() {
        // Dirty data in the knowledge base (edges pointing at nonexistent
        // nodes) silently degrades path queries — guard against it.
        let node_ids: std::collections::HashSet<&str> =
            GRAPH.nodes.iter().map(|n| n.id.as_str()).collect();
        for edge in &GRAPH.edges {
            assert!(
                node_ids.contains(edge.from.as_str()),
                "edge from unknown node '{}'",
                edge.from
            );
            assert!(
                node_ids.contains(edge.to.as_str()),
                "edge to unknown node '{}'",
                edge.to
            );
        }
    }

    #[test]
    fn node_lookup() {
        assert!(find_node("variant-calling").is_some());
        assert!(find_node("Variant Calling").is_some());
    }

    #[test]
    fn transitions_exist() {
        let down = downstream("wgs-alignment");
        assert!(!down.is_empty());
        assert!(down.iter().any(|e| e.to == "variant-calling"));
    }

    #[test]
    fn path_wgs_to_variant() {
        let path = find_path("wgs-alignment", "variant-calling");
        assert!(path.is_some());
        let path = path.unwrap();
        assert_eq!(path.first().unwrap().0, "wgs-alignment");
        assert_eq!(path.last().unwrap().0, "variant-calling");
    }

    #[test]
    fn format_transitions_upstream_names_the_source_skill() {
        // Upstream transitions must name the feeding skill (e.from), not
        // repeat the queried node itself (e.to).
        let text = format_transitions("variant-calling", "upstream");
        assert!(
            text.contains("wgs-alignment"),
            "upstream transitions should mention wgs-alignment: {text}"
        );
        assert!(
            text.contains("BAM"),
            "upstream transitions should carry data types: {text}"
        );
    }

    #[test]
    fn format_transitions_both_directions_are_distinct() {
        let text = format_transitions("variant-calling", "");
        assert!(
            text.contains("wgs-alignment"),
            "both should include upstream: {text}"
        );
        assert!(
            text.contains("variant-annotation") || text.contains("somatic-variants"),
            "both should include downstream: {text}"
        );
    }

    #[test]
    fn path_annotated_with_data_types() {
        let path = find_path("wgs-alignment", "variant-calling").unwrap();
        assert!(path[0].1.contains("BAM") || path[0].1.contains("CRAM"));
    }

    #[test]
    fn find_node_exact_requires_the_full_normalized_id_or_name() {
        assert_eq!(
            find_node_exact("variant-calling").unwrap().id,
            "variant-calling"
        );
        assert_eq!(
            find_node_exact("Variant Calling").unwrap().id,
            "variant-calling"
        );
        assert_eq!(
            find_node_exact("variant_calling").unwrap().id,
            "variant-calling"
        );
        // Substrings that `find_node`'s fallback resolves (or that share a
        // stem) must not match: `align` is a rule name, not a node.
        assert!(find_node_exact("align").is_none());
        assert!(find_node_exact("star").is_none());
        assert!(find_node_exact("").is_none());
        assert!(find_node_exact("   ").is_none());
        // bioSkills domain spellings normalize onto node ids.
        assert_eq!(find_node_exact("atac-seq").unwrap().id, "atacseq");
        assert_eq!(find_node_exact("chip-seq").unwrap().id, "chipseq");
    }

    #[test]
    fn find_node_rejects_empty_and_whitespace_queries() {
        // `contains("")` matched the first node in the graph (admet-prediction)
        // before the guard: an empty grounding candidate must resolve to None.
        assert!(find_node("").is_none());
        assert!(find_node("   ").is_none());
        assert!(find_node("\t\n").is_none());
    }

    #[test]
    fn transition_rows_are_structured_without_labels() {
        let rows = transition_rows("variant-calling", "");
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|r| r.starts_with("← ") || r.starts_with("→ ")),
            "every row is a transition entry, no label/header: {rows:#?}"
        );
        assert!(
            rows.iter()
                .all(|r| !r.contains("Transitions:") && !r.is_empty()),
            "no label or blank entry may survive: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("wgs-alignment")),
            "both directions include upstream: {rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("variant-annotation") || r.contains("somatic-variants")),
            "both directions include downstream: {rows:#?}"
        );
    }

    #[test]
    fn transition_rows_respect_direction_and_unknown_skill() {
        let up = transition_rows("variant-calling", "upstream");
        let down = transition_rows("variant-calling", "downstream");
        assert!(!up.is_empty() && !down.is_empty());
        assert!(up.iter().all(|r| r.starts_with("← ")));
        assert!(down.iter().all(|r| r.starts_with("→ ")));
        assert!(up.iter().any(|r| r.contains("wgs-alignment")));
        assert!(!down.iter().any(|r| r.contains("wgs-alignment")));
        assert!(transition_rows("no-such-node", "").is_empty());
        assert!(transition_rows("", "").is_empty());
    }

    #[test]
    fn format_transitions_keeps_its_prompt_layout() {
        let text = format_transitions("variant-calling", "");
        assert!(text.contains("Transitions:\n"));
        assert!(text.contains("← "));
        assert!(text.contains("→ "));
        assert!(format_transitions("no-such-node", "").contains("not found"));
    }
}
