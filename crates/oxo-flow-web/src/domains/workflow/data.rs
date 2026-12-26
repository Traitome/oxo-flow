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

/// Upper bound on directories VISITED by one scan. The file cap bounds the
/// result; this bounds the work, so a tree of empty directories cannot make
/// the scan arbitrarily slow before any file is pushed (round-4 Q3).
const MAX_SCANNED_DIRS: usize = 10_000;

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
/// already rejected `..`/absolute forms.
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

/// The 400 message for a client path that is, or runs through, a symlink.
///
/// The message names the CLIENT's path text only — never the link target,
/// which may live outside the workspace and must not be disclosed.
fn symlink_error(display: &str) -> String {
    format!(
        "data path '{display}' is a symlink or runs through one — the scanner never \
         follows symlinks; stage the target inside the workspace"
    )
}

/// Reject a symlink on any component of `relative` below `root`, using
/// `lstat` only: the link target is never touched or named.
///
/// The scope root itself is deliberately not checked — a deployment may
/// legitimately point the workspace at a symlinked volume.
fn reject_symlink_components(
    root: &std::path::Path,
    relative: &std::path::Path,
    display: &str,
) -> Result<(), String> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        if let std::path::Component::Normal(part) = component {
            current.push(part);
            if let Ok(meta) = std::fs::symlink_metadata(&current)
                && meta.file_type().is_symlink()
            {
                return Err(symlink_error(display));
            }
        }
    }
    Ok(())
}

/// The shared "too many files" error. Enforced at every UNIQUE push —
/// including explicitly named files, so a long path list cannot bypass the
/// cap that the directory walk and glob expansion apply (audit rounds 2-3).
fn too_many_files() -> String {
    format!(
        "data scan found more than {MAX_SCANNED_FILES} files — narrow the paths or \
         lower max_depth"
    )
}

/// The shared "too many directories" error: the work bound, enforced for
/// glob expansion and directory walks alike.
fn too_many_directories() -> String {
    format!(
        "data scan visited more than {MAX_SCANNED_DIRS} directories — narrow the paths or \
         lower max_depth"
    )
}

/// Dedupe and cap state for one `analyze_files` request.
///
/// The cap counts UNIQUE files: the same file reached through several
/// patterns, or a directory reached through several `**` matches, must not
/// be pushed (and counted) twice — otherwise a 4 000-file tree can report
/// "more than 10 000 files" (round-3 R2). Walks and file pushes share this
/// state so dedupe happens before the cap, not as a later post-pass.
#[derive(Default)]
struct ScanAccumulator {
    files: Vec<ScannedFile>,
    seen_files: std::collections::HashSet<PathBuf>,
    /// Directory → the largest depth budget it has already been walked
    /// with. A directory re-offered with a budget no larger than that adds
    /// nothing; one re-offered DEEPER (an explicit nested path after its
    /// ancestor was walked) must still be walked to reach files the
    /// ancestor's budget never reached.
    walked_dirs: std::collections::HashMap<PathBuf, usize>,
    /// Unique directories read during this request (glob expansion or
    /// walk), checked against [`MAX_SCANNED_DIRS`].
    seen_dirs: std::collections::HashSet<PathBuf>,
}

impl ScanAccumulator {
    /// Record one scanned file unless it was already reached, enforcing
    /// [`MAX_SCANNED_FILES`] on the unique count.
    fn push_file(&mut self, file: ScannedFile) -> Result<(), String> {
        if !self.seen_files.insert(file.fs_path.clone()) {
            return Ok(());
        }
        self.files.push(file);
        if self.files.len() > MAX_SCANNED_FILES {
            return Err(too_many_files());
        }
        Ok(())
    }

    /// Record one directory read and enforce [`MAX_SCANNED_DIRS`]. Unique
    /// paths only: re-reading a directory already counted (a `**` match
    /// plus a walk, or overlapping patterns) is not new work.
    fn note_dir(&mut self, dir: &std::path::Path) -> Result<(), String> {
        if self.seen_dirs.insert(dir.to_path_buf()) && self.seen_dirs.len() > MAX_SCANNED_DIRS {
            return Err(too_many_directories());
        }
        Ok(())
    }
}

/// Walk `dir` collecting regular files, descending at most `depth` levels
/// into subdirectories. Symlinks are skipped (never followed): a link
/// planted in the tenant workspace cannot turn directory recursion into an
/// arbitrary server-path walk.
fn walk_directory(
    dir: &std::path::Path,
    depth: usize,
    scope: Option<&std::path::Path>,
    scan: &mut ScanAccumulator,
) -> Result<(), String> {
    // A `**` expansion matches every level of a tree, so the same directory
    // (and its nested ones) can be offered more than once per request. Skip
    // a directory only when an earlier walk already covered it with AT
    // LEAST this depth budget: a deeper re-offer must run, or files below
    // the ancestor walk's cutoff would be lost (round-3 R2). Files are
    // deduped separately, so re-walking the covered upper levels cannot
    // inflate the cap.
    match scan.walked_dirs.get(dir) {
        Some(&walked_depth) if walked_depth >= depth => return Ok(()),
        _ => {
            scan.walked_dirs.insert(dir.to_path_buf(), depth);
        }
    }
    scan.note_dir(dir)?;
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
                walk_directory(&path, depth - 1, scope, scan)?;
            }
        } else if meta.is_file() {
            scan.push_file(ScannedFile {
                display: display_path(&path, scope),
                fs_path: path,
                size: meta.len(),
            })?;
        }
    }
    Ok(())
}

/// Expand a client glob WITHOUT following symlinks.
///
/// The `glob` crate's own expansion follows symlinked directories while
/// walking `*`/`**`, which would `read_dir` an outside tree before any
/// post-filter could stop it. This expander owns the traversal: every
/// directory entry is `lstat`ed and symlinks are skipped (a literal path
/// segment that is a symlink is refused outright), while
/// [`glob::Pattern`] still supplies the per-segment matching grammar.
fn expand_glob(
    pattern: &str,
    scope: Option<&std::path::Path>,
    scan: &mut ScanAccumulator,
) -> Result<Vec<PathBuf>, String> {
    let trimmed = pattern.trim_end_matches('/');
    let (base, components): (PathBuf, Vec<&str>) = match scope {
        Some(root) => (
            root.to_path_buf(),
            trimmed.split('/').filter(|part| !part.is_empty()).collect(),
        ),
        None if trimmed.starts_with('/') => (
            PathBuf::from("/"),
            trimmed[1..]
                .split('/')
                .filter(|part| !part.is_empty())
                .collect(),
        ),
        None => (
            PathBuf::from("."),
            trimmed.split('/').filter(|part| !part.is_empty()).collect(),
        ),
    };
    let mut matched = Vec::new();
    expand_glob_parts(&base, &components, pattern, &mut matched, scan)?;
    Ok(matched)
}

fn expand_glob_parts(
    dir: &std::path::Path,
    components: &[&str],
    original: &str,
    out: &mut Vec<PathBuf>,
    scan: &mut ScanAccumulator,
) -> Result<(), String> {
    let Some((head, rest)) = components.split_first() else {
        out.push(dir.to_path_buf());
        return Ok(());
    };
    if *head == "**" {
        // Zero directory levels: match the rest here.
        expand_glob_parts(dir, rest, original, out, scan)?;
        // One or more: every REAL subdirectory (never a symlink).
        scan.note_dir(dir)?;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(()); // an unreadable branch contributes no matches
        };
        let mut entries: Vec<std::fs::DirEntry> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() && !meta.file_type().is_symlink() {
                expand_glob_parts(&path, components, original, out, scan)?;
            }
        }
        return Ok(());
    }
    if !has_glob_meta(head) {
        // Literal segment: lstat and refuse a symlink outright (naming the
        // client pattern, never the target).
        let path = dir.join(head);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(symlink_error(original));
                }
                if rest.is_empty() {
                    out.push(path);
                } else if meta.is_dir() {
                    expand_glob_parts(&path, rest, original, out, scan)?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!("data path '{original}' is not accessible: {e}"));
            }
        }
        return Ok(());
    }
    let pattern = glob::Pattern::new(head)
        .map_err(|e| format!("invalid data path pattern '{original}': {e}"))?;
    scan.note_dir(dir)?;
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("data path '{original}' is not accessible: {e}"))?;
    let mut entries: Vec<std::fs::DirEntry> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue; // never follow a planted link
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !pattern.matches(&name) {
            continue;
        }
        if rest.is_empty() {
            out.push(path);
        } else if meta.is_dir() {
            expand_glob_parts(&path, rest, original, out, scan)?;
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
    scan: &mut ScanAccumulator,
) -> Result<(), String> {
    let resolved = resolve_pattern(pattern, scope)?;
    if has_glob_meta(pattern) {
        let mut matched_any = false;
        for path in expand_glob(pattern, scope, scan)? {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue; // raced away between expansion and stat
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            matched_any = true;
            if meta.is_dir() {
                walk_directory(&path, depth, scope, scan)?;
            } else if meta.is_file() {
                scan.push_file(ScannedFile {
                    display: display_path(&path, scope),
                    fs_path: path,
                    size: meta.len(),
                })?;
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

    // #521: refuse symlinks BEFORE any traversal. `lstat` every component
    // below the scope root so an explicitly named link (or a path through a
    // linked directory) is never walked, stat'ed, or named by its target.
    if let Some(root) = scope {
        reject_symlink_components(
            root,
            std::path::Path::new(pattern.trim_end_matches('/')),
            pattern,
        )?;
    }
    let meta = std::fs::symlink_metadata(&resolved)
        .map_err(|e| format!("data path '{pattern}' is not accessible: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(symlink_error(pattern));
    }
    if meta.is_dir() {
        walk_directory(&resolved, depth, scope, scan)?;
    } else if meta.is_file() {
        scan.push_file(ScannedFile {
            // A directly named file echoes the client's own text,
            // matching the previous contract (and never leaking the
            // scope root).
            display: pattern.to_string(),
            fs_path: resolved,
            size: meta.len(),
        })?;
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
    // One accumulator spans every pattern: files reached through two
    // patterns are deduped BEFORE the 10 000-file cap counts them, and a
    // `**` match list does not re-walk a directory already walked (R2).
    let mut scan = ScanAccumulator::default();
    for pattern in paths {
        scan_pattern(pattern, depth, scope, &mut scan)?;
    }

    // #521 second line of defence: the scanner already refuses symlinks
    // before traversal (explicit components and every directory entry), so
    // this canonical containment check only catches a link planted in the
    // race window between `lstat` and the walk/stat.
    let canonical_root = match scope {
        Some(root) => Some(
            std::fs::canonicalize(root)
                .map_err(|e| format!("workspace root is not accessible: {e}"))?,
        ),
        None => None,
    };
    if let Some(root) = &canonical_root {
        for file in &scan.files {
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
    // glob) is listed once; the accumulator already deduped before the cap.
    let scanned = scan.files;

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

/// The [`FORMAT_MAP`] entry `(extension, label)` matching a real file name.
///
/// The TABLE ORDER matters: the gzipped extensions (`.fastq.gz`, `.fq.gz`,
/// `.vcf.gz`) precede their plain forms, so the longest suffix wins.
fn matched_extension(filename: &str) -> Option<(&'static str, &'static str)> {
    FORMAT_MAP
        .iter()
        .copied()
        .find(|(extension, _)| filename.ends_with(extension))
}

/// Map a real file name to its format label + confidence via the shared
/// extension table.
fn detect_format(filename: &str) -> (&'static str, f64) {
    matched_extension(filename)
        .map(|(_, name)| (name, 0.95))
        .unwrap_or((UNKNOWN_FORMAT, 0.0))
}

/// Infer a sample name from a real file name: the prefix before a
/// paired-end marker (`S1_R1.fastq.gz` → `S1`), otherwise the name with its
/// RECOGNIZED [`FORMAT_MAP`] extension stripped (`solo.fastq.gz` → `solo`).
///
/// A sample name containing underscores keeps them; the old first-underscore
/// split truncated `tumor_a_R1` to `tumor`. A file whose extension is not in
/// the table returns `None` — there is no recognized suffix to strip, and
/// claiming a stem would be a format inference the scanner cannot make
/// (round-2 review D1: the old code stripped the format LABEL — `"FASTQ
/// (gzipped)"` — which never matched, leaving the full file name).
fn sample_name_from_filename(filename: &str) -> Option<String> {
    let sample = match pair_marker(filename) {
        Some((index, _, _)) => &filename[..index],
        None => match matched_extension(filename) {
            Some((extension, _)) => filename.strip_suffix(extension).unwrap_or(filename),
            None => return None,
        },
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

/// Component names `discover_reference` maps to fixed filename shapes
/// (`{genome}.fa`, `{genome}.gtf`, `{genome}_star_index`, ...).
const KNOWN_REFERENCE_COMPONENTS: &[&str] =
    &["fasta", "gtf", "star_index", "bowtie2_index", "bwa_index"];

/// True when `name` is a plain genome build name: non-empty, only ASCII
/// alphanumerics plus `.`, `_`, `-`, not `.` or `..`, and no `..` substring.
///
/// `discover_reference` interpolates the genome into host reference paths
/// (`/data/references/{genome}`, ...), so anything that could escape those
/// directories or resolve elsewhere (separators, `..`, whitespace, control
/// characters) is rejected before any path is probed.
fn is_plain_genome_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// True when `comp` is a safe reference component: a known component name,
/// or a legacy basename passthrough that starts with an ASCII alphanumeric
/// and contains only `[A-Za-z0-9._-]` with no `..` substring.
///
/// The legacy basename is joined onto each search directory verbatim, so it
/// must name one plain entry inside that directory — never a relative or
/// absolute path, and never a hidden file.
fn is_safe_reference_component(comp: &str) -> bool {
    if KNOWN_REFERENCE_COMPONENTS.contains(&comp) {
        return true;
    }
    let mut chars = comp.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && !comp.contains("..")
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Validate the client-supplied `genome` and `components` for reference
/// discovery before touching the filesystem.
fn validate_reference_inputs(genome: &str, components: &[String]) -> Result<(), String> {
    if !is_plain_genome_name(genome) {
        return Err(format!(
            "invalid genome '{genome}': expected a plain build name matching \
             [A-Za-z0-9._-]+ (no path separators, '..', or whitespace)"
        ));
    }
    for comp in components {
        if !is_safe_reference_component(comp) {
            return Err(format!(
                "invalid component '{comp}': expected a known name \
                 (fasta, gtf, star_index, bowtie2_index, bwa_index) or a plain \
                 basename matching [A-Za-z0-9][A-Za-z0-9._-]* (no path \
                 separators, '..', or leading '.')"
            ));
        }
    }
    Ok(())
}

/// Discover reference genome components for a given genome build.
///
/// Searches common reference directories and reports which components
/// are available and which are missing. Inputs are validated first: an
/// unsafe genome build name or component fails with an error before any
/// path is probed.
pub fn discover_reference(
    genome: &str,
    components: &[String],
) -> Result<ReferenceResponse, String> {
    validate_reference_inputs(genome, components)?;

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
            .any(|dir| std::path::Path::new(dir).join(&basename).exists());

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
    fn sample_name_strips_the_matched_extension() {
        // Round-2 D1: the old helper stripped detect_format()'s LABEL
        // ("FASTQ (gzipped)"), which never matched a file name, leaving
        // `solo.fastq.gz` as its own sample name.
        let dir = fixture(&[
            "solo.fastq.gz",
            "solo2.fq.gz",
            "solo3.bam",
            "notes.txt",
            "mystery.xyz",
            "mystery_R1.xyz",
            "S1_R1.fastq.gz",
            "S1_R2.fastq.gz",
        ]);
        let result = analyze_files(
            &[
                "solo.fastq.gz".into(),
                "solo2.fq.gz".into(),
                "solo3.bam".into(),
                "notes.txt".into(),
                "mystery.xyz".into(),
                "mystery_R1.xyz".into(),
                "S1_R1.fastq.gz".into(),
                "S1_R2.fastq.gz".into(),
            ],
            None,
            Some(dir.path()),
        )
        .unwrap();
        let sample = |path: &str| {
            result
                .files
                .iter()
                .find(|file| file.path == path)
                .unwrap_or_else(|| panic!("{path} missing from {:?}", result.files))
                .sample_name
                .clone()
        };
        assert_eq!(sample("solo.fastq.gz").as_deref(), Some("solo"));
        assert_eq!(sample("solo2.fq.gz").as_deref(), Some("solo2"));
        assert_eq!(sample("solo3.bam").as_deref(), Some("solo3"));
        assert_eq!(sample("notes.txt").as_deref(), Some("notes"));
        assert_eq!(
            sample("mystery.xyz"),
            None,
            "an unknown extension claims no stem"
        );
        assert_eq!(
            sample("mystery_R1.xyz").as_deref(),
            Some("mystery"),
            "a paired-end marker still names the sample when the extension is unknown"
        );
        assert_eq!(sample("S1_R1.fastq.gz").as_deref(), Some("S1"));
        assert_eq!(sample("S1_R2.fastq.gz").as_deref(), Some("S1"));
    }

    #[test]
    fn explicit_path_lists_cannot_bypass_the_file_cap() {
        // Round-2 D3: the cap lived only in the walk/glob loops, so a long
        // explicit path list returned 10,001 rows.
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::with_capacity(MAX_SCANNED_FILES + 1);
        for i in 0..=MAX_SCANNED_FILES {
            let name = format!("f{i}.fastq.gz");
            std::fs::File::create(dir.path().join(&name)).unwrap();
            paths.push(name);
        }
        let err = analyze_files(&paths, None, Some(dir.path())).unwrap_err();
        assert!(err.contains("more than"), "{err}");
    }

    #[test]
    fn duplicate_directory_walks_count_unique_files_only() {
        // Round-3 R2: `inputs/dup4000/**` matches the base directory and
        // every nested one, so the same 4 000 files used to be pushed (and
        // counted) three times — a false "more than 10000 files".
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("inputs/dup4000/sub1/sub2");
        std::fs::create_dir_all(&nested).unwrap();
        for i in 0..4000 {
            std::fs::write(nested.join(format!("f{i}.txt")), b"x").unwrap();
        }
        let result = analyze_files(&["inputs/dup4000/**".into()], None, Some(dir.path())).unwrap();
        assert_eq!(result.files.len(), 4000);
        let unique: std::collections::HashSet<&str> =
            result.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(unique.len(), 4000, "every file is listed once");
        assert!(
            unique
                .iter()
                .all(|path| path.starts_with("inputs/dup4000/sub1/sub2/")),
            "{unique:?}"
        );
    }

    #[test]
    fn a_nested_explicit_path_still_reaches_its_own_depth() {
        // Walking `data` first must not suppress a later explicit
        // `data/a/b` walk: the ancestor's depth budget stopped above the
        // deep files, so the dedupe is by file, never by directory coverage.
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "data/root.txt",
            "data/a/b/c/deep.txt",
            "data/a/b/c/d/deeper.txt",
        ] {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let result =
            analyze_files(&["data".into(), "data/a/b".into()], None, Some(dir.path())).unwrap();
        let names: std::collections::HashSet<&str> =
            result.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            names,
            [
                "data/root.txt",
                "data/a/b/c/deep.txt",
                "data/a/b/c/d/deeper.txt",
            ]
            .into_iter()
            .collect(),
            "{names:?}"
        );
    }

    #[test]
    fn exactly_the_unique_file_cap_is_allowed() {
        // The cap counts UNIQUE files: exactly 10 000 is a valid data set;
        // the 10 001st (see the explicit-path test) is not.
        let dir = tempfile::tempdir().unwrap();
        for i in 0..MAX_SCANNED_FILES {
            std::fs::File::create(dir.path().join(format!("f{i}.fastq.gz"))).unwrap();
        }
        let result = analyze_files(&["**".into()], None, Some(dir.path())).unwrap();
        assert_eq!(result.files.len(), MAX_SCANNED_FILES);
    }

    #[test]
    fn pathological_directory_trees_hit_the_work_bound() {
        // Round-4 Q3: the file cap bounds the RESULT, not the work, so a
        // tree of empty directories could make the scan arbitrarily slow.
        // The accumulator bounds unique directories visited.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("inputs/manydirs");
        std::fs::create_dir_all(&base).unwrap();
        for i in 0..=MAX_SCANNED_DIRS {
            std::fs::create_dir(base.join(format!("d{i}"))).unwrap();
        }
        let err =
            analyze_files(&["inputs/manydirs/**".into()], None, Some(dir.path())).unwrap_err();
        assert!(err.contains("directories"), "{err}");
        assert!(err.contains(&MAX_SCANNED_DIRS.to_string()), "{err}");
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
        // arbitrary server path (#521). The refusal must not disclose the
        // link target.
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("leak.txt")).unwrap();
        let err = analyze_files(&["leak.txt".into()], None, Some(dir.path())).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(
            !err.contains("/etc/passwd"),
            "the link target must never be named: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn explicit_symlink_inside_the_workspace_is_rejected_too() {
        // Policy (documented): the scanner never follows symlinks, even a
        // contained one — a consistent rule is easier to reason about than
        // a target-dependent one.
        let dir = fixture(&["real.fastq.gz"]);
        std::os::unix::fs::symlink(
            dir.path().join("real.fastq.gz"),
            dir.path().join("alias.fastq.gz"),
        )
        .unwrap();
        let err = analyze_files(&["alias.fastq.gz".into()], None, Some(dir.path())).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn explicit_symlinked_directory_is_rejected_before_traversal() {
        // Round-2 D2: the old code followed the link, walked the outside
        // tree, and only then rejected — naming the external file.
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.fastq.gz"), b"x").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::os::unix::fs::symlink(outside.path(), data.join("outside_link")).unwrap();

        let err = analyze_files(&["data/outside_link".into()], None, Some(dir.path())).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(
            !err.contains("secret") && !err.contains(outside.path().to_str().unwrap()),
            "an outside tree must be neither walked nor named: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn explicit_path_through_a_symlinked_directory_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.fastq.gz"), b"x").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::os::unix::fs::symlink(outside.path(), data.join("outside_link")).unwrap();

        let err = analyze_files(
            &["data/outside_link/secret.fastq.gz".into()],
            None,
            Some(dir.path()),
        )
        .unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(
            !err.contains(outside.path().to_str().unwrap()),
            "the link target root must never be named: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn empty_external_directory_cannot_be_scanned_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::os::unix::fs::symlink(outside.path(), data.join("outside_link")).unwrap();

        let err = analyze_files(&["data/outside_link".into()], None, Some(dir.path())).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn glob_never_traverses_a_symlinked_directory() {
        // Round-2 D2: the glob crate's `*`/`**` expansion follows symlinked
        // directories. The scanner's own expander must not.
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.fastq.gz"), b"x").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("real")).unwrap();
        std::fs::write(data.join("real").join("S1_R1.fastq.gz"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), data.join("outside_link")).unwrap();

        // A wildcard segment skips the linked entry and reports only real
        // matches.
        let result = analyze_files(&["data/*/*.fastq.gz".into()], None, Some(dir.path())).unwrap();
        assert_eq!(result.files.len(), 1, "{:?}", result.files);
        assert_eq!(result.files[0].path, "data/real/S1_R1.fastq.gz");

        // A literal linked prefix is refused outright, without naming the
        // outside tree.
        let err = analyze_files(
            &["data/outside_link/*.fastq.gz".into()],
            None,
            Some(dir.path()),
        )
        .unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(!err.contains("secret"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn directory_walk_skips_planted_symlink_entries() {
        // Discovery through a directory listing skips links silently (the
        // client did not name them); the walk must never descend or list
        // the target.
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.fastq.gz"), b"x").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), data.join("outside_link")).unwrap();

        let result = analyze_files(&["data".into()], None, Some(dir.path())).unwrap();
        assert_eq!(
            result
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["data/S1_R1.fastq.gz"]
        );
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
    fn double_star_globs_recurse_real_directories() {
        let dir = fixture(&["data/a.txt", "data/sub/b.txt", "data/sub/deep/c.txt"]);
        let result = analyze_files(&["data/**/*.txt".into()], None, Some(dir.path())).unwrap();
        let mut paths: Vec<&str> = result.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec!["data/a.txt", "data/sub/b.txt", "data/sub/deep/c.txt"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn double_star_globs_never_descend_symlinked_directories() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"x").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("sub")).unwrap();
        std::fs::write(data.join("a.txt"), b"x").unwrap();
        std::fs::write(data.join("sub").join("b.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), data.join("outside_link")).unwrap();

        let result = analyze_files(&["data/**/*.txt".into()], None, Some(dir.path())).unwrap();
        let mut paths: Vec<&str> = result.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, vec!["data/a.txt", "data/sub/b.txt"]);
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

    #[test]
    fn reference_genome_names_accept_plain_builds_only() {
        for valid in [
            "hg38",
            "GRCh38.p14",
            "mm10",
            "dm6",
            "tair10_ensembl",
            "hg38-v2",
        ] {
            assert!(
                is_plain_genome_name(valid),
                "{valid} should be a valid genome"
            );
        }
        for invalid in [
            "",
            " ",
            ".",
            "..",
            "../etc",
            "a/b",
            "/abs",
            "a\\b",
            "hg 38",
            "hg38\n",
            "hg38/../../etc",
            "..hidden",
            "hg38..",
            "{genome}",
        ] {
            assert!(
                !is_plain_genome_name(invalid),
                "{invalid:?} must be rejected as a genome name"
            );
        }
    }

    #[test]
    fn reference_components_accept_known_or_plain_basenames() {
        for valid in [
            "fasta",
            "gtf",
            "star_index",
            "bowtie2_index",
            "bwa_index",
            "hg38.dict",
            "genome.fa",
            "GENOME.fai",
            "a",
        ] {
            assert!(
                is_safe_reference_component(valid),
                "{valid} should be a valid component"
            );
        }
        for invalid in [
            "",
            ".",
            "..",
            "../../etc/passwd",
            "x/y",
            "a\\b",
            ".hidden",
            "-fasta",
            "..foo",
            "foo..bar",
            "foo bar",
            "foo\n",
            "/etc/passwd",
        ] {
            assert!(
                !is_safe_reference_component(invalid),
                "{invalid:?} must be rejected as a component"
            );
        }
    }

    #[test]
    fn discover_reference_rejects_traversal_before_probing() {
        let cases: &[(&str, &[&str])] = &[
            ("../../etc", &["passwd"]),
            ("../etc", &["fasta"]),
            ("/etc", &["fasta"]),
            ("a/b", &["fasta"]),
            ("..", &["fasta"]),
            ("", &["fasta"]),
            ("hg 38", &["fasta"]),
            ("hg38", &["../x"]),
            ("hg38", &["x/y"]),
            ("hg38", &[""]),
            ("hg38", &[".hidden"]),
            ("hg38", &["../../etc/passwd"]),
        ];
        for (genome, components) in cases {
            let components: Vec<String> = components.iter().map(|c| c.to_string()).collect();
            let error = discover_reference(genome, &components)
                .expect_err(&format!("genome={genome:?} components={components:?}"));
            let field = if is_plain_genome_name(genome) {
                "component"
            } else {
                "genome"
            };
            assert!(
                error.starts_with(&format!("invalid {field} '")),
                "message should name the offending {field}: {error}"
            );
        }
        // The legacy basename passthrough stays allowed.
        let result = discover_reference("hg38", &["hg38.dict".into()]).unwrap();
        assert_eq!(result.found.len() + result.missing.len(), 1);
    }
}
