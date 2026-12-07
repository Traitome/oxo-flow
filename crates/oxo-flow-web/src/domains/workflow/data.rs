//! Data discovery service — deterministic file format detection
//! and reference genome component discovery.
//!
//! Zero AI. 100% deterministic via extension matching and path traversal.

use crate::domains::observability::types::*;
use std::path::PathBuf;

/// Known bioinformatics file formats and their extensions.
static FORMAT_MAP: &[(&str, &str)] = &[
    (".fastq.gz", "FASTQ (gzipped)"),
    (".fq.gz", "FASTQ (gzipped)"),
    (".fastq", "FASTQ"),
    (".fq", "FASTQ"),
    (".bam", "BAM"),
    (".cram", "CRAM"),
    (".vcf.gz", "VCF (gzipped)"),
    (".vcf", "VCF"),
    (".bcf", "BCF"),
    (".bed", "BED"),
    (".gff", "GFF"),
    (".gtf", "GTF"),
    (".sam", "SAM"),
    (".bw", "BigWig"),
    (".bigwig", "BigWig"),
    (".tsv", "TSV"),
    (".csv", "CSV"),
    (".txt", "Text"),
];

/// The format label for extensions outside [`FORMAT_MAP`].
const UNKNOWN_FORMAT: &str = "unknown";

/// Directory recursion depth below a provided directory when the request
/// omits `max_depth`: the directory's own files plus two levels of
/// subdirectories. `max_depth = 0` scans only the directory's direct files.
pub const DEFAULT_DATA_SCAN_DEPTH: usize = 2;

/// Upper bound on one scan's file list. Exceeding it is an error, never a
/// silent truncation — a truncated list would misrepresent the data set.
const MAX_SCANNED_FILES: usize = 10_000;

/// One resolved file from the scanner.
struct ScannedFile {
    /// Client-facing path text: the client-supplied pattern for a directly
    /// named file, or the workspace-relative path for an entry discovered
    /// through a glob or a directory walk. Never the resolved server root.
    display: String,
    /// Real filesystem path, used for metadata and de-duplication only.
    fs_path: PathBuf,
    size: u64,
}

/// Whether a client path contains glob syntax. The workspace path gate has
/// already rejected `..`/absolute forms; `glob` then expands only inside
/// the scoped root.
fn has_glob_meta(pattern: &str) -> bool {
    pattern.contains(['*', '?', '['])
}

/// Resolve one client path against the scope, rejecting the same hostile
/// forms every other data endpoint rejects (#521). A directory may be
/// given with a trailing slash (`data/`).
fn resolve_pattern(pattern: &str, scope: Option<&std::path::Path>) -> Result<PathBuf, String> {
    let trimmed = pattern.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(format!(
            "data path '{pattern}' does not name a file or directory"
        ));
    }
    match scope {
        Some(root) => {
            crate::workspace::check_relative_path(trimmed)
                .map_err(|e| format!("invalid data path '{pattern}': {e}"))?;
            Ok(root.join(trimmed))
        }
        None => Ok(PathBuf::from(trimmed)),
    }
}

/// Client-facing path for an entry discovered by expansion: workspace
/// relative when scoped (never the server root), the path text otherwise.
fn display_path(path: &std::path::Path, scope: Option<&std::path::Path>) -> String {
    if let Some(root) = scope
        && let Ok(rel) = path.strip_prefix(root)
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    path.to_string_lossy().to_string()
}

/// Walk `dir` collecting regular files, descending at most `depth` levels
/// into subdirectories. Symlinks are skipped: a link planted in the tenant
/// workspace must not turn directory recursion into an arbitrary
/// server-path walk (the same rule the results browser applies).
fn walk_directory(
    dir: &std::path::Path,
    depth: usize,
    scope: Option<&std::path::Path>,
    out: &mut Vec<ScannedFile>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read directory '{}': {e}", dir.display()))?;
    let mut entries: Vec<std::fs::DirEntry> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue; // raced away between read_dir and stat
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth > 0 {
                walk_directory(&path, depth - 1, scope, out)?;
            }
        } else if meta.is_file() {
            out.push(ScannedFile {
                display: display_path(&path, scope),
                fs_path: path,
                size: meta.len(),
            });
            if out.len() > MAX_SCANNED_FILES {
                return Err(format!(
                    "data scan found more than {MAX_SCANNED_FILES} files — narrow the \
                     paths or lower max_depth"
                ));
            }
        }
    }
    Ok(())
}

/// Scan one client pattern into `out`: an explicit file, a directory
/// (recursed to `depth`), or a glob (expanded, with matching directories
/// recursed the same way). A pattern that resolves to nothing is a client
/// error — the endpoint never fabricates a file row from pattern text
/// (audit F4).
fn scan_pattern(
    pattern: &str,
    depth: usize,
    scope: Option<&std::path::Path>,
    out: &mut Vec<ScannedFile>,
) -> Result<(), String> {
    let resolved = resolve_pattern(pattern, scope)?;
    if has_glob_meta(pattern) {
        // The scope ROOT is a literal path even when it contains glob
        // metacharacters (`/tmp/run[1]`); only the client's pattern may be a
        // glob. Escape the root half.
        let pattern_text = match scope {
            Some(root) => format!(
                "{}/{}",
                glob::Pattern::escape(&root.to_string_lossy()),
                pattern.trim_end_matches('/')
            ),
            None => resolved.to_string_lossy().to_string(),
        };
        let matches = glob::glob(&pattern_text)
            .map_err(|e| format!("invalid data path pattern '{pattern}': {e}"))?;
        let mut matched_any = false;
        for entry in matches {
            let path = entry.map_err(|e| format!("cannot expand pattern '{pattern}': {e}"))?;
            matched_any = true;
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                walk_directory(&path, depth, scope, out)?;
            } else if meta.is_file() {
                out.push(ScannedFile {
                    display: display_path(&path, scope),
                    fs_path: path,
                    size: meta.len(),
                });
            }
            if out.len() > MAX_SCANNED_FILES {
                return Err(format!(
                    "data scan found more than {MAX_SCANNED_FILES} files — narrow the \
                     paths or lower max_depth"
                ));
            }
        }
        if !matched_any {
            return Err(format!(
                "data path pattern '{pattern}' matched no files — check the path and \
                 glob syntax"
            ));
        }
        return Ok(());
    }

    let meta = std::fs::metadata(&resolved)
        .map_err(|e| format!("data path '{pattern}' is not accessible: {e}"))?;
    if meta.is_dir() {
        walk_directory(&resolved, depth, scope, out)?;
    } else if meta.is_file() {
        out.push(ScannedFile {
            // A directly named file echoes the client's own text, matching
            // the previous contract (and never leaking the scope root).
            display: pattern.to_string(),
            fs_path: resolved,
            size: meta.len(),
        });
    } else {
        return Err(format!(
            "data path '{pattern}' is not a regular file or directory"
        ));
    }
    Ok(())
}
/// Analyze data paths: expand globs, walk directories to `max_depth`, and
/// derive format/paired-end/sample facts from the REAL files (audit F4).
///
/// Detects formats via extension matching, identifies paired-end naming
/// patterns, and suggests an appropriate workflow template.
///
/// `scope` (#521): every pattern must be relative (no `..`) and is probed at
/// `scope/<pattern>` — the client cannot use this endpoint to stat arbitrary
/// server paths, and a path whose canonical target escapes the scope is
/// rejected. Responses echo the client-supplied text for a directly named
/// file and workspace-relative paths for expanded entries, never the
/// resolved server root.
pub fn analyze_files(
    paths: &[String],
    max_depth: Option<usize>,
    scope: Option<&std::path::Path>,
) -> Result<DataAnalysisResponse, String> {
    let depth = max_depth.unwrap_or(DEFAULT_DATA_SCAN_DEPTH);
    let mut scanned: Vec<ScannedFile> = Vec::new();
    for pattern in paths {
        scan_pattern(pattern, depth, scope, &mut scanned)?;
    }

    // #521: the probe must stay inside the workspace even through symlinks.
    // Directory walks skip links, but a glob's `**` traversal and an
    // explicitly named link can still resolve outside; canonical
    // containment turns both into a structured error instead of an
    // enumeration/existence oracle over arbitrary server paths.
    let canonical_root = match scope {
        Some(root) => Some(
            std::fs::canonicalize(root)
                .map_err(|e| format!("workspace root is not accessible: {e}"))?,
        ),
        None => None,
    };
    if let Some(root) = &canonical_root {
        for file in &scanned {
            let resolved = std::fs::canonicalize(&file.fs_path)
                .map_err(|e| format!("data path '{}' is not accessible: {e}", file.display))?;
            if !resolved.starts_with(root) {
                return Err(format!(
                    "data path '{}' resolves outside the workspace — symlinks that escape \
                     the workspace are not followed",
                    file.display
                ));
            }
        }
    }

    // One file reached through two patterns (e.g. an explicit path plus a
    // glob) is listed once.
    let mut seen = std::collections::HashSet::new();
    scanned.retain(|file| seen.insert(file.fs_path.clone()));

    // Stable, order-independent format list (persisted/compared output
    // must not inherit hash iteration order).
    let mut formats = std::collections::BTreeSet::new();
    let mut files = Vec::with_capacity(scanned.len());
    for file in scanned {
        let filename = file
            .fs_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        // Format detection reads the REAL file's name — never the pattern
        // text the client sent (audit F4: `data/*.fastq.gz` used to be
        // reported as one FASTQ file of size 0).
        let (format_name, confidence) = detect_format(filename);
        formats.insert(format_name.to_string());
        files.push(FileInfo {
            path: file.display,
            size: file.size,
            format: format_name.to_string(),
            format_confidence: confidence,
            paired_with: None,
            sample_name: sample_name_from_filename(filename),
        });
    }

    let files = pair_files(files);

    // Derived from the same naming vocabulary as pairing (AGENTS.md: don't
    // mirror semantics — share them). Format/companion checks are pairing's
    // job; this flag only answers "do these names use a paired-end convention".
    let paired_end = files.iter().any(|f| mate_path(&f.path).is_some());

    let total_size: u64 = files.iter().map(|f| f.size).sum();

    let suggested = if formats.iter().any(|f| f.contains("FASTQ")) {
        Some(WorkflowSuggestion {
            template: if paired_end {
                "rnaseq-pe".into()
            } else {
                "qc".into()
            },
            confidence: if paired_end { 0.85 } else { 0.6 },
            reason: format!(
                "Detected FASTQ files{}",
                if paired_end {
                    " with paired-end naming"
                } else {
                    ""
                }
            ),
        })
    } else if formats.contains("BAM") {
        Some(WorkflowSuggestion {
            template: "variant-calling".into(),
            confidence: 0.7,
            reason: "BAM files detected".into(),
        })
    } else {
        None
    };

    Ok(DataAnalysisResponse {
        files,
        summary: DataSummary {
            total_size,
            formats_detected: formats.into_iter().collect(),
            paired_end_detected: paired_end,
            strand_specific: None,
        },
        suggested_workflow: suggested,
    })
}

/// Paired-end naming markers: `(marker, mate marker)`. Shared by mate
/// resolution and sample-name inference so the two cannot drift.
const PAIR_MARKERS: [(&str, &str); 4] = [
    ("_R1", "_R2"),
    ("_R2", "_R1"),
    ("_1.", "_2."),
    ("_2.", "_1."),
];

/// The first paired-end marker in `file_name` (and its position), under
/// the documented naming rules: `_R1`/`_R2` (a following suffix such as
/// `_001` is preserved; a digit immediately after the marker means the
/// token is not an R1/R2 marker — `_R10` is not `_R1`) or `_1.`/`_2.`
/// anywhere in the name.
fn pair_marker(file_name: &str) -> Option<(usize, &'static str, &'static str)> {
    PAIR_MARKERS.into_iter().find_map(|(marker, mate)| {
        let index = file_name.rfind(marker)?;
        if marker.starts_with("_R") {
            let next = file_name[index + marker.len()..].chars().next();
            if !next.is_none_or(|c| !c.is_ascii_digit()) {
                return None;
            }
        }
        Some((index, marker, mate))
    })
}

/// Return the expected mate path for a recognised paired-end naming
/// convention **in the file name**. Directory components are never
/// interpreted.
fn mate_path(path: &str) -> Option<String> {
    let file_name = std::path::Path::new(path).file_name()?.to_str()?;
    let (index, marker, mate) = pair_marker(file_name)?;
    let mate_name = format!(
        "{}{mate}{}",
        &file_name[..index],
        &file_name[index + marker.len()..]
    );
    // `strip_suffix` rather than byte arithmetic: `Path::file_name()` ignores
    // trailing separators, so a path ending in `/` or `\` would otherwise
    // slice at a non-boundary (and panic on multi-byte names). Such a path is
    // malformed for a file input; no mate is the safe answer.
    let prefix = path.strip_suffix(file_name)?;
    Some(format!("{prefix}{mate_name}"))
}

/// Map a real file name to its format label + confidence via the shared
/// extension table.
fn detect_format(filename: &str) -> (&'static str, f64) {
    FORMAT_MAP
        .iter()
        .find(|(ext, _)| filename.ends_with(ext))
        .map(|(_, name)| (*name, 0.95))
        .unwrap_or((UNKNOWN_FORMAT, 0.0))
}

/// Infer a sample name from a real file name: the prefix before a
/// paired-end marker (`S1_R1.fastq.gz` → `S1`), or the extension-stripped
/// stem when no marker is present. A sample name containing underscores
/// keeps them; the old first-underscore split truncated `tumor_a_R1` to
/// `tumor`.
fn sample_name_from_filename(filename: &str) -> Option<String> {
    let sample = match pair_marker(filename) {
        Some((index, _, _)) => &filename[..index],
        None => {
            let (extension, _) = detect_format(filename);
            filename.strip_suffix(extension).unwrap_or(filename)
        }
    };
    (!sample.is_empty()).then(|| sample.to_string())
}

/// Fill `FileInfo::paired_with` for mates present in the same request.
///
/// A mate is recorded only when its path is one of the analysed inputs, its
/// detected format matches and is not `unknown` (a `_R1.fastq.gz` is not
/// paired with a `_R2.bam`), and the claim is mutual — the mate must resolve
/// back to this file. The recorded value is the client-supplied path text,
/// matching `FileInfo::path`.
fn pair_files(files: Vec<FileInfo>) -> Vec<FileInfo> {
    let mates: Vec<Option<String>> = {
        let present: std::collections::HashMap<&str, &str> = files
            .iter()
            .map(|file| (file.path.as_str(), file.format.as_str()))
            .collect();
        files
            .iter()
            .map(|file| {
                if file.format == UNKNOWN_FORMAT {
                    return None;
                }
                let mate = mate_path(&file.path)?;
                let mate_format = present.get(mate.as_str())?;
                if *mate_format != file.format.as_str() {
                    return None;
                }
                // Asymmetric names (`a_R1_R2.fastq.gz`) can propose a mate
                // that does not claim us back; never publish such a pairing.
                (mate_path(&mate).as_deref() == Some(file.path.as_str())).then_some(mate)
            })
            .collect()
    };
    files
        .into_iter()
        .zip(mates)
        .map(|(file, paired_with)| FileInfo {
            paired_with,
            ..file
        })
        .collect()
}

/// Discover reference genome components for a given genome build.
///
/// Searches common reference directories and reports which components
/// are available and which are missing.
pub fn discover_reference(
    genome: &str,
    components: &[String],
) -> Result<ReferenceResponse, String> {
    let search_dirs = [
        format!("/data/references/{genome}"),
        format!("/reference/{genome}"),
        format!("./reference/{genome}"),
    ];

    let mut found = Vec::new();
    let mut missing = Vec::new();
    let mut download_cmds = Vec::new();

    for comp in components {
        let basename = match comp.as_str() {
            "fasta" => format!("{genome}.fa"),
            "gtf" => format!("{genome}.gtf"),
            "star_index" => format!("{genome}_star_index"),
            "bowtie2_index" => format!("{genome}_bowtie2_index"),
            "bwa_index" => format!("{genome}_bwa_index"),
            other => other.to_string(),
        };

        let exists = search_dirs
            .iter()
            .any(|dir| std::path::Path::new(&format!("{dir}/{basename}")).exists());

        if exists {
            found.push(comp.clone());
        } else {
            missing.push(comp.clone());
            match comp.as_str() {
                "fasta" => download_cmds.push(format!(
                    "wget ftp://ftp.ensembl.org/pub/release-110/fasta/homo_sapiens/dna/Homo_sapiens.{genome}.dna.primary_assembly.fa.gz"
                )),
                "gtf" => download_cmds.push(format!(
                    "wget ftp://ftp.ensembl.org/pub/release-110/gtf/homo_sapiens/Homo_sapiens.{genome}.110.gtf.gz"
                )),
                _ => {}
            }
        }
    }

    Ok(ReferenceResponse {
        found,
        missing,
        download_commands: download_cmds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Create a temp directory containing the named files (parents made as
    /// needed), each with one byte of content. Scanner fixtures must be
    /// REAL files: the scanner fails closed on nonexistent paths.
    fn fixture(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in files {
            let path = dir.path().join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, b"x").unwrap();
        }
        dir
    }

    fn path_in(dir: &tempfile::TempDir, name: &str) -> String {
        dir.path().join(name).to_string_lossy().to_string()
    }

    #[test]
    fn test_unknown_format() {
        let dir = fixture(&["foo.xyz"]);
        let result = analyze_files(&[path_in(&dir, "foo.xyz")], None, None).unwrap();
        assert_eq!(result.files[0].format, "unknown");
        assert_eq!(result.files[0].format_confidence, 0.0);
    }

    #[test]
    fn test_fastq_gz_detection() {
        let dir = fixture(&["sample_R1.fastq.gz"]);
        let result = analyze_files(&[path_in(&dir, "sample_R1.fastq.gz")], None, None).unwrap();
        assert!(result.files[0].format.contains("FASTQ"));
        assert!(result.files[0].format_confidence > 0.9);
        assert!(result.summary.paired_end_detected);
    }

    #[test]
    fn paired_with_links_r1_r2_mates() {
        let dir = fixture(&["s1_R1.fastq.gz", "s1_R2.fastq.gz"]);
        let r1 = path_in(&dir, "s1_R1.fastq.gz");
        let r2 = path_in(&dir, "s1_R2.fastq.gz");
        let result = analyze_files(&[r1.clone(), r2.clone()], None, None).unwrap();
        assert_eq!(result.files[0].paired_with.as_deref(), Some(r2.as_str()));
        assert_eq!(result.files[1].paired_with.as_deref(), Some(r1.as_str()));
    }

    #[test]
    fn paired_with_links_underscore_one_two_mates() {
        let dir = fixture(&["s1_1.fastq.gz", "s1_2.fastq.gz"]);
        let r1 = path_in(&dir, "s1_1.fastq.gz");
        let r2 = path_in(&dir, "s1_2.fastq.gz");
        let result = analyze_files(&[r1.clone(), r2.clone()], None, None).unwrap();
        assert_eq!(result.files[0].paired_with.as_deref(), Some(r2.as_str()));
        assert_eq!(result.files[1].paired_with.as_deref(), Some(r1.as_str()));
    }

    #[test]
    fn unpaired_r1_records_no_mate() {
        let dir = fixture(&["s1_R1.fastq.gz"]);
        let result = analyze_files(&[path_in(&dir, "s1_R1.fastq.gz")], None, None).unwrap();
        assert_eq!(result.files[0].paired_with, None);
    }

    #[test]
    fn paired_with_requires_the_same_detected_format() {
        let dir = fixture(&["s1_R1.fastq.gz", "s1_R2.bam"]);
        let result = analyze_files(
            &[path_in(&dir, "s1_R1.fastq.gz"), path_in(&dir, "s1_R2.bam")],
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.files[0].paired_with, None);
        assert_eq!(result.files[1].paired_with, None);
    }

    #[test]
    fn r10_names_are_not_r1_r2_mates() {
        let dir = fixture(&["sample_R10.fastq.gz", "sample_R20.fastq.gz"]);
        let result = analyze_files(
            &[
                path_in(&dir, "sample_R10.fastq.gz"),
                path_in(&dir, "sample_R20.fastq.gz"),
            ],
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.files[0].paired_with, None);
        assert_eq!(result.files[1].paired_with, None);
    }

    #[test]
    fn r1_suffix_is_preserved_in_the_mate() {
        let dir = fixture(&["s1_R1_001.fastq.gz", "s1_R2_001.fastq.gz"]);
        let r1 = path_in(&dir, "s1_R1_001.fastq.gz");
        let r2 = path_in(&dir, "s1_R2_001.fastq.gz");
        let result = analyze_files(&[r1.clone(), r2.clone()], None, None).unwrap();
        assert_eq!(result.files[0].paired_with.as_deref(), Some(r2.as_str()));
        assert_eq!(result.files[1].paired_with.as_deref(), Some(r1.as_str()));
    }

    #[test]
    fn directory_markers_are_not_pairing_markers() {
        let dir = fixture(&["old_R1/reads.fastq.gz", "old_R2/reads.fastq.gz"]);
        let result = analyze_files(
            &[
                path_in(&dir, "old_R1/reads.fastq.gz"),
                path_in(&dir, "old_R2/reads.fastq.gz"),
            ],
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.files[0].paired_with, None);
        assert_eq!(result.files[1].paired_with, None);
        assert!(!result.summary.paired_end_detected);
    }

    #[test]
    fn asymmetric_pair_names_are_not_published() {
        // `a_R1_R2` proposes `a_R2_R2`, which does not claim it back.
        let dir = fixture(&["a_R1_R2.fastq.gz", "a_R2_R2.fastq.gz"]);
        let result = analyze_files(
            &[
                path_in(&dir, "a_R1_R2.fastq.gz"),
                path_in(&dir, "a_R2_R2.fastq.gz"),
            ],
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.files[0].paired_with, None);
        assert_eq!(result.files[1].paired_with, None);
    }

    #[test]
    fn unknown_formats_are_not_paired() {
        let dir = fixture(&["s_R1.xyz", "s_R2.xyz"]);
        let result = analyze_files(
            &[path_in(&dir, "s_R1.xyz"), path_in(&dir, "s_R2.xyz")],
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.files[0].paired_with, None);
        assert_eq!(result.files[1].paired_with, None);
        assert!(
            result.summary.paired_end_detected,
            "the naming convention is still reported even when the format is unknown"
        );
    }

    #[test]
    fn underscore_one_two_marker_anywhere_in_the_file_name_pairs() {
        let dir = fixture(&["s_1.trimmed.fastq.gz", "s_2.trimmed.fastq.gz"]);
        let r1 = path_in(&dir, "s_1.trimmed.fastq.gz");
        let r2 = path_in(&dir, "s_2.trimmed.fastq.gz");
        let result = analyze_files(&[r1.clone(), r2.clone()], None, None).unwrap();
        assert_eq!(result.files[0].paired_with.as_deref(), Some(r2.as_str()));
        assert_eq!(result.files[1].paired_with.as_deref(), Some(r1.as_str()));
    }

    #[test]
    fn sample_name_keeps_internal_underscores() {
        let dir = fixture(&["tumor_a_R1.fastq.gz", "tumor_a_R2.fastq.gz"]);
        let result = analyze_files(
            &[
                path_in(&dir, "tumor_a_R1.fastq.gz"),
                path_in(&dir, "tumor_a_R2.fastq.gz"),
            ],
            None,
            None,
        )
        .unwrap();
        assert_eq!(result.files[0].sample_name.as_deref(), Some("tumor_a"));
        assert_eq!(result.files[1].sample_name.as_deref(), Some("tumor_a"));
    }

    #[test]
    fn scoped_mode_echoes_only_the_client_mate_path() {
        let dir = fixture(&["s_R1.fastq.gz", "s_R2.fastq.gz"]);
        let result = analyze_files(
            &["s_R1.fastq.gz".into(), "s_R2.fastq.gz".into()],
            None,
            Some(dir.path()),
        )
        .unwrap();
        let mate = result.files[0].paired_with.as_deref().unwrap();
        assert_eq!(mate, "s_R2.fastq.gz");
        assert!(
            !mate.contains(dir.path().to_str().unwrap()),
            "the mate must stay client-relative, never a server path"
        );
    }

    #[test]
    fn trailing_separator_is_trimmed_not_panicking() {
        // A directory may be given as `data/`; the scanner trims the
        // separator and scans it. Path arithmetic must never slice a
        // multi-byte name at a non-boundary.
        let dir = fixture(&["数据/sample_R1.fastq.gz"]);
        let pattern = format!("{}/", path_in(&dir, "数据/sample_R1.fastq.gz"));
        let result = analyze_files(&[pattern], None, None).unwrap();
        assert_eq!(result.files.len(), 1);
    }

    #[test]
    fn scoped_analyze_rejects_escape_paths() {
        // #521: with a scope, absolute paths and `..` are refused — the
        // size probe must not become an arbitrary-path oracle.
        let dir = fixture(&["sample_R1.fastq.gz"]);
        let scope = dir.path();

        let result = analyze_files(&["sample_R1.fastq.gz".into()], None, Some(scope)).unwrap();
        assert!(result.files[0].size > 0, "in-scope probe sees the file");
        assert_eq!(
            result.files[0].path, "sample_R1.fastq.gz",
            "response echoes the client path"
        );

        for bad in ["/etc/passwd", "../escape.fastq", "sub/../../../etc/passwd"] {
            let err = analyze_files(&[bad.to_string()], None, Some(scope)).unwrap_err();
            assert!(err.contains("invalid data path"), "{bad}: {err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn scoped_analyze_rejects_a_symlink_that_escapes_the_workspace() {
        // A link planted in the workspace must not widen the probe to an
        // arbitrary server path (#521).
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("leak.txt")).unwrap();
        let err = analyze_files(&["leak.txt".into()], None, Some(dir.path())).unwrap_err();
        assert!(err.contains("resolves outside the workspace"), "{err}");
    }

    #[test]
    fn globs_expand_to_real_files() {
        // Audit F4: `*.fastq.gz` used to come back as ONE fake file row
        // (size 0, format guessed from the pattern text).
        let dir = fixture(&[
            "data/S1_R1.fastq.gz",
            "data/S1_R2.fastq.gz",
            "data/S2_R1.fastq.gz",
        ]);
        let scope = dir.path();
        let result = analyze_files(&["data/*.fastq.gz".into()], None, Some(scope)).unwrap();
        let mut paths: Vec<&str> = result.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "data/S1_R1.fastq.gz",
                "data/S1_R2.fastq.gz",
                "data/S2_R1.fastq.gz"
            ]
        );
        assert!(
            result.files.iter().all(|f| f.size == 1),
            "real file sizes: {:?}",
            result.files
        );
        // Pairing is inferred from the real names: S1_R1 ↔ S1_R2.
        let s1 = result
            .files
            .iter()
            .find(|f| f.path.ends_with("S1_R1.fastq.gz"))
            .unwrap();
        assert_eq!(s1.paired_with.as_deref(), Some("data/S1_R2.fastq.gz"));
    }

    #[test]
    fn a_scope_root_with_glob_metacharacters_is_not_a_glob() {
        // The root is a literal path; only the client's pattern may use
        // glob syntax. `/tmp/w[1]` used to be parsed as a character class.
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("w[1]");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("S1_R1.fastq.gz"), b"x").unwrap();
        let result = analyze_files(&["*.fastq.gz".into()], None, Some(&root)).unwrap();
        assert_eq!(result.files.len(), 1, "{:?}", result.files);
        assert_eq!(result.files[0].path, "S1_R1.fastq.gz");
    }

    #[test]
    fn directories_recurse_up_to_max_depth() {
        // Audit F4: a directory was treated as one file (its inode size).
        let dir = fixture(&["data/a.txt", "data/sub/b.txt", "data/sub/deep/c.txt"]);
        let scope = dir.path();

        let depth0 = analyze_files(&["data".into()], Some(0), Some(scope)).unwrap();
        assert_eq!(
            depth0
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["data/a.txt"],
            "max_depth 0 scans only the directory's direct files"
        );

        let depth1 = analyze_files(&["data".into()], Some(1), Some(scope)).unwrap();
        let mut one: Vec<&str> = depth1.files.iter().map(|f| f.path.as_str()).collect();
        one.sort();
        assert_eq!(one, vec!["data/a.txt", "data/sub/b.txt"]);

        let default = analyze_files(&["data".into()], None, Some(scope)).unwrap();
        assert_eq!(
            default.files.len(),
            3,
            "the default depth reaches two levels: {:?}",
            default.files
        );
    }

    #[test]
    fn nonexistent_paths_and_empty_globs_fail_closed() {
        // Audit F4: no fabricated row for a path that does not exist.
        let dir = fixture(&["data/a.txt"]);
        let scope = dir.path();
        let missing = analyze_files(&["nope.fastq.gz".into()], None, Some(scope)).unwrap_err();
        assert!(missing.contains("nope.fastq.gz"), "{missing}");
        assert!(missing.contains("not accessible"), "{missing}");
        let empty_glob = analyze_files(&["data/*.bam".into()], None, Some(scope)).unwrap_err();
        assert!(empty_glob.contains("matched no files"), "{empty_glob}");
        let empty_dir = analyze_files(&["empty".into()], None, Some(scope));
        assert!(empty_dir.is_err(), "a nonexistent dir must fail closed");
    }

    #[test]
    fn test_reference_discovery() {
        let result =
            discover_reference("hg38", &["fasta".into(), "gtf".into(), "star_index".into()])
                .unwrap();
        // Most components will be missing in CI, but the function should not error
        assert_eq!(result.found.len() + result.missing.len(), 3);
    }
}
