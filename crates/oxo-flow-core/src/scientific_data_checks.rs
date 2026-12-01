//! Data-inspecting scientific preflight advisories (issue #1471 Wave 1).
//!
//! The static preflight in [`crate::scientific_preflight`] reasons about the
//! workflow definition alone. The three checks here additionally read *local
//! evidence* — small header/metadata reads and one bounded directory walk —
//! and every one of them is **advisory** (`ADVISORY_SCI_CODES` in
//! [`crate::scientific_catalog`]):
//!
//! - `SCI-REF-NAMING` — a reference FASTA's `.fai` contig names versus the
//!   `@SQ` names of a BAM input or the `##contig` IDs of a VCF input used by
//!   the same rule (e.g. `chr1` vs `1`).
//! - `SCI-COUNTS-INT` — a single-cell `.mtx` count matrix whose sampled values
//!   are non-integral (the classic log-normalized-input-to-a-count-tool
//!   silent error). `.h5ad`/HDF5 is deliberately NOT inspected: the repo has
//!   no pure-Rust HDF5 reader and a native dependency is out of scope, so
//!   HDF5 evidence is unknown (never a fabricated verdict).
//! - `SCI-DB-LOAD` — a STAR genome index (`--genomeDir`) or Kraken2 database
//!   (`--db`) directory whose bounded on-disk size exceeds the rule's
//!   declared memory.
//!
//! # Unknown is never a failure
//!
//! Every detector needs all of its evidence present and readable. A missing,
//! unreadable, placeholder-bearing, or malformed evidence source yields
//! **no finding** — never a failure, never a guess. There is no network
//! access and no write. Reads are bounded by the limits below; an incomplete
//! bounded read (cap hit, unreadable directory entry) is treated as unknown.
//!
//! # Advisory-only contract
//!
//! These findings are returned by [`analyze_data_inspection_constraints`],
//! never by [`crate::scientific_preflight::analyze_scientific_constraints`],
//! so the AI contract-feedback loop (Arm C) cannot feed them back as hard
//! failures (the #1445 L3c lesson). The CLI surfaces them from `validate`,
//! `dry-run`, and `run`, always as warnings with exit 0.

use crate::config::WorkflowConfig;
use crate::rule::Rule;
use crate::scientific_catalog::sci_codes;
use crate::scientific_preflight::ScientificWarning;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum compressed / plain bytes read from one evidence file. Headers and
/// the first Matrix Market values live at the front of the file; a BAM/VCF
/// header larger than this is treated as unknown.
pub const MAX_EVIDENCE_READ_BYTES: u64 = 1024 * 1024;

/// Maximum decompressed bytes retained from a gzip/BGZF evidence file.
pub const MAX_DECOMPRESSED_BYTES: u64 = 1024 * 1024;

/// Maximum distinct evidence files inspected per analysis. Beyond this
/// budget every further path is unknown — a pathological workflow cannot
/// turn the advisory scan into an unbounded I/O pass. A reference reused by
/// many rules is read once.
pub const MAX_EVIDENCE_FILES: usize = 256;

/// Maximum distinct contig names retained from one evidence source.
pub const MAX_CONTIGS: usize = 10_000;

/// Maximum Matrix Market value samples inspected per matrix.
pub const MAX_MTX_VALUES: usize = 512;

/// Maximum directory entries visited while measuring a tool database.
pub const MAX_DB_ENTRIES: usize = 100_000;

/// Maximum recursion depth of the tool-database walk.
pub const MAX_DB_DEPTH: usize = 8;

/// What a discovered path token is evidence of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FileKind {
    ReferenceFasta,
    Bam,
    Cram,
    Vcf,
    MatrixMarket,
}

impl FileKind {
    fn is_data(self) -> bool {
        matches!(self, Self::Bam | Self::Cram | Self::Vcf)
    }
}

/// A path token resolved against the workflow directory.
#[derive(Debug, Clone)]
struct TokenPath {
    /// Authored spelling (after `{config.*}` expansion), used in messages.
    display: String,
    /// Resolved filesystem path (workflow-relative tokens anchored).
    resolved: PathBuf,
    kind: FileKind,
}

/// Strip shell punctuation that can cling to a bare path token.
fn trim_token(token: &str) -> &str {
    token.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | ';' | ':' | '(' | ')' | '[' | ']'))
}

/// Classify a token by its lowercase extension. Tokens still carrying a
/// placeholder (`{sample}`), a shell variable (`$TMPDIR`), a glob, or a home
/// marker are not concrete files and are skipped.
fn classify_token(token: &str) -> Option<FileKind> {
    let token = trim_token(token);
    if token.is_empty()
        || token.contains('{')
        || token.contains('}')
        || token.contains('$')
        || token.contains('*')
        || token.contains('?')
        || token.contains('~')
    {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    if lower.ends_with(".fa") || lower.ends_with(".fasta") || lower.ends_with(".fna") {
        Some(FileKind::ReferenceFasta)
    } else if lower.ends_with(".bam") {
        Some(FileKind::Bam)
    } else if lower.ends_with(".cram") {
        Some(FileKind::Cram)
    } else if lower.ends_with(".vcf.gz") || lower.ends_with(".vcf.bgz") || lower.ends_with(".vcf") {
        Some(FileKind::Vcf)
    } else if lower.ends_with(".mtx") || lower.ends_with(".mtx.gz") {
        Some(FileKind::MatrixMarket)
    } else {
        None
    }
}

/// The path value of one shell token: a bare token, or the right-hand side of
/// a `--flag=value` token. Flags themselves (`--db`) and their separate value
/// occurrences are handled by the token stream as two tokens.
fn token_path_value(token: &str) -> &str {
    match token.split_once('=') {
        Some((name, value)) if name.starts_with('-') => trim_token(value),
        _ => trim_token(token),
    }
}

/// Collect the concrete path tokens a rule names in its declared inputs and
/// its rendered `shell =` text. Declared outputs are excluded: an output is
/// not input evidence, and a leftover output from an earlier run must not
/// masquerade as a consumed data file.
fn collect_rule_tokens(
    rule: &Rule,
    base_dir: &Path,
    vars: &HashMap<String, String>,
) -> Vec<TokenPath> {
    let expand = |text: &str| crate::executor::checkpoint::expand_config_in_path(text, vars);

    let output_set: BTreeSet<String> = rule
        .output
        .iter()
        .map(|out| expand(out))
        .map(|out| out.trim().to_string())
        .collect();

    let mut seen: BTreeSet<(String, FileKind)> = BTreeSet::new();
    let mut tokens = Vec::new();

    let mut push = |display: String, kind: FileKind| {
        if !seen.insert((display.clone(), kind)) {
            return;
        }
        let path = Path::new(&display);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            base_dir.join(path)
        };
        tokens.push(TokenPath {
            display,
            resolved,
            kind,
        });
    };

    for input in rule.input.iter() {
        let expanded = expand(input);
        let candidate = token_path_value(&expanded);
        if output_set.contains(candidate) {
            continue;
        }
        if let Some(kind) = classify_token(candidate) {
            push(candidate.to_string(), kind);
        }
    }

    if let Some(shell) = rule.shell.as_deref() {
        let expanded = expand(shell);
        for raw in expanded.split_whitespace() {
            if output_set.contains(trim_token(raw)) {
                continue;
            }
            let candidate = token_path_value(raw);
            if output_set.contains(candidate) {
                continue;
            }
            if let Some(kind) = classify_token(candidate) {
                push(candidate.to_string(), kind);
            }
        }
    }

    tokens
}

/// Read at most [`MAX_EVIDENCE_READ_BYTES`] from the front of `path`.
/// A truncated read still returns the bytes obtained so far.
fn read_prefix(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    let _ = file.take(MAX_EVIDENCE_READ_BYTES).read_to_end(&mut bytes);
    if bytes.is_empty() { None } else { Some(bytes) }
}

fn is_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

/// Inflate at most [`MAX_DECOMPRESSED_BYTES`] of a gzip/BGZF stream. A
/// truncated source (only a prefix was read) can error after producing a
/// usable prefix; the produced bytes are still returned.
fn gunzip_prefix(bytes: &[u8]) -> Option<Vec<u8>> {
    let decoder = flate2::read::MultiGzDecoder::new(std::io::Cursor::new(bytes));
    let mut out = Vec::new();
    let _ = decoder.take(MAX_DECOMPRESSED_BYTES).read_to_end(&mut out);
    if out.is_empty() { None } else { Some(out) }
}

/// Read a text-ish evidence file, transparently inflating gzip/BGZF.
/// Returns lossy UTF-8 (headers are ASCII; a stray byte must not turn a
/// readable header into "unknown").
fn read_text_evidence(path: &Path) -> Option<String> {
    let bytes = read_prefix(path)?;
    let bytes = if is_gzip(&bytes) {
        gunzip_prefix(&bytes)?
    } else {
        bytes
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Contig names from a FASTA `.fai` index (first column of each line).
fn read_fai_contigs(path: &Path) -> Option<Vec<String>> {
    let text = read_text_evidence(path)?;
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some(name) = line.split('\t').next() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        names.push(name.to_string());
        if names.len() >= MAX_CONTIGS {
            break;
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

/// Contig names from a BAM header (`@SQ` `SN:` fields).
///
/// Supports plain and BGZF/gzip-compressed BAM. A file that is not BAM magic
/// (e.g. CRAM) or whose header cannot be parsed is unknown.
fn read_bam_contigs(path: &Path) -> Option<Vec<String>> {
    let bytes = read_prefix(path)?;
    let bytes = if is_gzip(&bytes) {
        gunzip_prefix(&bytes)?
    } else {
        bytes
    };
    parse_bam_header(&bytes)
}

fn parse_bam_header(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() < 8 || &bytes[0..4] != b"BAM\x01" {
        return None;
    }
    let l_text = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if l_text < 0 {
        return None;
    }
    let available = bytes.len().saturating_sub(8);
    if l_text as usize > available {
        // The header extends past the bounded read: incomplete evidence is
        // unknown, never a partial verdict.
        return None;
    }
    let text = std::str::from_utf8(&bytes[8..8 + l_text as usize]).ok()?;
    let mut names = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("@SQ\t") else {
            continue;
        };
        for field in rest.split('\t') {
            if let Some(name) = field.strip_prefix("SN:")
                && !name.is_empty()
            {
                names.push(name.to_string());
                break;
            }
        }
        if names.len() >= MAX_CONTIGS {
            break;
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

/// Contig IDs from a VCF header (`##contig=<ID=...>`), plain or
/// gzip/BGZF-compressed. A header without `##contig` lines is unknown.
fn read_vcf_contigs(path: &Path) -> Option<Vec<String>> {
    let text = read_text_evidence(path)?;
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("#CHROM") {
            break;
        }
        if let Some(rest) = line.strip_prefix("##contig=<") {
            for field in rest.split(',') {
                if let Some(id) = field.strip_prefix("ID=") {
                    let id = id.trim_matches('"').trim_end_matches('>');
                    if !id.is_empty() {
                        names.push(id.to_string());
                    }
                    break;
                }
            }
        } else if !line.starts_with('#') {
            // Data began before a header terminator: the header is not
            // trustworthy — unknown rather than a partial verdict.
            return None;
        }
        if names.len() >= MAX_CONTIGS {
            break;
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

/// Canonical chromosome identity for the spelling-flip comparison
/// (`chr1`/`1` -> `1`, `chrM`/`MT`/`M` -> `MT`).
fn canonical_contig(name: &str) -> Option<String> {
    let stripped = name
        .strip_prefix("chr")
        .or_else(|| name.strip_prefix("Chr"))
        .or_else(|| name.strip_prefix("CHR"))
        .unwrap_or(name);
    match stripped {
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "10" | "11" | "12" | "13" | "14"
        | "15" | "16" | "17" | "18" | "19" | "20" | "21" | "22" => Some(stripped.to_string()),
        "X" | "x" => Some("X".to_string()),
        "Y" | "y" => Some("Y".to_string()),
        "M" | "m" | "MT" | "mt" | "Mt" => Some("MT".to_string()),
        _ => None,
    }
}

/// Compare the canonical chromosome spellings of a reference and a data
/// file. Returns the mismatching `(reference, data)` spelling pairs when the
/// two sides share canonical chromosomes but NO literal spelling, i.e. the
/// `chr1`-vs-`1` (or `chrM`-vs-`MT`) flip. A shared literal on any canonical
/// chromosome means the two sides are expected to align — silent.
fn naming_mismatch(reference: &[String], data: &[String]) -> Vec<(String, String)> {
    // Only canonical chromosomes participate in the verdict: a shared
    // non-canonical contig (an alt/decoy name) must not mask a chr-prefix
    // flip on chr1..chr22/X/Y/MT.
    let ref_literals: BTreeSet<&str> = reference
        .iter()
        .filter(|n| canonical_contig(n).is_some())
        .map(String::as_str)
        .collect();
    let data_literals: BTreeSet<&str> = data
        .iter()
        .filter(|n| canonical_contig(n).is_some())
        .map(String::as_str)
        .collect();
    if ref_literals.intersection(&data_literals).next().is_some() {
        return Vec::new();
    }
    let ref_canonical: BTreeSet<String> = reference
        .iter()
        .filter_map(|n| canonical_contig(n))
        .collect();
    let data_canonical: BTreeSet<String> =
        data.iter().filter_map(|n| canonical_contig(n)).collect();
    let common: BTreeSet<&String> = ref_canonical.intersection(&data_canonical).collect();
    if common.is_empty() {
        // No chromosome expected to align across the two sides (transcript
        // FASTA, alt-only contigs, different builds): unknown, not a verdict.
        return Vec::new();
    }
    let mut pairs = Vec::new();
    for canonical in common {
        let ref_name = reference
            .iter()
            .find(|n| canonical_contig(n).as_deref() == Some(canonical.as_str()));
        let data_name = data
            .iter()
            .find(|n| canonical_contig(n).as_deref() == Some(canonical.as_str()));
        if let (Some(r), Some(d)) = (ref_name, data_name) {
            pairs.push((r.clone(), d.clone()));
        }
        if pairs.len() >= 3 {
            break;
        }
    }
    pairs
}

/// One non-integral Matrix Market value sample.
#[derive(Debug, Clone, PartialEq)]
struct MtxSample {
    value: String,
    field: &'static str,
}

/// Scan a Matrix Market file's declared field and a bounded sample of its
/// values. `None` means unknown, a guaranteed-integer declaration, or an
/// all-integral sample — the detector never reports "values are integral",
/// only a concrete non-integral counterexample.
fn scan_matrix_market(bytes: &[u8]) -> Option<MtxSample> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    let header = lines.find(|l| !l.trim().is_empty())?;
    let mut fields = header.split_whitespace();
    if !fields.next()?.eq_ignore_ascii_case("%%MatrixMarket") {
        return None;
    }
    if !fields.next()?.eq_ignore_ascii_case("matrix") {
        return None;
    }
    let format = fields.next()?.to_ascii_lowercase();
    let field = fields.next()?.to_ascii_lowercase();
    if field == "integer" || field == "pattern" {
        return None;
    }
    if field != "real" && field != "double" {
        return None;
    }
    let coordinate = format == "coordinate";
    if !coordinate && format != "array" {
        return None;
    }

    let mut sampled = 0usize;
    let mut dimensionless = true;
    for line in lines {
        let line = line.trim();
        if line.is_empty() || line.starts_with('%') {
            continue;
        }
        if dimensionless {
            // Dimension line: `rows cols [nnz]`. Integer-parseable; anything
            // else is not a Matrix Market body this check can trust.
            if line.split_whitespace().all(|t| t.parse::<u64>().is_ok())
                && line.split_whitespace().count() >= 2
            {
                dimensionless = false;
                continue;
            }
            return None;
        }
        // Coordinate entries carry the value in column 3; array entries are
        // the value column(s) themselves.
        let value_tokens: Vec<&str> = if coordinate {
            line.split_whitespace().skip(2).take(1).collect()
        } else {
            line.split_whitespace().collect()
        };
        for token in value_tokens {
            let Ok(value) = token.parse::<f64>() else {
                continue;
            };
            sampled += 1;
            if !value.is_finite() || value.fract() != 0.0 {
                return Some(MtxSample {
                    value: token.to_string(),
                    field: if coordinate { "coordinate" } else { "array" },
                });
            }
            if sampled >= MAX_MTX_VALUES {
                return None;
            }
        }
        if sampled >= MAX_MTX_VALUES {
            return None;
        }
    }
    None
}

/// Read and scan a `.mtx`/`.mtx.gz` file. Unknown when unreadable, malformed,
/// pattern-sparse, or the bounded sample saw only integral values.
fn read_mtx_sample(path: &Path) -> Option<MtxSample> {
    let bytes = read_prefix(path)?;
    let bytes = if is_gzip(&bytes) {
        gunzip_prefix(&bytes)?
    } else {
        bytes
    };
    scan_matrix_market(&bytes)
}

/// Per-analysis cache of parsed evidence plus the aggregate read budget.
///
/// One workflow can name the same reference or index in hundreds of rules;
/// each distinct path is read once. Past [`MAX_EVIDENCE_FILES`] distinct
/// files the cache returns unknown for everything else.
#[derive(Default)]
struct EvidenceCache {
    fasta: HashMap<PathBuf, Option<Vec<String>>>,
    bam: HashMap<PathBuf, Option<Vec<String>>>,
    vcf: HashMap<PathBuf, Option<Vec<String>>>,
    mtx: HashMap<PathBuf, Option<MtxSample>>,
    dir_bytes: HashMap<PathBuf, Option<u64>>,
    files_read: usize,
}

impl EvidenceCache {
    /// Consume one read from the aggregate budget; false past it.
    fn admit(&mut self) -> bool {
        if self.files_read >= MAX_EVIDENCE_FILES {
            return false;
        }
        self.files_read += 1;
        true
    }

    fn fasta(&mut self, path: &Path) -> Option<Vec<String>> {
        if let Some(hit) = self.fasta.get(path) {
            return hit.clone();
        }
        let value = if self.admit() {
            read_fai_contigs(path)
        } else {
            None
        };
        self.fasta.insert(path.to_path_buf(), value.clone());
        value
    }

    fn bam(&mut self, path: &Path) -> Option<Vec<String>> {
        if let Some(hit) = self.bam.get(path) {
            return hit.clone();
        }
        let value = if self.admit() {
            read_bam_contigs(path)
        } else {
            None
        };
        self.bam.insert(path.to_path_buf(), value.clone());
        value
    }

    fn vcf(&mut self, path: &Path) -> Option<Vec<String>> {
        if let Some(hit) = self.vcf.get(path) {
            return hit.clone();
        }
        let value = if self.admit() {
            read_vcf_contigs(path)
        } else {
            None
        };
        self.vcf.insert(path.to_path_buf(), value.clone());
        value
    }

    fn mtx(&mut self, path: &Path) -> Option<MtxSample> {
        if let Some(hit) = self.mtx.get(path) {
            return hit.clone();
        }
        let value = if self.admit() {
            read_mtx_sample(path)
        } else {
            None
        };
        self.mtx.insert(path.to_path_buf(), value.clone());
        value
    }

    fn dir_bytes(&mut self, path: &Path) -> Option<u64> {
        if let Some(hit) = self.dir_bytes.get(path) {
            return *hit;
        }
        let value = if self.admit() {
            measure_directory_bounded(path)
        } else {
            None
        };
        self.dir_bytes.insert(path.to_path_buf(), value);
        value
    }
}

/// Bounded, symlink-safe directory size. Symlinks are never followed (so a
/// link cannot escape the database tree), entries beyond the cap or any
/// unreadable directory make the measurement unknown (`None`).
fn measure_directory_bounded(dir: &Path) -> Option<u64> {
    let root = std::fs::symlink_metadata(dir).ok()?;
    if !root.file_type().is_dir() {
        return None;
    }
    let mut total: u64 = 0;
    let mut visited = 0usize;
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((current, depth)) = stack.pop() {
        let entries = std::fs::read_dir(&current).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            visited += 1;
            if visited > MAX_DB_ENTRIES {
                return None;
            }
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if depth + 1 > MAX_DB_DEPTH {
                    return None;
                }
                stack.push((path, depth + 1));
            } else if file_type.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    Some(total)
}

/// The value of `--flag value` / `--flag=value` in a command segment.
fn flag_value<'a>(tokens: &[&'a str], flag: &str) -> Option<&'a str> {
    let with_equals = format!("{flag}=");
    for (index, token) in tokens.iter().enumerate() {
        if let Some(value) = token.strip_prefix(&with_equals) {
            return Some(trim_token(value));
        }
        if *token == flag {
            return tokens.get(index + 1).map(|v| trim_token(v));
        }
    }
    None
}

/// A recognised tool database loader: the on-disk directory whose contents
/// the tool pulls into memory, and the command segment declaring it.
struct DbDeclaration {
    tool: &'static str,
    dir: String,
}

/// Recognise `STAR --genomeDir <dir>` (excluding `--runMode genomeGenerate`,
/// which writes the index instead of loading it) and
/// `kraken2 --db <dir>`.
fn db_declaration(shell: &str) -> Option<DbDeclaration> {
    for segment in crate::scientific_preflight::shell_segments(shell) {
        let Some(command) = crate::scientific_preflight::segment_command_word(&segment) else {
            continue;
        };
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        if command.eq_ignore_ascii_case("star") {
            let lower = segment.to_ascii_lowercase();
            if lower.contains("genomegenerate") {
                continue;
            }
            if let Some(dir) = flag_value(&tokens, "--genomeDir") {
                return Some(DbDeclaration {
                    tool: "STAR",
                    dir: dir.to_string(),
                });
            }
        } else if command.eq_ignore_ascii_case("kraken2")
            && let Some(dir) = flag_value(&tokens, "--db")
        {
            return Some(DbDeclaration {
                tool: "kraken2",
                dir: dir.to_string(),
            });
        }
    }
    None
}

/// The rule's declared memory, in MiB: the rule's explicit
/// `resources.memory`, the deprecated `memory` shorthand, or the
/// workflow-level `[defaults] memory` the executor would apply.
fn declared_memory_mb(config: &WorkflowConfig, rule: &Rule) -> Option<u64> {
    #[allow(deprecated)]
    let declared = rule
        .resources
        .memory
        .as_deref()
        .or(rule.memory.as_deref())
        .or(config.defaults.memory.as_deref())?;
    crate::scheduler::parse_memory_mb(declared)
}

/// Two decimals below 10 units keep a just-over-threshold size from
/// rendering as the same number as the declared memory, one above.
fn scaled(value: f64, unit: &str) -> String {
    if value < 10.0 {
        format!("{value:.2} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// Format a byte count as a human MiB/GiB string for advisory messages.
fn human_bytes(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB {
        scaled(bytes as f64 / GIB as f64, "GiB")
    } else {
        scaled(bytes as f64 / MIB as f64, "MiB")
    }
}

fn fmt_mib(mb: u64) -> String {
    if mb >= 1024 {
        scaled(mb as f64 / 1024.0, "GiB")
    } else {
        format!("{mb} MiB")
    }
}

/// `SCI-REF-NAMING`: compare reference `.fai` contigs to BAM `@SQ` / VCF
/// `##contig` names inside the same rule.
fn detect_reference_naming(
    config: &WorkflowConfig,
    base_dir: &Path,
    warnings: &mut Vec<ScientificWarning>,
    seen: &mut BTreeSet<(String, String, String)>,
    cache: &mut EvidenceCache,
) {
    let vars = config.config_placeholder_values();
    for rule in &config.rules {
        let tokens = collect_rule_tokens(rule, base_dir, &vars);
        let references: Vec<&TokenPath> = tokens
            .iter()
            .filter(|t| t.kind == FileKind::ReferenceFasta)
            .collect();
        if references.is_empty() {
            continue;
        }
        let data: Vec<&TokenPath> = tokens.iter().filter(|t| t.kind.is_data()).collect();
        for reference in references {
            let fai_display = format!("{}.fai", reference.display);
            let fai_path = {
                let mut path = reference.resolved.clone().into_os_string();
                path.push(".fai");
                PathBuf::from(path)
            };
            let Some(reference_contigs) = cache.fasta(&fai_path) else {
                continue;
            };
            for datum in &data {
                let data_contigs = match datum.kind {
                    FileKind::Bam => cache.bam(&datum.resolved),
                    FileKind::Vcf => cache.vcf(&datum.resolved),
                    // CRAM needs a reference to decode its header; without a
                    // CRAM reader the evidence is unknown.
                    _ => None,
                };
                let Some(data_contigs) = data_contigs else {
                    continue;
                };
                let pairs = naming_mismatch(&reference_contigs, &data_contigs);
                if pairs.is_empty() {
                    continue;
                }
                let key = (
                    rule.name.clone(),
                    reference.display.clone(),
                    datum.display.clone(),
                );
                if !seen.insert(key) {
                    continue;
                }
                let examples = pairs
                    .iter()
                    .map(|(r, d)| format!("'{r}' vs '{d}'"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let kind = match datum.kind {
                    FileKind::Bam => "BAM @SQ",
                    FileKind::Vcf => "VCF ##contig",
                    _ => "data",
                };
                warnings.push(ScientificWarning {
                    coercion_rule: None,
                    code: sci_codes::REF_NAMING.into(),
                    rule: rule.name.clone(),
                    message: format!(
                        "reference contig naming does not match the {kind} names used by this \
                         rule (evidence: {fai_display} vs {}; {examples}). Variant callers and \
                         tools that look contigs up by name will drop or reject records when the \
                         reference uses one spelling and the data the other.",
                        datum.display
                    ),
                    suggestion: "align the reference and data to one naming convention (e.g. \
                                 rename with 'samtools faidx'-consistent names, or use a \
                                 reference/annotation set from the same provider); this is \
                                 advisory — verify which side is authoritative before renaming"
                        .into(),
                });
            }
        }
    }
}

/// `SCI-COUNTS-INT`: a `.mtx` input whose sampled values are non-integral.
fn detect_counts_integrality(
    config: &WorkflowConfig,
    base_dir: &Path,
    warnings: &mut Vec<ScientificWarning>,
    seen: &mut BTreeSet<(String, String, String)>,
    cache: &mut EvidenceCache,
) {
    let vars = config.config_placeholder_values();
    for rule in &config.rules {
        let tokens = collect_rule_tokens(rule, base_dir, &vars);
        for token in tokens.iter().filter(|t| t.kind == FileKind::MatrixMarket) {
            let Some(sample) = cache.mtx(&token.resolved) else {
                continue;
            };
            let key = (
                rule.name.clone(),
                token.display.clone(),
                sample.value.clone(),
            );
            if !seen.insert(key) {
                continue;
            }
            warnings.push(ScientificWarning {
                coercion_rule: None,
                code: sci_codes::COUNTS_INT.into(),
                rule: rule.name.clone(),
                message: format!(
                    "single-cell count matrix '{}' carries non-integral values (sample: {} in \
                     its {} entries; inspected the first {MAX_MTX_VALUES} values). Raw count \
                     matrices are integral; fractional values are the signature of \
                     log-normalized or scaled expression, which count-based tools (e.g. \
                     DESeq2-style size-factor models, raw-count aggregation) silently misread.",
                    token.display, sample.value, sample.field
                ),
                suggestion: "supply the raw integer count matrix instead of a normalized \
                             layer, or convert back only if the normalization is exactly \
                             invertible; this is advisory — an intentionally non-count \
                             matrix may be legitimate for the consuming tool"
                    .into(),
            });
        }
    }
}

/// `SCI-DB-LOAD`: a STAR/Kraken2 database directory larger than the rule's
/// declared memory.
fn detect_db_load(
    config: &WorkflowConfig,
    base_dir: &Path,
    warnings: &mut Vec<ScientificWarning>,
    seen: &mut BTreeSet<(String, String, String)>,
    cache: &mut EvidenceCache,
) {
    let vars = config.config_placeholder_values();
    for rule in &config.rules {
        let Some(shell) = rule.shell.as_deref() else {
            continue;
        };
        let shell = crate::executor::checkpoint::expand_config_in_path(shell, &vars);
        let Some(declaration) = db_declaration(&shell) else {
            continue;
        };
        if declaration.dir.is_empty()
            || declaration.dir.contains('{')
            || declaration.dir.contains('$')
            || declaration.dir.contains('*')
            || declaration.dir.contains('~')
        {
            continue;
        }
        let Some(memory_mb) = declared_memory_mb(config, rule) else {
            continue;
        };
        let dir = Path::new(&declaration.dir);
        let dir_path = if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            base_dir.join(dir)
        };
        let Some(bytes) = cache.dir_bytes(&dir_path) else {
            continue;
        };
        let memory_bytes = memory_mb.saturating_mul(1024 * 1024);
        if bytes <= memory_bytes {
            continue;
        }
        let key = (
            rule.name.clone(),
            declaration.dir.to_string(),
            declaration.tool.to_string(),
        );
        if !seen.insert(key) {
            continue;
        }
        let load_note = if declaration.tool == "STAR" {
            "STAR loads (or memory-maps) its genome index when aligning"
        } else {
            "kraken2 loads its database into RAM when classifying"
        };
        warnings.push(ScientificWarning {
            coercion_rule: None,
            code: sci_codes::DB_LOAD.into(),
            rule: rule.name.clone(),
            message: format!(
                "{} database '{}' is {} on disk, but the rule declares only {} memory; {load_note}. \
                 The rule is likely to be OOM-killed or swap.",
                declaration.tool,
                declaration.dir,
                human_bytes(bytes),
                fmt_mib(memory_mb)
            ),
            suggestion: format!(
                "raise [rules.resources] memory so it exceeds the measured database size \
                 ({}), or point the tool at a smaller index; this is advisory — a tool that \
                 only reads part of the directory may still fit",
                human_bytes(bytes)
            ),
        });
    }
}

/// Run the three data-inspecting advisories against a workflow.
///
/// Returns findings only when every required piece of evidence is present and
/// readable; absent/placeholder/malformed evidence yields no finding. The
/// function is pure with respect to the workflow (read-only file access) and
/// performs no network I/O.
#[must_use]
pub fn analyze_data_inspection_constraints(config: &WorkflowConfig) -> Vec<ScientificWarning> {
    let Some(base_dir) = config.base_dir() else {
        // No workflow file path: nothing anchors the evidence. Unknown.
        return Vec::new();
    };
    let mut warnings = Vec::new();
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut cache = EvidenceCache::default();
    detect_reference_naming(config, base_dir, &mut warnings, &mut seen, &mut cache);
    detect_counts_integrality(config, base_dir, &mut warnings, &mut seen, &mut cache);
    detect_db_load(config, base_dir, &mut warnings, &mut seen, &mut cache);
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_contig_maps_chr_prefix_and_mito_spellings() {
        assert_eq!(canonical_contig("chr1").as_deref(), Some("1"));
        assert_eq!(canonical_contig("1").as_deref(), Some("1"));
        assert_eq!(canonical_contig("CHR22").as_deref(), Some("22"));
        assert_eq!(canonical_contig("chrX").as_deref(), Some("X"));
        assert_eq!(canonical_contig("chrM").as_deref(), Some("MT"));
        assert_eq!(canonical_contig("MT").as_deref(), Some("MT"));
        assert_eq!(canonical_contig("chrUn_KI270442v1"), None);
    }

    #[test]
    fn naming_mismatch_flags_prefix_flip_only() {
        let reference = vec!["chr1".to_string(), "chr2".to_string()];
        let flipped = vec!["1".to_string(), "2".to_string()];
        assert_eq!(
            naming_mismatch(&reference, &flipped),
            vec![
                ("chr1".to_string(), "1".to_string()),
                ("chr2".to_string(), "2".to_string()),
            ]
        );

        let matched = vec!["chr1".to_string(), "chr2".to_string()];
        assert!(naming_mismatch(&reference, &matched).is_empty());

        // A shared literal on ANY canonical chromosome silences the check.
        let mixed = vec!["1".to_string(), "chr2".to_string()];
        assert!(naming_mismatch(&reference, &mixed).is_empty());

        // No chromosome expected to align -> unknown, never a verdict.
        let transcriptome = vec!["ENST0001".to_string()];
        assert!(naming_mismatch(&reference, &transcriptome).is_empty());
    }

    #[test]
    fn matrix_market_scanner_reports_non_integral_only() {
        let real_fractional = b"%%MatrixMarket matrix coordinate real general\n\
                               % comment\n3 3 2\n1 1 1.5\n2 2 4\n";
        let sample = scan_matrix_market(real_fractional).expect("fractional value");
        assert_eq!(sample.value, "1.5");

        let real_integral =
            b"%%MatrixMarket matrix coordinate real general\n3 3 2\n1 1 3.0\n2 2 4\n";
        assert!(scan_matrix_market(real_integral).is_none());

        let declared_integer = b"%%MatrixMarket matrix coordinate integer general\n3 3 2\n1 1 3\n";
        assert!(scan_matrix_market(declared_integer).is_none());

        let array_real = b"%%MatrixMarket matrix array real general\n2 2\n1.0\n2.5\n3\n4\n";
        assert_eq!(
            scan_matrix_market(array_real).expect("fractional").value,
            "2.5"
        );

        assert!(scan_matrix_market(b"not a matrix market file\n").is_none());
    }

    #[test]
    fn bam_header_parser_reads_sq_names() {
        let text = "@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:2000\n";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BAM\x01");
        bytes.extend_from_slice(&(text.len() as i32).to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
        assert_eq!(
            parse_bam_header(&bytes).expect("header"),
            vec!["chr1".to_string(), "chr2".to_string()]
        );

        assert!(parse_bam_header(b"CRAM").is_none());
        // A header cut short by the bounded read is unknown, never a partial
        // verdict — no panic, no fabricated names.
        let mut truncated = Vec::new();
        truncated.extend_from_slice(b"BAM\x01");
        truncated.extend_from_slice(&(9999i32).to_le_bytes());
        truncated.extend_from_slice(b"@SQ\tSN:chr1\n");
        assert!(parse_bam_header(&truncated).is_none());
    }

    #[test]
    fn db_declaration_recognises_star_and_kraken2_and_skips_index_builds() {
        assert_eq!(
            db_declaration("STAR --genomeDir refs/star --readFilesIn r.fq")
                .map(|d| d.dir)
                .as_deref(),
            Some("refs/star")
        );
        assert_eq!(
            db_declaration("kraken2 --db db/k2 --output out.txt")
                .map(|d| d.dir)
                .as_deref(),
            Some("db/k2")
        );
        assert!(
            db_declaration("STAR --runMode genomeGenerate --genomeDir refs/star").is_none(),
            "index construction must not be treated as a RAM load"
        );
        assert!(db_declaration("echo STAR --genomeDir refs/star").is_none());
    }

    #[test]
    fn evidence_budget_makes_further_files_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fai = dir.path().join("ref.fa.fai");
        std::fs::write(&fai, "chr1\t100\t6\t60\t61\n").expect("write");
        let mut cache = EvidenceCache::default();
        assert_eq!(cache.fasta(&fai).expect("read").len(), 1);

        // Past the aggregate budget a fresh file is unknown ...
        cache.files_read = MAX_EVIDENCE_FILES;
        let other = dir.path().join("other.fa.fai");
        std::fs::write(&other, "chr2\t100\t6\t60\t61\n").expect("write");
        assert!(cache.fasta(&other).is_none());
        // ... while an already-parsed file remains cached.
        assert_eq!(cache.fasta(&fai).expect("cached").len(), 1);
    }

    #[test]
    fn measure_directory_is_bounded_and_does_not_follow_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.bin"), vec![0u8; 16]).expect("write");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        std::fs::write(dir.path().join("sub/b.bin"), vec![0u8; 8]).expect("write");
        assert_eq!(measure_directory_bounded(dir.path()), Some(24));

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().expect("outside");
            std::fs::write(outside.path().join("huge.bin"), vec![0u8; 4096]).expect("write");
            std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).expect("symlink");
            assert_eq!(
                measure_directory_bounded(dir.path()),
                Some(24),
                "a symlinked directory must never be traversed"
            );
        }
    }

    #[test]
    fn vcf_contig_reader_parses_id_field_and_stops_at_chrom() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("g.vcf");
        std::fs::write(
            &path,
            "##fileformat=VCFv4.2\n##contig=<ID=1,length=1000>\n##contig=<ID=2>\n#CHROM\tPOS\n",
        )
        .expect("write");
        assert_eq!(
            read_vcf_contigs(&path).expect("contigs"),
            vec!["1".to_string(), "2".to_string()]
        );

        let headerless = dir.path().join("headerless.vcf");
        std::fs::write(&headerless, "#CHROM\tPOS\n1\t10\n").expect("write");
        assert!(read_vcf_contigs(&headerless).is_none());
    }
}
