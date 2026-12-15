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
use std::collections::BTreeMap;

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
    /// Unmapped CFF author fields (reported as import warnings).
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_norway::Value>,
}

impl CffAuthorFields {
    fn is_empty(&self) -> bool {
        [
            &self.family_names,
            &self.given_names,
            &self.name,
            &self.orcid,
            &self.affiliation,
            &self.email,
        ]
        .iter()
        .all(|v| v.as_deref().map(str::trim).is_none_or(str::is_empty))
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
    /// Unmapped CFF fields (reported as import warnings).
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_norway::Value>,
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
                extra: BTreeMap::new(),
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
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(config_err("CITATION.cff author entry must not be empty"));
            }
            Ok(CitationAuthor::Plain(trimmed.to_string()))
        }
        CffAuthor::Structured(fields) => {
            if fields.is_empty() {
                return Err(config_err(
                    "CITATION.cff author mapping must set at least one of family-names, given-names, name, orcid, affiliation, or email",
                ));
            }
            let mapped = StructuredAuthor {
                family_names: non_empty(&fields.family_names),
                given_names: non_empty(&fields.given_names),
                name: non_empty(&fields.name),
                orcid: non_empty(&fields.orcid),
                affiliation: non_empty(&fields.affiliation),
                email: non_empty(&fields.email),
            };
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
        extra: BTreeMap::new(),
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
/// malformed YAML with clear error messages. Fields with no `[citation]`
/// representation are dropped; use [`import_cff_with_warnings`] to receive
/// warnings describing them.
pub fn import_cff(content: &str) -> Result<CitationInfo> {
    Ok(import_cff_with_warnings(content)?.0)
}

/// Import a CFF 1.2.0 document, returning the [`CitationInfo`] and warnings
/// for content that is not represented in `[citation]` (unmapped CFF fields,
/// including unmapped author fields, and a non-default `message`).
///
/// The returned warnings are in deterministic order: top-level document
/// fields in key order, then author fields in author and key order, then the
/// `message` notice.
pub fn import_cff_with_warnings(content: &str) -> Result<(CitationInfo, Vec<String>)> {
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
    let mut warnings = Vec::new();
    for key in document.extra.keys() {
        warnings.push(format!(
            "CITATION.cff field '{key}' is not mapped to [citation] and was ignored"
        ));
    }
    let mut authors = Vec::with_capacity(document.authors.len());
    for (index, author) in document.authors.iter().enumerate() {
        if let CffAuthor::Structured(fields) = author {
            for key in fields.extra.keys() {
                warnings.push(format!(
                    "CITATION.cff author {} field '{key}' is not mapped to [citation] and was ignored",
                    index + 1
                ));
            }
        }
        authors.push(author_from_cff(author)?);
    }
    if let Some(message) = non_empty(&document.message)
        && message != DEFAULT_CFF_MESSAGE
    {
        warnings.push(format!(
            "CITATION.cff 'message' is not stored in [citation]; exporting will use the default message '{DEFAULT_CFF_MESSAGE}'"
        ));
    }
    let citation = CitationInfo {
        doi: non_empty(&document.doi),
        url: non_empty(&document.url),
        authors,
        title: Some(title.to_string()),
        repository_code: non_empty(&document.repository_code),
        version: non_empty(&document.version),
        date_released: non_empty(&document.date_released),
        license: non_empty(&document.license),
        keywords: document
            .keywords
            .iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect(),
        r#abstract: non_empty(&document.r#abstract),
        r#type: non_empty(&document.r#type),
    };
    Ok((citation, warnings))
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

/// Update the `[citation]` table in raw workflow TOML **in place**.
///
/// Unlike [`render_workflow_with_citation`], this edits only the top-level
/// `[citation]` table of the source document: comments, formatting, `[[include]]`
/// directives, and every other table stay byte-for-byte as authored. Because no
/// [`WorkflowConfig::from_file`] load happens, include modules are never inlined
/// and load-time-resolved data (`pairs_file`/`sample_pattern` discoveries) is
/// never materialized.
pub fn update_workflow_toml_with_citation(
    content: &str,
    citation: &CitationInfo,
) -> Result<String> {
    let mut document: toml_edit::DocumentMut =
        content.parse().map_err(|e: toml_edit::TomlError| {
            config_err(format!("failed to parse workflow TOML: {e}"))
        })?;
    let mut root = toml::Table::new();
    let citation_value = toml::Value::try_from(citation)
        .map_err(|e| config_err(format!("failed to serialize [citation] table: {e}")))?;
    root.insert("citation".to_string(), citation_value);
    let wrapped = toml::to_string(&root)
        .map_err(|e| config_err(format!("failed to serialize [citation] table: {e}")))?;
    let citation_doc: toml_edit::DocumentMut =
        wrapped.parse().map_err(|e: toml_edit::TomlError| {
            config_err(format!("failed to build [citation] table: {e}"))
        })?;
    let item = citation_doc
        .get("citation")
        .cloned()
        .ok_or_else(|| config_err("failed to build [citation] table"))?;
    document.as_table_mut().insert("citation", item);
    Ok(document.to_string())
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
    fn update_workflow_toml_appends_citation_and_preserves_source_text() {
        let source = "# top comment\n[workflow]\nname = \"demo\"\n\n# rule comment\n[[rules]]\nname = \"step1\"\nshell = \"echo hi\"\n";
        let citation = CitationInfo {
            title: Some("Added citation".into()),
            authors: vec![CitationAuthor::plain("Alice Smith")],
            ..CitationInfo::default()
        };
        let updated =
            update_workflow_toml_with_citation(source, &citation).expect("update succeeds");

        // All original text (comments, formatting, rules) survives; only the
        // new [citation] table is inserted.
        assert!(
            updated.contains("# top comment"),
            "top comment lost: {updated}"
        );
        assert!(updated.contains("[citation]"), "updated: {updated}");
        assert!(updated.contains("name = \"demo\""), "updated: {updated}");
        assert!(updated.contains("name = \"step1\""), "updated: {updated}");
        assert!(
            updated.contains("shell = \"echo hi\""),
            "updated: {updated}"
        );
        assert!(
            updated.contains("title = \"Added citation\""),
            "updated: {updated}"
        );

        let reparsed = WorkflowConfig::parse(&updated).expect("updated workflow parses");
        assert_eq!(reparsed.workflow.name, "demo");
        assert_eq!(reparsed.rules.len(), 1);
        assert_eq!(
            reparsed.citation.as_ref().and_then(|c| c.title.as_deref()),
            Some("Added citation")
        );

        // Applying the same citation again is a no-op (idempotent).
        assert_eq!(
            update_workflow_toml_with_citation(&updated, &citation).expect("idempotent update"),
            updated
        );
    }

    #[test]
    fn update_workflow_toml_replaces_existing_citation_without_touching_other_tables() {
        let source = r#"# header comment
[workflow]
name = "existing"

[citation]
title = "Old title"
doi = "10.0000/old"

# keep this config comment
[config]
threads = 8

[[rules]]
name = "step1"
shell = "echo hi"
"#;
        let citation = CitationInfo {
            title: Some("New title".into()),
            authors: vec![CitationAuthor::plain("Bob Jones")],
            doi: Some("10.1234/new".into()),
            ..CitationInfo::default()
        };
        let updated =
            update_workflow_toml_with_citation(source, &citation).expect("update succeeds");

        assert_eq!(
            updated.matches("[citation]").count(),
            1,
            "exactly one citation table: {updated}"
        );
        assert!(!updated.contains("Old title"), "updated: {updated}");
        assert!(!updated.contains("10.0000/old"), "updated: {updated}");
        assert!(
            updated.contains("title = \"New title\""),
            "updated: {updated}"
        );
        assert!(
            updated.contains("doi = \"10.1234/new\""),
            "updated: {updated}"
        );
        assert!(
            updated.contains("# header comment"),
            "search header comment lost: {updated}"
        );
        assert!(
            updated.contains("# keep this config comment"),
            "config comment lost: {updated}"
        );
        assert!(
            updated.contains("threads = 8"),
            "config table lost: {updated}"
        );
        assert!(
            updated.contains("name = \"step1\"") && updated.contains("shell = \"echo hi\""),
            "rule table lost: {updated}"
        );

        let reparsed = WorkflowConfig::parse(&updated).expect("updated workflow parses");
        assert_eq!(reparsed.workflow.name, "existing");
        assert_eq!(
            reparsed.citation.as_ref().and_then(|c| c.title.as_deref()),
            Some("New title")
        );
        assert_eq!(
            reparsed.citation.as_ref().and_then(|c| c.doi.as_deref()),
            Some("10.1234/new")
        );
    }

    #[test]
    fn update_workflow_toml_nests_structured_authors_under_citation() {
        let source = "[workflow]\nname = \"existing\"\n";
        let citation = CitationInfo {
            title: Some("Structured".into()),
            authors: vec![CitationAuthor::Structured(StructuredAuthor {
                family_names: Some("Doe".into()),
                given_names: Some("Jane".into()),
                name: None,
                orcid: Some("https://orcid.org/0000-0002-1825-0097".into()),
                affiliation: None,
                email: Some("jane@example.org".into()),
            })],
            ..CitationInfo::default()
        };
        let updated =
            update_workflow_toml_with_citation(source, &citation).expect("update succeeds");

        assert!(
            updated.contains("[[citation.authors]]"),
            "structured authors must be nested under citation: {updated}"
        );
        assert!(
            !updated.lines().any(|line| line.trim() == "[[authors]]"),
            "authors must not leak to the document root: {updated}"
        );
        let reparsed = WorkflowConfig::parse(&updated).expect("updated workflow parses");
        let reparsed_citation = reparsed.citation.expect("citation parsed");
        assert_eq!(reparsed_citation.authors.len(), 1);
        assert!(matches!(
            &reparsed_citation.authors[0],
            CitationAuthor::Structured(a) if a.family_names.as_deref() == Some("Doe")
        ));
    }

    #[test]
    fn update_workflow_toml_preserves_include_directives_without_inlining() {
        let source = r#"# modular workflow
[workflow]
name = "modular"
sample_pattern = "data/{sample}_R1.fastq.gz"

[[include]]
path = "modules/qc.oxoflow"
namespace = "qc"

[[rules]]
name = "local_step"
shell = "echo local"
"#;
        let citation = CitationInfo {
            title: Some("Modular citation".into()),
            authors: vec![CitationAuthor::plain("Alice Smith")],
            ..CitationInfo::default()
        };
        let updated =
            update_workflow_toml_with_citation(source, &citation).expect("update succeeds");

        assert!(
            updated.contains("[[include]]") && updated.contains("path = \"modules/qc.oxoflow\""),
            "include directive must be preserved: {updated}"
        );
        assert!(
            updated.contains("sample_pattern = \"data/{sample}_R1.fastq.gz\""),
            "raw sample_pattern must be preserved: {updated}"
        );
        // No resolution happened, so no module rule was inlined and no derived
        // discovery output (e.g. injected config entries) was materialized.
        let reparsed = WorkflowConfig::parse(&updated).expect("updated workflow parses");
        assert_eq!(reparsed.includes.len(), 1);
        assert_eq!(reparsed.rules.len(), 1);
        assert_eq!(reparsed.rules[0].name, "local_step");
        assert_eq!(
            reparsed.citation.as_ref().and_then(|c| c.title.as_deref()),
            Some("Modular citation")
        );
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

    #[test]
    fn import_trims_and_drops_blank_author_fields_with_export_closure() {
        let citation = import_cff(
            "cff-version: 1.2.0\ntitle: Trim Test\nauthors:\n  - family-names: \"  Doe  \"\n    given-names: \"\"\n    orcid: \"   \"\n  - \"  Alice Smith  \"\n",
        )
        .unwrap();
        assert_eq!(citation.authors.len(), 2);
        match &citation.authors[0] {
            CitationAuthor::Structured(a) => {
                assert_eq!(a.family_names.as_deref(), Some("Doe"));
                assert!(a.given_names.is_none());
                assert!(a.orcid.is_none());
            }
            other => panic!("expected structured author, got {other:?}"),
        }
        match &citation.authors[1] {
            CitationAuthor::Plain(name) => assert_eq!(name, "Alice Smith"),
            other => panic!("expected plain author, got {other:?}"),
        }
        let toml = render_minimal_workflow_with_citation("trim", &citation).unwrap();
        let config = WorkflowConfig::parse(&toml).expect("rendered workflow parses");
        export_cff(&config).expect("imported workflow must re-export cleanly");
    }

    #[test]
    fn import_rejects_blank_author_entries() {
        let structured = "cff-version: 1.2.0\ntitle: Bad\nauthors:\n  - family-names: \"\"\n    given-names: \"   \"\n";
        let err = import_cff(structured).unwrap_err().to_string();
        assert!(
            err.contains("author mapping must set at least one"),
            "{err}"
        );

        let plain = "cff-version: 1.2.0\ntitle: Bad\nauthors:\n  - \"   \"\n";
        let err = import_cff(plain).unwrap_err().to_string();
        assert!(err.contains("author entry must not be empty"), "{err}");
    }

    #[test]
    fn import_trims_and_filters_optional_fields_and_keywords() {
        let citation = import_cff(
            "cff-version: 1.2.0\ntitle: \"  Trimmed Title  \"\nauthors:\n  - family-names: Doe\ndoi: \"\"\nurl: \"  https://example.org  \"\nrepository-code: \"   \"\nversion: \" 2.0.0 \"\ndate-released: \" 2026-01-15 \"\nlicense: \"  \"\nkeywords:\n  - \"  genomics \"\n  - \"   \"\nabstract: \"  An abstract.  \"\ntype: \"  software  \"\n",
        )
        .unwrap();
        assert_eq!(citation.title.as_deref(), Some("Trimmed Title"));
        assert!(citation.doi.is_none());
        assert_eq!(citation.url.as_deref(), Some("https://example.org"));
        assert!(citation.repository_code.is_none());
        assert_eq!(citation.version.as_deref(), Some("2.0.0"));
        assert_eq!(citation.date_released.as_deref(), Some("2026-01-15"));
        assert!(citation.license.is_none());
        assert_eq!(citation.keywords, vec!["genomics".to_string()]);
        assert_eq!(citation.r#abstract.as_deref(), Some("An abstract."));
        assert_eq!(citation.r#type.as_deref(), Some("software"));
        let exported = export_citation_cff(&citation).expect("normalized citation exports");
        assert!(!exported.contains("doi:"), "{exported}");
        assert!(!exported.contains("license:"), "{exported}");
        assert!(!exported.contains("repository-code:"), "{exported}");
        assert_eq!(import_cff(&exported).unwrap(), citation);
    }

    #[test]
    fn import_reports_unmapped_fields_and_custom_message_warnings() {
        let content = "cff-version: 1.2.0\nmessage: Please cite this custom.\ntitle: Warn Test\nauthors:\n  - family-names: Doe\n    alias: JD\n    post-code: \"12345\"\nidentifiers:\n  - type: doi\n    value: 10.1234/x\npreferred-citation:\n  title: Other\n";
        let (citation, warnings) = import_cff_with_warnings(content).unwrap();
        assert_eq!(citation.title.as_deref(), Some("Warn Test"));
        assert_eq!(warnings.len(), 5, "{warnings:?}");
        assert!(warnings[0].contains("'identifiers'"), "{warnings:?}");
        assert!(warnings[1].contains("'preferred-citation'"), "{warnings:?}");
        assert!(
            warnings[2].contains("author 1 field 'alias'"),
            "{warnings:?}"
        );
        assert!(
            warnings[3].contains("author 1 field 'post-code'"),
            "{warnings:?}"
        );
        assert!(
            warnings[4].contains("'message'") && warnings[4].contains("not stored"),
            "{warnings:?}"
        );
        // The non-warning wrapper still returns the citation.
        let (_, empty) = import_cff_with_warnings(
            "cff-version: 1.2.0\ntitle: Clean\nauthors:\n  - family-names: Doe\n",
        )
        .unwrap();
        assert!(empty.is_empty(), "{empty:?}");
    }
}
