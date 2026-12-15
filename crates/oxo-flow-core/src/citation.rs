//! Conversion between the workflow `[citation]` table and Citation File Format
//! (CFF 1.2.0) `CITATION.cff` files (issue #1583).
//!
//! Only the `[citation]` table is exported/imported (not `[[references]]`).
//! Export is deterministic: fields are emitted in a fixed order and absent
//! optional fields are omitted. Import maps a CFF document back into a
//! [`CitationInfo`]; applying it to a [`WorkflowConfig`] and rendering through
//! [`crate::format::format_workflow`] yields byte-stable TOML.

use crate::config::{CitationAuthor, CitationInfo, StructuredAuthor, WorkflowConfig};
use crate::error::{OxoFlowError, Result};
use serde::{Deserialize, Serialize};

/// The CFF version emitted by [`export_cff`] and accepted by [`import_cff`].
pub const CFF_VERSION: &str = "1.2.0";

/// Default CFF `message` used when the workflow does not supply one.
pub const DEFAULT_CFF_MESSAGE: &str = "If you use this workflow, please cite it as below.";

/// Default CFF `type` used when the workflow does not supply one.
pub const DEFAULT_CFF_TYPE: &str = "software";

/// A structured CFF author (`family-names`, `given-names`, `name`, …).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CffAuthorFields {
    #[serde(
        rename = "family-names",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub family_names: Option<String>,
    #[serde(
        rename = "given-names",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub given_names: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affiliation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl CffAuthorFields {
    fn is_empty(&self) -> bool {
        self.family_names.is_none()
            && self.given_names.is_none()
            && self.name.is_none()
            && self.orcid.is_none()
            && self.affiliation.is_none()
            && self.email.is_none()
    }
}

/// A CFF author entry: either a plain display string or a structured mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CffAuthor {
    /// A bare string author (e.g. `- Jane Doe`).
    Plain(String),
    /// A mapping with `family-names`/`given-names`/`name`/… fields.
    Structured(CffAuthorFields),
}

/// The CFF 1.2.0 document model (fixed field order for deterministic output).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CffDocument {
    /// CFF format version (`1.2.0`).
    #[serde(rename = "cff-version")]
    pub cff_version: String,
    /// Message shown by consumers when citing the software.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// CFF type (`software`, `dataset`, …).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    /// Citation title.
    pub title: String,
    /// Authors in CFF order.
    #[serde(default)]
    pub authors: Vec<CffAuthor>,
    /// DOI of the associated publication or artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    /// Project URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Source repository URL.
    #[serde(
        rename = "repository-code",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub repository_code: Option<String>,
    /// Version of the software.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Release date in `YYYY-MM-DD` form.
    #[serde(
        rename = "date-released",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub date_released: Option<String>,
    /// License identifier/expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Keywords.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Abstract text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#abstract: Option<String>,
}

fn config_err(message: impl Into<String>) -> OxoFlowError {
    OxoFlowError::Config {
        message: message.into(),
    }
}

fn non_empty(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Convert a `[citation]` author to a CFF author.
///
/// Plain strings are heuristically split: `"Family, Given"` maps to
/// `family-names`/`given-names`; `"Given Family"` splits on the final
/// whitespace token (`given-names` = leading words, `family-names` = last
/// word); a single token maps to CFF `name`. Structured authors map directly.
pub fn author_to_cff(author: &CitationAuthor) -> Result<CffAuthor> {
    match author {
        CitationAuthor::Structured(author) => {
            let fields = CffAuthorFields {
                family_names: non_empty(&author.family_names),
                given_names: non_empty(&author.given_names),
                name: non_empty(&author.name),
                orcid: non_empty(&author.orcid),
                affiliation: non_empty(&author.affiliation),
                email: non_empty(&author.email),
            };
            if fields.is_empty() {
                return Err(config_err(
                    "[citation] structured author must set at least one of family_names, given_names, name, orcid, affiliation, or email",
                ));
            }
            Ok(CffAuthor::Structured(fields))
        }
        CitationAuthor::Plain(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(config_err(
                    "[citation] author entry must not be empty to export CITATION.cff",
                ));
            }
            if let Some((family, given)) = trimmed.split_once(',') {
                let family = family.trim();
                let given = given.trim();
                if family.is_empty() && given.is_empty() {
                    return Err(config_err(
                        "[citation] author entry must not be empty to export CITATION.cff",
                    ));
                }
                return Ok(CffAuthor::Structured(CffAuthorFields {
                    family_names: (!family.is_empty()).then(|| family.to_string()),
                    given_names: (!given.is_empty()).then(|| given.to_string()),
                    ..CffAuthorFields::default()
                }));
            }
            let mut words: Vec<&str> = trimmed.split_whitespace().collect();
            if words.len() == 1 {
                return Ok(CffAuthor::Structured(CffAuthorFields {
                    name: Some(trimmed.to_string()),
                    ..CffAuthorFields::default()
                }));
            }
            let Some(family) = words.pop() else {
                return Err(config_err(
                    "[citation] author entry must not be empty to export CITATION.cff",
                ));
            };
            Ok(CffAuthor::Structured(CffAuthorFields {
                family_names: Some(family.to_string()),
                given_names: Some(words.join(" ")),
                ..CffAuthorFields::default()
            }))
        }
    }
}

/// Convert a CFF author back to a `[citation]` author.
///
/// Structured CFF mappings stay structured (lossless for exported structured
/// forms); bare CFF strings stay plain strings.
pub fn author_from_cff(author: &CffAuthor) -> Result<CitationAuthor> {
    match author {
        CffAuthor::Plain(value) => {
            if value.trim().is_empty() {
                return Err(config_err("CITATION.cff author entry must not be empty"));
            }
            Ok(CitationAuthor::Plain(value.clone()))
        }
        CffAuthor::Structured(fields) => {
            let mapped = StructuredAuthor {
                family_names: fields.family_names.clone(),
                given_names: fields.given_names.clone(),
                name: fields.name.clone(),
                orcid: fields.orcid.clone(),
                affiliation: fields.affiliation.clone(),
                email: fields.email.clone(),
            };
            if mapped == StructuredAuthor::default() {
                return Err(config_err(
                    "CITATION.cff author mapping must set at least one of family-names, given-names, name, orcid, affiliation, or email",
                ));
            }
            Ok(CitationAuthor::Structured(mapped))
        }
    }
}

/// Export the workflow `[citation]` table as a CFF 1.2.0 document.
///
/// Fails with a clear error when the workflow has no `[citation]` table, no
/// non-empty title, or no authors — no placeholder values are synthesized.
pub fn export_cff(config: &WorkflowConfig) -> Result<String> {
    let citation = config.citation.as_ref().ok_or_else(|| {
        config_err(
            "workflow has no [citation] table — add [citation] with title and authors before exporting CITATION.cff",
        )
    })?;
    export_citation_cff(citation)
}

/// Export a [`CitationInfo`] directly as a CFF 1.2.0 document.
pub fn export_citation_cff(citation: &CitationInfo) -> Result<String> {
    let title = citation
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            config_err("[citation] must declare a non-empty title to export CITATION.cff")
        })?;
    if citation.authors.is_empty() {
        return Err(config_err(
            "[citation] must declare at least one author to export CITATION.cff",
        ));
    }
    let authors = citation
        .authors
        .iter()
        .map(author_to_cff)
        .collect::<Result<Vec<_>>>()?;
    let r#type = non_empty(&citation.r#type).unwrap_or_else(|| DEFAULT_CFF_TYPE.to_string());
    let document = CffDocument {
        cff_version: CFF_VERSION.to_string(),
        message: Some(DEFAULT_CFF_MESSAGE.to_string()),
        r#type: Some(r#type),
        title: title.to_string(),
        authors,
        doi: non_empty(&citation.doi),
        url: non_empty(&citation.url),
        repository_code: non_empty(&citation.repository_code),
        version: non_empty(&citation.version),
        date_released: non_empty(&citation.date_released),
        license: non_empty(&citation.license),
        keywords: citation
            .keywords
            .iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect(),
        r#abstract: non_empty(&citation.r#abstract),
    };
    let mut output = serde_norway::to_string(&document)
        .map_err(|e| config_err(format!("failed to serialize CITATION.cff: {e}")))?;
    if !output.ends_with('\n') {
        output.push('\n');
    }
    Ok(output)
}

/// Import a CFF 1.2.0 document into a [`CitationInfo`].
///
/// Rejects missing or non-1.2.0 `cff-version`, empty titles/authors, and
/// malformed YAML with clear error messages.
pub fn import_cff(content: &str) -> Result<CitationInfo> {
    validate_cff_version(content)?;
    let document: CffDocument = serde_norway::from_str(content)
        .map_err(|e| config_err(format!("invalid CITATION.cff: {e}")))?;
    let title = document.title.trim();
    if title.is_empty() {
        return Err(config_err("CITATION.cff title must not be empty"));
    }
    if document.authors.is_empty() {
        return Err(config_err("CITATION.cff must declare at least one author"));
    }
    let authors = document
        .authors
        .iter()
        .map(author_from_cff)
        .collect::<Result<Vec<_>>>()?;
    Ok(CitationInfo {
        doi: document.doi,
        url: document.url,
        authors,
        title: Some(title.to_string()),
        repository_code: document.repository_code,
        version: document.version,
        date_released: document.date_released,
        license: document.license,
        keywords: document.keywords,
        r#abstract: document.r#abstract,
        r#type: document.r#type,
    })
}

#[derive(Deserialize)]
struct CffVersionProbe {
    #[serde(rename = "cff-version", default)]
    cff_version: Option<serde_norway::Value>,
}

fn validate_cff_version(content: &str) -> Result<()> {
    let probe: CffVersionProbe = serde_norway::from_str(content)
        .map_err(|e| config_err(format!("invalid CITATION.cff: {e}")))?;
    match probe.cff_version {
        None => Err(config_err(
            "CITATION.cff is missing required 'cff-version' field",
        )),
        Some(value) => match value.as_str() {
            Some(CFF_VERSION) => Ok(()),
            Some(other) => Err(config_err(format!(
                "unsupported CITATION.cff cff-version '{other}': expected '{CFF_VERSION}'"
            ))),
            None => Err(config_err(format!(
                "CITATION.cff 'cff-version' must be the string '{CFF_VERSION}'"
            ))),
        },
    }
}

/// Replace the `[citation]` table on an existing workflow and render canonical
/// TOML via [`crate::format::format_workflow`] (all other tables preserved).
pub fn render_workflow_with_citation(config: &WorkflowConfig, citation: &CitationInfo) -> String {
    let mut updated = config.clone();
    updated.citation = Some(citation.clone());
    crate::format::format_workflow(&updated)
}

/// Build a minimal rule-less workflow (`[workflow]` + `[citation]`) and render
/// it as canonical TOML.
///
/// `version` is taken from the citation when present, otherwise the workflow
/// default (`0.1.0`) applies.
pub fn render_minimal_workflow_with_citation(
    name: &str,
    citation: &CitationInfo,
) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(config_err(
            "workflow name must not be empty when creating a workflow from CITATION.cff",
        ));
    }
    let quoted_name = toml::Value::String(name.to_string()).to_string();
    let minimal = format!("[workflow]\nname = {quoted_name}\n");
    let mut config = WorkflowConfig::parse(&minimal)?;
    if let Some(version) = non_empty(&citation.version) {
        config.workflow.version = version;
    }
    config.citation = Some(citation.clone());
    Ok(crate::format::format_workflow(&config))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_config() -> WorkflowConfig {
        WorkflowConfig::parse(
            r#"
            [workflow]
            name = "demo"
            version = "0.4.0"

            [citation]
            title = "Demo workflow"
            doi = "10.1234/demo"
            url = "https://example.org/demo"
            repository_code = "https://github.com/example/demo"
            version = "1.2.3"
            date_released = "2026-12-14"
            license = "MIT"
            keywords = ["bioinformatics", "pipeline"]
            abstract = "A short abstract."
            type = "software"
            authors = [
                "Wang, Shixiang",
                "Alice Smith",
                "Plato",
                { family_names = "Doe", given_names = "Jane", orcid = "https://orcid.org/0000-0002-1825-0097", affiliation = "Example Lab", email = "jane@example.org" },
            ]
            "#,
        )
        .expect("fixture workflow parses")
    }

    #[test]
    fn export_requires_citation() {
        let config = WorkflowConfig::parse("[workflow]\nname = \"demo\"\n").unwrap();
        let err = export_cff(&config).unwrap_err().to_string();
        assert!(err.contains("no [citation] table"), "{err}");
    }

    #[test]
    fn export_requires_title() {
        let config = WorkflowConfig::parse(
            "[workflow]\nname = \"demo\"\n[citation]\nauthors = [\"Alice Smith\"]\n",
        )
        .unwrap();
        let err = export_cff(&config).unwrap_err().to_string();
        assert!(err.contains("title"), "{err}");
    }

    #[test]
    fn export_requires_authors() {
        let config =
            WorkflowConfig::parse("[workflow]\nname = \"demo\"\n[citation]\ntitle = \"Demo\"\n")
                .unwrap();
        let err = export_cff(&config).unwrap_err().to_string();
        assert!(err.contains("at least one author"), "{err}");
    }

    #[test]
    fn plain_author_splitting() {
        let family_given = author_to_cff(&CitationAuthor::plain("Wang, Shixiang")).unwrap();
        match family_given {
            CffAuthor::Structured(a) => {
                assert_eq!(a.family_names.as_deref(), Some("Wang"));
                assert_eq!(a.given_names.as_deref(), Some("Shixiang"));
                assert!(a.name.is_none());
            }
            other => panic!("expected structured, got {other:?}"),
        }
        let given_family = author_to_cff(&CitationAuthor::plain("Shixiang Wang")).unwrap();
        match given_family {
            CffAuthor::Structured(a) => {
                assert_eq!(a.family_names.as_deref(), Some("Wang"));
                assert_eq!(a.given_names.as_deref(), Some("Shixiang"));
            }
            other => panic!("expected structured, got {other:?}"),
        }
        let single = author_to_cff(&CitationAuthor::plain("Plato")).unwrap();
        match single {
            CffAuthor::Structured(a) => {
                assert_eq!(a.name.as_deref(), Some("Plato"));
                assert!(a.family_names.is_none());
            }
            other => panic!("expected structured, got {other:?}"),
        }
    }

    #[test]
    fn structured_author_maps_directly() {
        let author = CitationAuthor::Structured(StructuredAuthor {
            family_names: Some("Doe".into()),
            given_names: Some("Jane".into()),
            name: None,
            orcid: Some("https://orcid.org/0000-0002-1825-0097".into()),
            affiliation: Some("Example Lab".into()),
            email: Some("jane@example.org".into()),
        });
        let cff = author_to_cff(&author).unwrap();
        match &cff {
            CffAuthor::Structured(a) => {
                assert_eq!(a.family_names.as_deref(), Some("Doe"));
                assert_eq!(a.given_names.as_deref(), Some("Jane"));
                assert!(a.name.is_none());
                assert_eq!(
                    a.orcid.as_deref(),
                    Some("https://orcid.org/0000-0002-1825-0097")
                );
                assert_eq!(a.affiliation.as_deref(), Some("Example Lab"));
                assert_eq!(a.email.as_deref(), Some("jane@example.org"));
            }
            other => panic!("expected structured, got {other:?}"),
        }
        assert_eq!(author_from_cff(&cff).unwrap(), author);
    }

    #[test]
    fn export_emits_fixed_key_order_and_defaults() {
        let config = full_config();
        let cff = export_cff(&config).unwrap();
        let positions: Vec<usize> = [
            "cff-version: 1.2.0",
            "\nmessage:",
            "\ntype: software",
            "\ntitle: Demo workflow",
            "\nauthors:",
            "\ndoi:",
            "\nurl:",
            "\nrepository-code:",
            "\nversion:",
            "\ndate-released:",
            "\nlicense:",
            "\nkeywords:",
            "\nabstract:",
        ]
        .iter()
        .map(|needle| {
            cff.find(needle)
                .unwrap_or_else(|| panic!("missing {needle} in:\n{cff}"))
        })
        .collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{cff}");
        assert!(cff.contains("If you use this workflow, please cite it as below."));
    }

    #[test]
    fn round_trip_export_import_export_is_byte_stable() {
        let config = full_config();
        let first = export_cff(&config).unwrap();
        let citation = import_cff(&first).unwrap();
        let second = export_citation_cff(&citation).unwrap();
        assert_eq!(first, second);
        // Structured author survives losslessly.
        assert_eq!(citation.authors.len(), 4);
        match &citation.authors[3] {
            CitationAuthor::Structured(a) => {
                assert_eq!(a.family_names.as_deref(), Some("Doe"));
                assert_eq!(a.given_names.as_deref(), Some("Jane"));
                assert_eq!(a.email.as_deref(), Some("jane@example.org"));
            }
            other => panic!("expected structured author, got {other:?}"),
        }
    }

    #[test]
    fn import_rejects_missing_and_wrong_version() {
        let missing = "title: Demo\nauthors:\n  - Jane Doe\n";
        let err = import_cff(missing).unwrap_err().to_string();
        assert!(err.contains("missing required 'cff-version'"), "{err}");

        let wrong = "cff-version: 1.0.0\ntitle: Demo\nauthors:\n  - Jane Doe\n";
        let err = import_cff(wrong).unwrap_err().to_string();
        assert!(
            err.contains("unsupported CITATION.cff cff-version '1.0.0'"),
            "{err}"
        );
    }

    #[test]
    fn import_repo_fixture() {
        let fixture = include_str!("../tests/fixtures/CITATION.cff");
        let citation = import_cff(fixture).unwrap();
        assert_eq!(
            citation.title.as_deref(),
            Some("oxo-flow: compiled, memory-safe bioinformatics workflow orchestration")
        );
        assert_eq!(citation.doi.as_deref(), Some("10.64898/2026.06.11.731578"));
        assert_eq!(citation.version.as_deref(), Some("0.35.1"));
        assert_eq!(citation.date_released.as_deref(), Some("2026-12-14"));
        assert_eq!(
            citation.license.as_deref(),
            Some("Apache-2.0 AND LicenseRef-Proprietary")
        );
        assert_eq!(citation.keywords.len(), 7);
        assert!(
            citation
                .r#abstract
                .as_deref()
                .is_some_and(|a| a.contains("Rust-native"))
        );
        assert_eq!(citation.authors.len(), 1);
        match &citation.authors[0] {
            CitationAuthor::Structured(a) => {
                assert_eq!(a.family_names.as_deref(), Some("Wang"));
                assert_eq!(a.given_names.as_deref(), Some("Shixiang"));
                assert_eq!(
                    a.orcid.as_deref(),
                    Some("https://orcid.org/0000-0001-9855-7357")
                );
                assert_eq!(a.affiliation.as_deref(), Some("Traitome"));
            }
            other => panic!("expected structured author, got {other:?}"),
        }
    }

    #[test]
    fn render_workflow_with_citation_preserves_other_tables() {
        let base = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "existing"

            [config]
            threads = 4

            [[rules]]
            name = "step1"
            shell = "echo hi"
            "#,
        )
        .unwrap();
        let citation = CitationInfo {
            title: Some("Merged citation".into()),
            authors: vec![CitationAuthor::plain("Alice Smith")],
            ..CitationInfo::default()
        };
        let toml = render_workflow_with_citation(&base, &citation);
        let reparsed = WorkflowConfig::parse(&toml).expect("rendered workflow parses");
        assert_eq!(reparsed.workflow.name, "existing");
        assert_eq!(reparsed.rules.len(), 1);
        assert_eq!(reparsed.rules[0].name, "step1");
        assert_eq!(
            reparsed.citation.as_ref().and_then(|c| c.title.as_deref()),
            Some("Merged citation")
        );
        assert_eq!(render_workflow_with_citation(&reparsed, &citation), toml);
    }

    #[test]
    fn render_minimal_workflow_with_citation_round_trip() {
        let citation = import_cff(
            "cff-version: 1.2.0\ntitle: Minimal\nauthors:\n  - name: Example Org\nversion: 2.0.0\n",
        )
        .unwrap();
        let toml = render_minimal_workflow_with_citation("minimal", &citation).unwrap();
        let config = WorkflowConfig::parse(&toml).unwrap();
        assert_eq!(config.workflow.name, "minimal");
        assert_eq!(config.workflow.version, "2.0.0");
        assert!(config.citation.is_some());
        assert!(config.rules.is_empty());
    }
}
