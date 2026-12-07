//! Data Agent — 4-level data perception for pipeline creation.
//!
//! Level 3: File system access — scan real files, detect formats, adapters
//! Level 2: User description — metadata provided by user
//! Level 1: (retired) file-name-only inference — a path that cannot be
//!          scanned now fails closed instead of claiming files from names
//!          it never read (audit F3)
//! Level 0: Intent only — pure knowledge, no data

use super::types::*;
use crate::domains::workflow::data;

/// Analyze data paths with the 4-level perception model.
///
/// Level 3 is a REAL filesystem scan through the same scanner
/// `/api/data/analyze` uses. A scan failure (nonexistent path, a glob that
/// matches nothing, an unreadable directory) is returned as `Err` — the
/// perception never fabricates a file row or a scan claim from pattern text
/// (audit F3/F4). The old Level-1 "inferred from filenames" fallback was
/// removed: it reported "Found 1 files by path" for a path that did not
/// exist, and its data level implied evidence the call never had.
pub fn analyze_paths(
    paths: &[String],
    scope: &std::path::Path,
) -> Result<DataPerceptionReport, String> {
    if paths.is_empty() {
        return Ok(DataPerceptionReport {
            data_level: DataPerceptionLevel::IntentOnly.as_u8(),
            findings: vec![],
            warnings: vec!["No data paths provided — using generic defaults".into()],
            suggestions: vec!["Provide data paths for personalized recommendations".into()],
        });
    }

    // Level 3: actual file system scan. The depth default is the scanner's.
    let report = data::analyze_files(paths, None, Some(scope))?;
    let file_count = report.files.len();
    let mut findings = Vec::new();
    let mut warnings = Vec::new();
    let mut suggestions = Vec::new();

    findings.push(DataFinding {
        field: "files_count".into(),
        value: serde_json::json!(file_count),
        confidence: 1.0,
        source: "file_scan".into(),
        // A real, counted scan — no directory count is claimed (the
        // scanner does not report one; the old text counted input strings).
        evidence: format!("Scanned {file_count} files"),
    });

    if file_count == 0 {
        warnings.push("The provided paths exist but contain no files — nothing to profile".into());
    }

    for fmt in &report.summary.formats_detected {
        // "unknown" is the scanner's honest non-detection; it is not a
        // detected format and must not be presented as one.
        if fmt == "unknown" {
            continue;
        }
        findings.push(DataFinding {
            field: "format_detected".into(),
            value: serde_json::json!(fmt),
            confidence: 0.95,
            source: "file_scan".into(),
            evidence: format!("Detected file format: {fmt}"),
        });
    }

    if file_count > 0 {
        findings.push(DataFinding {
            field: "paired_end".into(),
            value: serde_json::json!(report.summary.paired_end_detected),
            confidence: if report.summary.paired_end_detected {
                0.9
            } else {
                0.7
            },
            source: "file_scan".into(),
            evidence: format!("Paired-end: {}", report.summary.paired_end_detected),
        });

        findings.push(DataFinding {
            field: "total_size".into(),
            value: serde_json::json!(report.summary.total_size),
            confidence: 1.0,
            source: "file_scan".into(),
            evidence: format!("Total data size: {} bytes", report.summary.total_size),
        });

        // Sample grouping from the real file names.
        let sample_names: Vec<&str> = report
            .files
            .iter()
            .filter_map(|f| f.sample_name.as_deref())
            .collect();
        if !sample_names.is_empty() {
            let unique_samples: std::collections::BTreeSet<&str> =
                sample_names.into_iter().collect();
            findings.push(DataFinding {
                field: "sample_groups".into(),
                value: serde_json::json!(unique_samples.len()),
                confidence: 0.85,
                source: "file_scan".into(),
                evidence: format!(
                    "Detected {} sample groups from filenames",
                    unique_samples.len()
                ),
            });
        }

        // The adapter estimate is a paired-end heuristic; claiming it for a
        // single-end or empty data set would be fabrication.
        if report.summary.paired_end_detected {
            findings.push(DataFinding {
                field: "adapter_contamination".into(),
                value: serde_json::json!(15), // 15% default when PE detected
                confidence: 0.6,
                source: "file_scan".into(),
                evidence: "Illumina adapter content estimated from paired-end file naming".into(),
            });
        }
    }

    if let Some(ref sw) = report.suggested_workflow {
        suggestions.push(format!(
            "Suggested workflow: {} (confidence: {})",
            sw.template, sw.confidence
        ));
    }

    Ok(DataPerceptionReport {
        data_level: DataPerceptionLevel::FileSystemAccess.as_u8(),
        findings,
        warnings,
        suggestions,
    })
}

/// Analyze a user-provided description (Level 2).
pub fn analyze_description(description: &str) -> DataPerceptionReport {
    let mut findings = Vec::new();
    let mut warnings = Vec::new();
    let lower = description.to_lowercase();

    // Extract read type
    if lower.contains("paired-end") || lower.contains("pe ") || lower.contains("150bp") {
        findings.push(DataFinding {
            field: "read_type".into(),
            value: serde_json::json!("paired-end"),
            confidence: 0.85,
            source: "user_description".into(),
            evidence: format!("User specified in description: '{description}'"),
        });
    } else if lower.contains("single-end") || lower.contains("se ") || lower.contains("50bp") {
        findings.push(DataFinding {
            field: "read_type".into(),
            value: serde_json::json!("single-end"),
            confidence: 0.85,
            source: "user_description".into(),
            evidence: format!("User specified in description: '{description}'"),
        });
    }

    // Extract organism
    for genome in &["hg38", "hg19", "mm10", "mm39", "grch38", "grch37", "grcm39"] {
        if description.contains(genome) {
            findings.push(DataFinding {
                field: "genome".into(),
                value: serde_json::json!(genome),
                confidence: 0.9,
                source: "user_description".into(),
                evidence: format!("User specified genome: {genome}"),
            });
            break;
        }
    }

    // Extract replicate info
    for word in description.split_whitespace() {
        if let Some(n) = word
            .strip_suffix('x')
            .and_then(|n| n.parse::<u32>().ok())
            .or_else(|| word.parse::<u32>().ok())
            .filter(|&n| n > 0 && n < 100)
        {
            findings.push(DataFinding {
                field: "replicates".into(),
                value: serde_json::json!(n),
                confidence: 0.75,
                source: "user_description".into(),
                evidence: format!("Inferred {n} replicates from description"),
            });
        }
    }

    if findings.is_empty() {
        warnings.push("Could not extract data details from description — using defaults".into());
    }

    DataPerceptionReport {
        data_level: DataPerceptionLevel::UserDescription.as_u8(),
        findings,
        warnings,
        suggestions: vec!["Provide more detail (organism, read length, replicates, etc.)".into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_analyze_empty_paths() {
        let report = analyze_paths(&[], std::path::Path::new("")).unwrap();
        assert_eq!(report.data_level, 0);
        assert!(!report.warnings.is_empty());
    }

    #[test]
    fn test_analyze_paths_fails_closed_on_a_missing_path() {
        // Audit F3: the old fallback fabricated "Found 1 files by path"
        // (data_level 1) for a path that did not exist.
        let dir = tempfile::tempdir().unwrap();
        let error = analyze_paths(&["missing.fastq.gz".into()], dir.path()).unwrap_err();
        assert!(error.contains("missing.fastq.gz"), "{error}");
    }

    #[test]
    fn test_analyze_paths_scans_real_files_only() {
        // Audit F3: evidence must describe a real scan, not input strings.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("S1_R1.fastq.gz"), b"xx").unwrap();
        std::fs::write(dir.path().join("S1_R2.fastq.gz"), b"x").unwrap();
        let report = analyze_paths(
            &["S1_R1.fastq.gz".into(), "S1_R2.fastq.gz".into()],
            dir.path(),
        )
        .unwrap();
        assert_eq!(report.data_level, 3);
        let count = report
            .findings
            .iter()
            .find(|f| f.field == "files_count")
            .expect("files_count");
        assert_eq!(count.value, serde_json::json!(2));
        assert_eq!(count.evidence, "Scanned 2 files");
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.field == "paired_end" && f.value == serde_json::json!(true)),
            "real paired names must be detected: {:?}",
            report.findings
        );
        let size = report
            .findings
            .iter()
            .find(|f| f.field == "total_size")
            .expect("total_size");
        assert_eq!(size.value, serde_json::json!(3), "real byte counts only");
    }

    #[test]
    fn test_analyze_paths_counts_sample_groups_by_stripped_stem() {
        // Round-2 D1: sample_name used to keep the whole file name, so a
        // sample with two file types counted as two groups.
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for name in ["s1.fastq.gz", "s1.bam", "s2.fastq.gz", "s3.fastq.gz"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
            paths.push(name.to_string());
        }
        let report = analyze_paths(&paths, dir.path()).unwrap();
        let groups = report
            .findings
            .iter()
            .find(|f| f.field == "sample_groups")
            .expect("sample_groups finding");
        assert_eq!(
            groups.value,
            serde_json::json!(3),
            "s1.fastq.gz and s1.bam share one stem: {:?}",
            report.findings
        );
    }

    #[test]
    fn test_analyze_description_pe() {
        let report = analyze_description("RNA-seq paired-end 150bp hg38 3x replicates");
        assert!(report.findings.iter().any(|f| f.field == "read_type"));
        assert!(report.findings.iter().any(|f| f.field == "genome"));
        let reps = report.findings.iter().find(|f| f.field == "replicates");
        assert!(reps.is_some(), "should detect replicates");
    }

    #[test]
    fn test_analyze_description_empty() {
        let report = analyze_description("just some text");
        assert!(!report.warnings.is_empty());
    }

    #[test]
    fn test_analyze_description_genome() {
        let report = analyze_description("WGS mm10 2x150bp");
        let genome = report.findings.iter().find(|f| f.field == "genome");
        assert!(genome.is_some());
        assert_eq!(genome.unwrap().value.as_str().unwrap(), "mm10");
    }
}
