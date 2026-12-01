//! Data-inspecting scientific preflight advisories (issue #1471 Waves 1–2).
//!
//! The static preflight in [`crate::scientific_preflight`] reasons about the
//! workflow definition alone. The four checks here additionally read *local
//! evidence* — small header/metadata reads, one bounded directory walk, and
//! one capped reference-checksumming pass — and every one of them is
//! **advisory** (`ADVISORY_SCI_CODES` in [`crate::scientific_catalog`]):
//!
//! - `SCI-REF-NAMING` — a reference FASTA's `.fai` contig names versus the
//!   `@SQ` names of a BAM input or the `##contig` IDs of a VCF input used by
//!   the same rule (e.g. `chr1` vs `1`).
//! - `SCI-BAM-M5` (Wave 2) — a BAM `@SQ M5` checksum that disagrees with the
//!   MD5 of the declared reference FASTA contig (uppercase bases after
//!   removing bytes outside printable ASCII, 0x21–0x7E — the SAM/htslib
//!   convention). Only contigs whose `@SQ` line carries a well-formed `M5`
//!   tag AND whose reference sequence is readable through the `.fai` index
//!   are compared; every other contig is unknown (no finding).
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
//! unreadable, non-regular (FIFO/device — a writer-less FIFO must never
//! block the preflight), placeholder-bearing, or malformed evidence source
//! yields **no finding** — never a failure, never a guess. There is no
//! network access and no write. Reads are bounded by the limits below; text
//! evidence cut short by the read cap is unknown, and an incomplete bounded
//! read (unreadable directory entry, over-cap walk) is treated as unknown.
//!
//! Shell evidence is scanned heuristically: declared inputs plus command
//! tokens outside informational `echo`/`printf` segments, shell comments,
//! and output redirections/flags — a path merely mentioned is not consumed
//! data. A tool-internal output path that is neither declared nor redirected
//! can still be inspected; the findings are advisory only.
//!
//! # Advisory-only contract
//!
//! These findings are returned by [`analyze_data_inspection_constraints`],
//! never by [`crate::scientific_preflight::analyze_scientific_constraints`],
//! so the AI contract-feedback loop (Arm C) cannot feed them back as hard
//! failures (the #1445 L3c lesson). The CLI surfaces them from `validate`,
//! `dry-run`, and `run`, always as warnings with exit 0.
//!
//! # Size note
//!
//! This module now carries four detectors plus their shared evidence cache,
//! readers, and tests and exceeds the repository's 800-line guideline. A
//! follow-up should split the shared cache/readers and each detector into
//! submodules; the split is deliberately not part of the Wave 2 change.

use crate::config::WorkflowConfig;
use crate::rule::Rule;
use crate::scientific_catalog::sci_codes;
use crate::scientific_preflight::ScientificWarning;
use md5::{Digest, Md5};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Maximum compressed / plain bytes read from one evidence file prefix.
/// `.fai` indexes, BAM headers (decompressed through [`MAX_DECOMPRESSED_BYTES`]),
/// and the first Matrix Market values live at the front of the file; evidence
/// beyond this window is unknown. VCF headers are streamed separately under
/// [`MAX_VCF_HEADER_BYTES`], so a large VCF body is never read.
pub const MAX_EVIDENCE_READ_BYTES: u64 = 1024 * 1024;

/// Maximum decompressed bytes retained from a gzip/BGZF evidence file prefix.
pub const MAX_DECOMPRESSED_BYTES: u64 = 1024 * 1024;

/// Maximum bytes streamed while looking for a VCF header terminator
/// (`#CHROM`). The header is read incrementally, so a real multi-hundred-MB
/// VCF is inspected from its front; a header that does not terminate within
/// this cap is unknown.
pub const MAX_VCF_HEADER_BYTES: usize = 4 * 1024 * 1024;

/// Maximum distinct evidence files inspected per analysis. Beyond this
/// budget every further path is unknown — a pathological workflow cannot
/// turn the advisory scan into an unbounded I/O pass. A reference reused by
/// many rules is read once.
pub const MAX_EVIDENCE_FILES: usize = 256;

/// Maximum distinct contig names retained from one evidence source.
pub const MAX_CONTIGS: usize = 10_000;

/// Maximum Matrix Market value samples inspected per matrix.
pub const MAX_MTX_VALUES: usize = 512;

/// Maximum reference bytes scanned from one contig for `SCI-BAM-M5`
/// (sequence bases plus FASTA line wrapping).
///
/// The MD5 of a contig can only be computed by reading the whole sequence, so
/// the check is deliberately capped: a reference contig requiring more than
/// this is **unknown** — no finding, never a partial-sequence digest. The
/// default covers human chr1 (249 Mbp at 60 bases per line); raise it to widen
/// coverage at a proportional one-time read cost per analysis.
pub const MAX_M5_CONTIG_BASES: u64 = 256 * 1024 * 1024;

/// Maximum reference bytes scanned in total across one analysis for
/// `SCI-BAM-M5`. Once the budget is exhausted every further contig is
/// **unknown**. Contigs already hashed are cached, so a reference reused by
/// many rules is read once.
pub const MAX_M5_TOTAL_BASES: u64 = 512 * 1024 * 1024;

/// Maximum BAM `@SQ` contigs considered per (rule, reference, BAM) pair.
/// Further contigs are unknown; this bounds the header scan and the number
/// of mismatch examples even when the header declares thousands of contigs.
pub const MAX_M5_CONTIGS: usize = 64;

/// Maximum mismatched contigs named in one `SCI-BAM-M5` finding.
pub const MAX_M5_REPORTED: usize = 3;

/// Maximum raw bytes of one FASTA line buffered while hashing a contig.
/// Real references wrap a line to tens or hundreds of bases; a wider line
/// (e.g. a whole genome on one line) is unknown rather than an unbounded
/// per-line allocation.
const MAX_FASTA_LINE_BYTES: u64 = 1024 * 1024;

/// Maximum FASTA lines processed for one contig. A valid index with very
/// short lines can otherwise turn the byte budget into hundreds of millions
/// of read-loop iterations (e.g. 1 base per line over 256 MiB); a contig
/// requiring more lines is unknown. Eight million lines still covers human
/// chr1 wrapped at 60 bases per line (~4.15 M lines).
const MAX_FASTA_LINES: u64 = 8_000_000;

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

/// Whether a token opens an output redirection (`>`, `>>`, `2>`, `&>`, …)
/// rather than naming a consumed file.
fn is_output_redirect(token: &str) -> bool {
    let stripped = token.trim_start_matches(|c: char| c.is_ascii_digit());
    stripped.starts_with('>') || stripped.starts_with("&>")
}

/// Common path-taking output flags whose value is written, not consumed.
/// Deliberately small and exact — a boolean flag such as featureCounts
/// `-O` is NOT here (its following token is a real input).
fn is_output_flag(token: &str) -> bool {
    matches!(
        token,
        "-o" | "--out"
            | "--output"
            | "-out"
            | "--out-file"
            | "--outFile"
            | "--outFileNamePrefix"
            | "--output-file"
            | "--outputFile"
            | "--outdir"
            | "--outDir"
    )
}

/// Evidence-bearing shell tokens: command-segment tokens excluding
/// informational `echo`/`printf` segments, shell comments, and
/// output-redirection targets. A path that is merely *mentioned* (echoed,
/// commented out, or written to) is not consumed data and must not become
/// evidence; declared outputs are excluded separately by the caller.
///
/// The scan is deliberately heuristic — a tool's internal output flag whose
/// path is neither declared nor redirected can still be inspected — which is
/// acceptable for an advisory check, but it keeps the obvious false-positive
/// classes silent.
fn evidence_shell_tokens(shell: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for segment in crate::scientific_preflight::shell_segments(shell) {
        let Some(command) = crate::scientific_preflight::segment_command_word(&segment) else {
            continue;
        };
        if command.eq_ignore_ascii_case("echo") || command.eq_ignore_ascii_case("printf") {
            continue;
        }
        let mut skip_next = false;
        for raw in segment.split_whitespace() {
            let token = trim_token(raw);
            if token.is_empty() {
                continue;
            }
            if token.starts_with('#') {
                break;
            }
            if skip_next {
                skip_next = false;
                continue;
            }
            if is_output_redirect(token) {
                if token.ends_with('>') {
                    skip_next = true;
                }
                continue;
            }
            if is_output_flag(token) {
                skip_next = true;
                continue;
            }
            if let Some((name, _)) = token.split_once('=')
                && is_output_flag(name)
            {
                continue;
            }
            tokens.push(token.to_string());
        }
    }
    tokens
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
        for token in evidence_shell_tokens(&expanded) {
            if output_set.contains(token.as_str()) {
                continue;
            }
            let candidate = token_path_value(&token);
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

/// Open an evidence file and reject anything that is not a regular file,
/// checking the OPEN handle (`fstat`) rather than a path stat.
///
/// On Unix the open uses `O_NONBLOCK`, so a FIFO swapped in after any
/// earlier inspection returns immediately instead of blocking for a writer
/// (the #714 hazard); the handle's metadata then rejects it. A device,
/// directory, socket, or dangling symlink is likewise unknown without any
/// read. The non-Unix path also opens first and `fstat`s the handle, but it
/// has no portable non-blocking open: a Windows named pipe supplied as
/// evidence could still block `open` before the handle check runs. That
/// residual is untested (Windows is source-compatible only in this repo).
#[cfg(unix)]
fn open_regular_file(path: &Path) -> Option<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    Some(file)
}

/// Non-Unix fallback: open first, then `fstat` the handle. There is no
/// portable non-blocking open here, so a Windows named pipe can still
/// block before the regular-file check (documented residual; untested).
#[cfg(not(unix))]
fn open_regular_file(path: &Path) -> Option<File> {
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    Some(file)
}

/// Read at most [`MAX_EVIDENCE_READ_BYTES`] from the front of a regular
/// file, reporting whether the whole file fit the window.
fn read_prefix(path: &Path) -> Option<(Vec<u8>, bool)> {
    let cap = MAX_EVIDENCE_READ_BYTES as usize;
    let file = open_regular_file(path)?;
    let mut bytes = Vec::new();
    let _ = file
        .take(MAX_EVIDENCE_READ_BYTES + 1)
        .read_to_end(&mut bytes);
    let complete = bytes.len() <= cap;
    bytes.truncate(cap);
    if bytes.is_empty() {
        None
    } else {
        Some((bytes, complete))
    }
}

fn is_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

/// Inflate a gzip/BGZF prefix. `complete` is false when the compressed
/// source was itself truncated, the decoder stopped before a clean end, or
/// the decompressed stream hit the cap.
fn gunzip_prefix(bytes: &[u8], compressed_complete: bool) -> Option<(Vec<u8>, bool)> {
    let decoder = flate2::read::MultiGzDecoder::new(std::io::Cursor::new(bytes));
    let cap = MAX_DECOMPRESSED_BYTES as usize;
    let mut out = Vec::new();
    let decoded_cleanly = decoder
        .take(MAX_DECOMPRESSED_BYTES + 1)
        .read_to_end(&mut out)
        .is_ok();
    let complete = compressed_complete && decoded_cleanly && out.len() <= cap;
    out.truncate(cap);
    if out.is_empty() {
        None
    } else {
        Some((out, complete))
    }
}

/// Read a text-ish evidence file, transparently inflating gzip/BGZF.
/// Returns lossy UTF-8 (headers are ASCII; a stray byte must not turn a
/// readable header into "unknown"). Text evidence cut short by the read cap
/// is unknown — a truncated header is never a partial verdict.
fn read_text_evidence(path: &Path) -> Option<String> {
    let (bytes, complete) = read_prefix(path)?;
    if !complete {
        return None;
    }
    let bytes = if is_gzip(&bytes) {
        let (out, decompressed_complete) = gunzip_prefix(&bytes, true)?;
        if !decompressed_complete {
            return None;
        }
        out
    } else {
        bytes
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// One row of a FASTA `.fai` index (samtools faidx format: NAME, LENGTH,
/// OFFSET, LINEBASES, LINEWIDTH).
///
/// The numeric fields are optional so a malformed row still contributes its
/// contig name to `SCI-REF-NAMING` while `SCI-BAM-M5` treats that row as
/// unknown instead of guessing an offset or length.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FaiRow {
    name: String,
    length: Option<u64>,
    offset: Option<u64>,
    line_bases: Option<u64>,
    line_width: Option<u64>,
}

/// Parse `.fai` text into rows. `None` when no contig row is present;
/// individual malformed rows keep their name with absent numeric fields.
fn parse_fai(text: &str) -> Option<Vec<FaiRow>> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let Some(name) = fields.next() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let mut next_u64 = || fields.next().and_then(|value| value.parse::<u64>().ok());
        rows.push(FaiRow {
            name: name.to_string(),
            length: next_u64(),
            offset: next_u64(),
            line_bases: next_u64(),
            line_width: next_u64(),
        });
        if rows.len() >= MAX_CONTIGS {
            break;
        }
    }
    if rows.is_empty() { None } else { Some(rows) }
}

/// Contig index rows from a FASTA `.fai` file. A truncated read is unknown.
fn read_fai_rows(path: &Path) -> Option<Vec<FaiRow>> {
    let text = read_text_evidence(path)?;
    parse_fai(&text)
}

/// One `@SQ` line from a BAM header: the sequence name and, when present,
/// the `M5` checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BamContig {
    name: String,
    m5: Option<String>,
}

/// Contigs from a BAM header (`@SQ` lines), plain or BGZF/gzip-compressed.
///
/// A file that is not BAM magic (e.g. CRAM) or whose header cannot be parsed
/// is unknown. Both the naming check and `SCI-BAM-M5` read through this one
/// parser, so the two views of a header can never drift apart.
fn read_bam_header(path: &Path) -> Option<Vec<BamContig>> {
    let (bytes, complete) = read_prefix(path)?;
    let bytes = if is_gzip(&bytes) {
        // A compressed prefix may still hold the complete header; the
        // `l_text` bound below is what decides completeness.
        gunzip_prefix(&bytes, complete)?.0
    } else {
        bytes
    };
    parse_bam_header_contigs(&bytes)
}

/// Parse the `@SQ` lines of an uncompressed BAM header.
fn parse_bam_header_contigs(bytes: &[u8]) -> Option<Vec<BamContig>> {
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
    let mut contigs = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("@SQ\t") else {
            continue;
        };
        let mut name = None;
        let mut m5 = None;
        for field in rest.split('\t') {
            if let Some(value) = field.strip_prefix("SN:")
                && name.is_none()
                && !value.is_empty()
            {
                name = Some(value.to_string());
            } else if let Some(value) = field.strip_prefix("M5:")
                && m5.is_none()
                && !value.is_empty()
            {
                m5 = Some(value.to_string());
            }
        }
        let Some(name) = name else {
            continue;
        };
        contigs.push(BamContig { name, m5 });
        if contigs.len() >= MAX_CONTIGS {
            break;
        }
    }
    if contigs.is_empty() {
        None
    } else {
        Some(contigs)
    }
}

/// Contig IDs from a VCF header (`##contig=<ID=...>`), plain or
/// gzip/BGZF-compressed.
///
/// The file is streamed to its `#CHROM` header terminator, so a real
/// multi-hundred-MB VCF is inspected from its front and never read whole.
/// A file that ends (or exceeds [`MAX_VCF_HEADER_BYTES`]) before `#CHROM`,
/// or a header with no `##contig` lines, is unknown.
fn read_vcf_contigs(path: &Path) -> Option<Vec<String>> {
    let mut file = open_regular_file(path)?;
    let mut magic = [0u8; 2];
    let read = file.read(&mut magic).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let gzip = read == 2 && magic == [0x1f, 0x8b];
    let reader: Box<dyn BufRead> = if gzip {
        Box::new(BufReader::new(flate2::read::MultiGzDecoder::new(file)))
    } else {
        Box::new(BufReader::new(file))
    };
    parse_vcf_contigs(reader, MAX_VCF_HEADER_BYTES)
}

/// Shared VCF header parser over a streaming reader.
fn parse_vcf_contigs(mut reader: impl BufRead, cap: usize) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut line = Vec::new();
    let mut scanned = 0usize;
    loop {
        line.clear();
        // Bound the per-line read itself: an unterminated header line must
        // not allocate past the window before the post-read check runs.
        let remaining = cap.saturating_sub(scanned) as u64;
        let read = reader
            .by_ref()
            .take(remaining + 1)
            .read_until(b'\n', &mut line)
            .ok()?;
        if read == 0 {
            // EOF before the header terminator: the header is incomplete.
            return None;
        }
        scanned = scanned.saturating_add(read);
        if scanned > cap {
            return None;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if text.starts_with("#CHROM") {
            break;
        }
        if let Some(rest) = text.strip_prefix("##contig=<") {
            if names.len() < MAX_CONTIGS
                && let Some(id) = rest.split(',').find_map(|field| field.strip_prefix("ID="))
            {
                let id = id.trim_matches('"').trim_end_matches('>');
                if !id.is_empty() {
                    names.push(id.to_string());
                }
            }
        } else if !text.starts_with('#') {
            // Data began before a header terminator: the header is not
            // trustworthy — unknown rather than a partial verdict.
            return None;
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

/// Compare reference and data contig names **per canonical chromosome**.
///
/// For each canonical chromosome present on both sides (`chr1`/`1`,
/// `chrM`/`MT`, …), the two sides align when they share at least one literal
/// spelling. If a common canonical chromosome has no shared spelling, its
/// `(reference, data)` spellings are a mismatch — so a `chrM`-vs-`MT` flip
/// among matching autosomes, or one reheadered contig, is still reported.
/// Non-canonical contigs (alt/decoy/random) are ignored: they are often
/// build- or provider-specific and must not create a verdict. No common
/// canonical chromosome (transcript FASTA, alt-only set, different build)
/// means unknown.
fn naming_mismatch(reference: &[String], data: &[String]) -> Vec<(String, String)> {
    let mut ref_by_canonical: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for name in reference {
        if let Some(canonical) = canonical_contig(name) {
            ref_by_canonical
                .entry(canonical)
                .or_default()
                .insert(name.as_str());
        }
    }
    let mut data_by_canonical: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for name in data {
        if let Some(canonical) = canonical_contig(name) {
            data_by_canonical
                .entry(canonical)
                .or_default()
                .insert(name.as_str());
        }
    }

    let mut pairs = Vec::new();
    for (canonical, ref_literals) in &ref_by_canonical {
        let Some(data_literals) = data_by_canonical.get(canonical) else {
            continue;
        };
        if ref_literals.intersection(data_literals).next().is_some() {
            continue;
        }
        if let (Some(r), Some(d)) = (ref_literals.iter().next(), data_literals.iter().next()) {
            pairs.push(((*r).to_string(), (*d).to_string()));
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
    let (bytes, complete) = read_prefix(path)?;
    // A non-integral value found in a bounded prefix is valid evidence; an
    // all-integral (possibly truncated) sample is never reported as proof.
    let bytes = if is_gzip(&bytes) {
        gunzip_prefix(&bytes, complete)?.0
    } else {
        bytes
    };
    scan_matrix_market(&bytes)
}

/// The identity of one reference contig's sequence: the FASTA file plus the
/// `.fai` row fields that locate and wrap the bases. Used to cache computed
/// MD5 digests within one analysis.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct M5Key {
    fasta: PathBuf,
    name: String,
    offset: u64,
    length: u64,
    line_bases: u64,
    line_width: u64,
}

/// Per-analysis cache of parsed evidence plus the aggregate read budget.
///
/// One workflow can name the same reference or index in hundreds of rules;
/// each distinct path is read once. Past [`MAX_EVIDENCE_FILES`] distinct
/// files the cache returns unknown for everything else.
#[derive(Default)]
struct EvidenceCache {
    /// Parsed `.fai` rows, keyed by the `.fai` path.
    fasta: HashMap<PathBuf, Option<Vec<FaiRow>>>,
    bam: HashMap<PathBuf, Option<Vec<BamContig>>>,
    vcf: HashMap<PathBuf, Option<Vec<String>>>,
    mtx: HashMap<PathBuf, Option<MtxSample>>,
    dir_bytes: HashMap<PathBuf, Option<u64>>,
    /// Computed reference-contig MD5 digests for `SCI-BAM-M5`.
    m5: HashMap<M5Key, Option<String>>,
    /// FASTA files whose one-time read admitted against the file budget.
    m5_files: BTreeSet<PathBuf>,
    /// Reference bases requested for hashing so far (bounded by
    /// [`MAX_M5_TOTAL_BASES`]).
    m5_bases_hashed: u64,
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

    fn fai(&mut self, path: &Path) -> Option<Vec<FaiRow>> {
        if let Some(hit) = self.fasta.get(path) {
            return hit.clone();
        }
        let value = if self.admit() {
            read_fai_rows(path)
        } else {
            None
        };
        self.fasta.insert(path.to_path_buf(), value.clone());
        value
    }

    fn bam_contigs(&mut self, path: &Path) -> Option<Vec<BamContig>> {
        if let Some(hit) = self.bam.get(path) {
            return hit.clone();
        }
        let value = if self.admit() {
            read_bam_header(path)
        } else {
            None
        };
        self.bam.insert(path.to_path_buf(), value.clone());
        value
    }

    fn bam(&mut self, path: &Path) -> Option<Vec<String>> {
        self.bam_contigs(path)
            .map(|contigs| contigs.into_iter().map(|c| c.name).collect())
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

    /// MD5 of one reference contig (uppercase printable-ASCII bases, bytes
    /// outside 0x21–0x7E removed — the SAM/htslib `samtools dict`
    /// convention), or `None` when the `.fai` row is incomplete, the contig
    /// exceeds [`MAX_M5_CONTIG_BASES`] or [`MAX_FASTA_LINES`], the aggregate
    /// [`MAX_M5_TOTAL_BASES`] budget is spent, or the FASTA cannot be read.
    /// `None` is *unknown*, never "the digest differs".
    fn m5_digest(&mut self, fasta: &Path, row: &FaiRow) -> Option<String> {
        let (Some(length), Some(offset), Some(line_bases), Some(line_width)) =
            (row.length, row.offset, row.line_bases, row.line_width)
        else {
            return None;
        };
        // Normalize the cache key: one FASTA referenced as `ref.fa` and as
        // `./ref.fa` (or via a symlink) must share one digest and one budget
        // charge. Canonicalization needs the file to exist; a missing file
        // stays keyed as written and is unknown on the read anyway.
        let fasta = std::fs::canonicalize(fasta).unwrap_or_else(|_| fasta.to_path_buf());
        let key = M5Key {
            fasta,
            name: row.name.clone(),
            offset,
            length,
            line_bases,
            line_width,
        };
        if let Some(hit) = self.m5.get(&key) {
            return hit.clone();
        }
        let value = self.hash_contig_bounded(&key);
        self.m5.insert(key, value.clone());
        value
    }

    fn hash_contig_bounded(&mut self, key: &M5Key) -> Option<String> {
        if key.line_bases == 0 {
            return None;
        }
        // Charge the raw bytes a full scan may touch: bases plus the
        // per-line wrapping gap (`LINEWIDTH - LINEBASES`). The final line is
        // usually shorter, so this is an upper bound — and a stale index
        // claiming a huge line width is rejected before any read.
        let gap = key.line_width.checked_sub(key.line_bases)?;
        let lines = key.length.div_ceil(key.line_bases);
        if lines > MAX_FASTA_LINES {
            // A very short line width would otherwise turn the byte budget
            // into hundreds of millions of read iterations: unknown.
            return None;
        }
        let scanned = key.length.saturating_add(lines.saturating_mul(gap));
        if key.length == 0 || scanned > MAX_M5_CONTIG_BASES {
            return None;
        }
        if scanned > MAX_M5_TOTAL_BASES.saturating_sub(self.m5_bases_hashed) {
            return None;
        }
        if !self.m5_files.contains(&key.fasta) {
            if !self.admit() {
                return None;
            }
            self.m5_files.insert(key.fasta.clone());
        }
        // Consume the budget BEFORE the read so a malformed index cannot
        // turn repeated failing reads into an unbounded I/O pass.
        self.m5_bases_hashed = self.m5_bases_hashed.saturating_add(scanned);
        read_contig_md5(&key.fasta, key)
    }
}

/// Read one reference contig through its `.fai` coordinates and return its
/// MD5 over uppercase bases after removing every byte outside printable
/// ASCII (`0x21..=0x7E`) — the SAM v1.6 §1.3.2 / htslib `samtools dict`
/// convention, so spaces, tabs, CR/LF, other control bytes, and high bytes
/// are all stripped before hashing. `.fai` offsets point at the first base
/// of the contig; each full line is `line_width` raw bytes carrying
/// `line_bases` sequence bases, and the final line may be shorter.
///
/// The indexed offset passes a **cheap ownership heuristic**: it must be
/// non-zero and the byte before it must be a newline. This catches a
/// misaligned stale or hand-edited `.fai` (an offset in the middle of a
/// sequence line), but it is not proof that the offset starts a record: a
/// line-aligned stale offset follows a *sequence-line* newline too and can
/// still pass. The heuristic narrows the wrong-window risk; it does not
/// eliminate it.
///
/// Returns `None` (unknown) for a malformed index (zero line bases, a line
/// narrower than its bases or too wide to buffer, fewer/more bases on a
/// full line than the index claims), an offset that fails the heuristic,
/// a truncated sequence, or an unreadable file.
fn read_contig_md5(fasta: &Path, key: &M5Key) -> Option<String> {
    if key.line_bases == 0
        || key.line_width < key.line_bases
        || key.line_width > MAX_FASTA_LINE_BYTES
    {
        return None;
    }
    let mut file = open_regular_file(fasta)?;
    if key.offset == 0 {
        // No header line can precede the first byte of the file.
        return None;
    }
    // Cheap ownership heuristic: the indexed first base must follow a
    // newline. This rejects mid-line stale offsets, but a line-aligned
    // stale offset follows a sequence-line newline too and is not
    // distinguishable from a header newline here.
    file.seek(SeekFrom::Start(key.offset - 1)).ok()?;
    let mut preceding = [0u8; 1];
    file.read_exact(&mut preceding).ok()?;
    if preceding[0] != b'\n' {
        return None;
    }
    file.seek(SeekFrom::Start(key.offset)).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Md5::new();
    let mut remaining = key.length;
    // One raw FASTA line per iteration, read up to the indexed line width.
    // Stopping at the newline (rather than assuming exactly `line_width`
    // bytes) keeps the final, possibly short line from spilling into the
    // next record; the buffer capacity is bounded by the cap above.
    let mut line: Vec<u8> = Vec::with_capacity(key.line_width as usize);
    while remaining > 0 {
        line.clear();
        let filled = reader
            .by_ref()
            .take(key.line_width)
            .read_until(b'\n', &mut line)
            .ok()?;
        if filled == 0 {
            // The FASTA ends before the index says it should: unknown.
            return None;
        }
        let mut bases_on_line = 0u64;
        for byte in &mut line {
            // SAM/htslib hash only printable ASCII; everything else is
            // stripped, not hashed.
            if !(0x21..=0x7E).contains(&*byte) {
                continue;
            }
            if remaining == 0 {
                // A base past the indexed contig length means the index and
                // the FASTA disagree: unknown, never a wrong digest.
                return None;
            }
            *byte = byte.to_ascii_uppercase();
            hasher.update([*byte]);
            remaining -= 1;
            bases_on_line += 1;
        }
        if remaining == 0 {
            // The final line may be short, but it must not carry extra
            // printable bytes past the indexed length (checked above).
            break;
        }
        if !line.ends_with(b"\n") || bases_on_line != key.line_bases {
            // A contig-continuing line must be newline-terminated and carry
            // exactly `line_bases` bases, or the index and FASTA disagree:
            // unknown.
            return None;
        }
    }
    Some(hex::encode(hasher.finalize()))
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

/// A companion path (`<path><suffix>`) beside an evidence file, e.g. the
/// `.fai` index of a reference FASTA.
fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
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
        if crate::scientific_preflight::rule_is_statically_disabled(config, rule) {
            continue;
        }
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
            let fai_path = sidecar_path(&reference.resolved, ".fai");
            let Some(reference_rows) = cache.fai(&fai_path) else {
                continue;
            };
            let reference_contigs: Vec<String> =
                reference_rows.into_iter().map(|row| row.name).collect();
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

/// Whether a value is a well-formed 32-hex-character MD5 digest. A malformed
/// `M5` tag cannot be compared, so that contig is unknown rather than a
/// mismatch.
fn is_md5_hex(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// First 12 digest characters plus an ellipsis, for a readable advisory
/// message that still names both digests.
fn truncate_digest(digest: &str) -> String {
    const KEEP: usize = 12;
    match digest.char_indices().nth(KEEP) {
        Some((index, _)) => format!("{}…", &digest[..index]),
        None => digest.to_string(),
    }
}

/// `SCI-BAM-M5`: compare a BAM header's `@SQ M5` digests with the MD5 of the
/// declared reference contig (uppercase printable-ASCII bases, everything
/// outside `0x21..=0x7E` removed — the `samtools dict` convention).
///
/// Runs only for a BAM whose header carries a well-formed `M5` tag and whose
/// reference `.fa` + `.fai` are readable; a missing tag, a missing index or
/// FASTA, a malformed index row, a contig past [`MAX_M5_CONTIG_BASES`] or
/// [`MAX_M5_TOTAL_BASES`], or a contig absent from the `.fai` is **unknown**
/// (no finding).
fn detect_bam_m5(
    config: &WorkflowConfig,
    base_dir: &Path,
    warnings: &mut Vec<ScientificWarning>,
    seen: &mut BTreeSet<(String, String, String)>,
    cache: &mut EvidenceCache,
) {
    let vars = config.config_placeholder_values();
    for rule in &config.rules {
        if crate::scientific_preflight::rule_is_statically_disabled(config, rule) {
            continue;
        }
        let tokens = collect_rule_tokens(rule, base_dir, &vars);
        let references: Vec<&TokenPath> = tokens
            .iter()
            .filter(|t| t.kind == FileKind::ReferenceFasta)
            .collect();
        let bams: Vec<&TokenPath> = tokens.iter().filter(|t| t.kind == FileKind::Bam).collect();
        if references.is_empty() || bams.is_empty() {
            continue;
        }
        for reference in references {
            let fai_display = format!("{}.fai", reference.display);
            let fai_path = sidecar_path(&reference.resolved, ".fai");
            let Some(rows) = cache.fai(&fai_path) else {
                continue;
            };
            let rows_by_name: BTreeMap<&str, &FaiRow> =
                rows.iter().map(|row| (row.name.as_str(), row)).collect();
            for bam in &bams {
                let Some(contigs) = cache.bam_contigs(&bam.resolved) else {
                    continue;
                };
                let mut considered = 0usize;
                // (contig, BAM M5 lowercased, reference MD5)
                let mut mismatches: Vec<(String, String, String)> = Vec::new();
                for contig in &contigs {
                    if considered >= MAX_M5_CONTIGS {
                        break;
                    }
                    let Some(m5) = contig.m5.as_deref() else {
                        continue;
                    };
                    if !is_md5_hex(m5) {
                        continue;
                    }
                    let Some(row) = rows_by_name.get(contig.name.as_str()) else {
                        continue;
                    };
                    considered += 1;
                    let Some(reference_md5) = cache.m5_digest(&reference.resolved, row) else {
                        continue;
                    };
                    if !reference_md5.eq_ignore_ascii_case(m5) {
                        mismatches.push((
                            contig.name.clone(),
                            m5.to_ascii_lowercase(),
                            reference_md5,
                        ));
                    }
                }
                if mismatches.is_empty() {
                    continue;
                }
                let key = (
                    rule.name.clone(),
                    reference.display.clone(),
                    bam.display.clone(),
                );
                if !seen.insert(key) {
                    continue;
                }
                let examples = mismatches
                    .iter()
                    .take(MAX_M5_REPORTED)
                    .map(|(contig, bam_m5, reference_md5)| {
                        format!(
                            "'{contig}' (BAM M5 {}, reference MD5 {})",
                            truncate_digest(bam_m5),
                            truncate_digest(reference_md5)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let unreported = mismatches.len().saturating_sub(MAX_M5_REPORTED);
                let more = if unreported > 0 {
                    format!(" and {unreported} more mismatched contig(s)")
                } else {
                    String::new()
                };
                warnings.push(ScientificWarning {
                    coercion_rule: None,
                    code: sci_codes::BAM_M5.into(),
                    rule: rule.name.clone(),
                    message: format!(
                        "BAM '{}' @SQ M5 checksum(s) disagree with the declared reference '{}' \
                         (evidence: {fai_display}): {examples}{more}. The BAM was likely \
                         aligned against a different reference build, or the reference file was \
                         replaced after alignment; reads then map to the wrong coordinates or are \
                         dropped silently.",
                        bam.display, reference.display,
                    ),
                    suggestion: "align the data against the declared reference (or declare the \
                                 reference the BAM's header was produced from); this is advisory \
                                 — the comparison uppercases printable-ASCII bases and strips \
                                 non-printable bytes and FASTA line wrapping, but a reference \
                                 edited or replaced after alignment changes the digest"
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
        if crate::scientific_preflight::rule_is_statically_disabled(config, rule) {
            continue;
        }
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
        if crate::scientific_preflight::rule_is_statically_disabled(config, rule) {
            continue;
        }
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
            "kraken2 loads its database into RAM unless --memory-mapping is used"
        };
        warnings.push(ScientificWarning {
            coercion_rule: None,
            code: sci_codes::DB_LOAD.into(),
            rule: rule.name.clone(),
            message: format!(
                "{} database '{}' is {} on disk, but the rule declares only {} memory; {load_note}. \
                 If the tool loads the whole directory into RAM, the rule may exceed its memory \
                 budget (OOM-killed or swap).",
                declaration.tool,
                declaration.dir,
                human_bytes(bytes),
                fmt_mib(memory_mb)
            ),
            suggestion: format!(
                "raise [rules.resources] memory so it exceeds the measured database size ({}), \
                 or use a mode that does not load the full directory into RAM (e.g. kraken2 \
                 --memory-mapping or a shared STAR genome load); this is advisory — the \
                 measurement never follows symlinks, and a tool that reads only part of the \
                 directory may still fit",
                human_bytes(bytes)
            ),
        });
    }
}

/// Run the four data-inspecting advisories against a workflow.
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
    // `SCI-BAM-M5` keeps its own dedupe set: the naming check can flag the
    // same (rule, reference, BAM) triple, and the two findings must not
    // suppress each other.
    let mut m5_seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut cache = EvidenceCache::default();
    detect_reference_naming(config, base_dir, &mut warnings, &mut seen, &mut cache);
    detect_bam_m5(config, base_dir, &mut warnings, &mut m5_seen, &mut cache);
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
    fn naming_mismatch_flags_per_contig_spelling_flips() {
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

        // Per-contig comparison: the flipped chromosome still fires even
        // though another canonical chromosome matches literally.
        let mixed = vec!["1".to_string(), "chr2".to_string()];
        assert_eq!(
            naming_mismatch(&reference, &mixed),
            vec![("chr1".to_string(), "1".to_string())],
            "a single reheadered contig among matching autosomes must fire"
        );

        // Partial mitochondrial flip among matching autosomes (the reviewer
        // counterexample): every chrM lookup would miss against MT.
        let ref_with_mito = vec!["chr1".to_string(), "chr2".to_string(), "chrM".to_string()];
        let data_with_mt = vec!["chr1".to_string(), "chr2".to_string(), "MT".to_string()];
        assert_eq!(
            naming_mismatch(&ref_with_mito, &data_with_mt),
            vec![("chrM".to_string(), "MT".to_string())]
        );

        // Alt/decoy contigs are provider-specific and never create a verdict.
        let ref_alt = vec!["chr1".to_string(), "chrUn_KI270442v1".to_string()];
        let data_alt = vec!["chr1".to_string(), "GL000220.1".to_string()];
        assert!(naming_mismatch(&ref_alt, &data_alt).is_empty());

        // No chromosome expected to align -> unknown, never a verdict.
        let transcriptome = vec!["ENST0001".to_string()];
        assert!(naming_mismatch(&reference, &transcriptome).is_empty());
    }

    #[test]
    fn vcf_header_streams_past_the_evidence_window() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sci_data/ref_naming_mismatch");
        assert_eq!(
            read_vcf_contigs(&root.join("big.vcf")).expect("plain >1 MiB VCF header"),
            vec!["1".to_string(), "2".to_string()],
            "a real-sized VCF body must not prevent reading its header"
        );
        assert_eq!(
            read_vcf_contigs(&root.join("big.vcf.gz"))
                .expect("gzip >1 MiB-decompressed VCF header"),
            vec!["1".to_string(), "2".to_string()],
            "gzip streaming must stop at #CHROM, not wait for the whole body"
        );
        assert!(
            read_vcf_contigs(&root.join("truncated.vcf")).is_none(),
            "a header that ends before #CHROM is unknown"
        );
    }

    #[test]
    fn vcf_header_line_reads_are_bounded_by_the_cap() {
        // A single unterminated line must not allocate past the header
        // window before the post-read cap check runs.
        let mut input: Vec<u8> = b"##contig=<ID=1>\n".to_vec();
        input.extend(std::iter::repeat_n(b'x', 64));
        assert!(
            parse_vcf_contigs(std::io::Cursor::new(input), 32).is_none(),
            "a line past the remaining window must be rejected without buffering it whole"
        );
    }

    #[test]
    fn evidence_shell_tokens_skip_mentions_comments_and_redirections() {
        let tokens = evidence_shell_tokens(
            "echo 'see bad.bam'; tool -I good.bam -o out.bam > redirect.bam \
             2> err.bam # commented.bam\nprintf 'x.bam'; tool2 < input.bam",
        );
        assert!(tokens.iter().any(|t| t == "good.bam"), "{tokens:?}");
        assert!(
            tokens.iter().any(|t| t == "input.bam"),
            "an input redirection is consumed evidence: {tokens:?}"
        );
        for absent in [
            "bad.bam",
            "out.bam",
            "redirect.bam",
            "err.bam",
            "commented.bam",
            "x.bam",
        ] {
            assert!(
                !tokens.iter().any(|t| t == absent),
                "{absent} must not be evidence: {tokens:?}"
            );
        }
    }

    #[test]
    fn text_evidence_cut_short_by_the_cap_is_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fai = dir.path().join("big.fa.fai");
        let mut content = String::from("chr1\t100\t6\t60\t61\n");
        while content.len() <= MAX_EVIDENCE_READ_BYTES as usize {
            content.push_str("chrUn_alt\t100\t6\t60\t61\n");
        }
        std::fs::write(&fai, content).expect("write");
        assert!(
            read_fai_rows(&fai).is_none(),
            "a text evidence file truncated by the read cap must be unknown"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_regular_evidence_is_unknown_without_blocking() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("matrix.mtx");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must exist on unix");
        assert!(status.success(), "mkfifo failed");
        // Would block forever on a writer-less FIFO without the regular-file
        // gate (the #714 pattern).
        assert!(read_prefix(&fifo).is_none());
        assert!(read_mtx_sample(&fifo).is_none());
    }

    #[test]
    fn directory_walk_depth_cap_is_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut current = dir.path().to_path_buf();
        for depth in 0..=MAX_DB_DEPTH {
            current = current.join(format!("d{depth}"));
            std::fs::create_dir(&current).expect("mkdir");
        }
        assert!(
            measure_directory_bounded(dir.path()).is_none(),
            "a directory tree past the depth cap is unknown"
        );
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
    fn bam_header_parser_reads_sq_names_and_m5() {
        let text = "@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:1000\tM5:2667af68a1deb5e42b7ac0c0970920bb\n\
                    @SQ\tSN:chr2\tLN:2000\n";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BAM\x01");
        bytes.extend_from_slice(&(text.len() as i32).to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
        assert_eq!(
            parse_bam_header_contigs(&bytes).expect("header"),
            vec![
                BamContig {
                    name: "chr1".to_string(),
                    m5: Some("2667af68a1deb5e42b7ac0c0970920bb".to_string()),
                },
                BamContig {
                    name: "chr2".to_string(),
                    m5: None,
                },
            ],
            "the shared parser must expose both the @SQ name and any M5 tag"
        );

        assert!(parse_bam_header_contigs(b"CRAM").is_none());
        // A header cut short by the bounded read is unknown, never a partial
        // verdict — no panic, no fabricated names.
        let mut truncated = Vec::new();
        truncated.extend_from_slice(b"BAM\x01");
        truncated.extend_from_slice(&(9999i32).to_le_bytes());
        truncated.extend_from_slice(b"@SQ\tSN:chr1\n");
        assert!(parse_bam_header_contigs(&truncated).is_none());
    }

    #[test]
    fn fai_rows_expose_numeric_columns_and_survive_malformed_rows() {
        let rows = parse_fai("chr1\t40\t20\t20\t21\nbroken\tnot-a-number\n").expect("rows");
        assert_eq!(
            rows[0],
            FaiRow {
                name: "chr1".to_string(),
                length: Some(40),
                offset: Some(20),
                line_bases: Some(20),
                line_width: Some(21),
            }
        );
        assert_eq!(rows[1].name, "broken");
        assert_eq!(rows[1].length, None, "malformed numeric fields are absent");
    }

    #[test]
    fn md5_hex_and_truncation_guards() {
        assert!(is_md5_hex("2667af68a1deb5e42b7ac0c0970920bb"));
        assert!(is_md5_hex("2667AF68A1DEB5E42B7AC0C0970920BB"));
        assert!(!is_md5_hex("2667af68"), "short values are not M5 tags");
        assert!(!is_md5_hex("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"));
        assert_eq!(
            truncate_digest("2667af68a1deb5e42b7ac0c0970920bb"),
            "2667af68a1de…"
        );
        assert_eq!(truncate_digest("short"), "short");
    }

    #[test]
    fn m5_reads_samtools_dict_convention_uppercase_without_wrapping() {
        // Ground truth from `samtools dict` (htslib 1.22.1) on this exact
        // FASTA: MD5 over the uppercase bases with bytes outside printable
        // ASCII removed. The lowercase soft-masked bases on the second line
        // must normalize.
        let dir = tempfile::tempdir().expect("tempdir");
        let fasta = dir.path().join("ref.fa");
        std::fs::write(&fasta, ">chr1\nACGTACGTAC\nGTNNacgt\n>chrM\nAACCGGTT\n")
            .expect("write fasta");
        let key = M5Key {
            fasta: fasta.clone(),
            name: "chr1".to_string(),
            offset: 6,
            length: 18,
            line_bases: 10,
            line_width: 11,
        };
        assert_eq!(
            read_contig_md5(&fasta, &key).as_deref(),
            Some("2667af68a1deb5e42b7ac0c0970920bb")
        );

        // An index row that claims more bases than the file holds is unknown.
        let truncated = M5Key {
            length: 1000,
            ..key.clone()
        };
        assert!(read_contig_md5(&fasta, &truncated).is_none());

        // A line too wide to buffer is unknown rather than an unbounded
        // per-line allocation.
        let too_wide = M5Key {
            line_bases: 10,
            line_width: MAX_FASTA_LINE_BYTES + 1,
            ..key.clone()
        };
        assert!(read_contig_md5(&fasta, &too_wide).is_none());
        let zero_line = M5Key {
            line_bases: 0,
            line_width: 1,
            ..key
        };
        assert!(read_contig_md5(&fasta, &zero_line).is_none());
    }

    #[test]
    fn m5_skips_fasta_whitespace_like_samtools_faidx() {
        // `samtools faidx` treats spaces inside a line as line padding:
        // LINEBASES counts only bases while LINEWIDTH covers the raw bytes.
        // The digest must be computed over the bases only — verified against
        // `samtools dict` (htslib 1.22.1), which reports the md5 of
        // "ACGTACGT" here.
        let dir = tempfile::tempdir().expect("tempdir");
        let fasta = dir.path().join("spaced.fa");
        std::fs::write(&fasta, ">chr1\nAC GT\nAC GT\n").expect("write fasta");
        let key = M5Key {
            fasta,
            name: "chr1".to_string(),
            offset: 6,
            length: 8,
            line_bases: 4,
            line_width: 6,
        };
        assert_eq!(
            read_contig_md5(&key.fasta, &key).as_deref(),
            Some("cc0af3a4fedb18378b4b57b98068e69f")
        );
    }

    /// md5("ACGT"), the ground truth for the tiny single-line fixtures below.
    const ACGT_MD5: &str = "f1f8f4bf413b16ad135722aa4591043e";

    fn write_bytes(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }

    fn four_base_key(fasta: &Path, offset: u64, line_width: u64) -> M5Key {
        M5Key {
            fasta: fasta.to_path_buf(),
            name: "chr1".to_string(),
            offset,
            length: 4,
            line_bases: 4,
            line_width,
        }
    }

    #[test]
    fn m5_skips_crlf_tab_control_and_high_bytes_like_htslib() {
        // SAM v1.6 §1.3.2 / htslib dict.c hash only bytes in printable ASCII
        // (0x21..=0x7E), uppercased. CRLF, tabs, vertical tabs, and high
        // bytes are stripped exactly like spaces.
        let dir = tempfile::tempdir().expect("tempdir");

        let crlf = write_bytes(dir.path(), "crlf.fa", b">chr1\r\nACGT\r\n");
        assert_eq!(
            read_contig_md5(&crlf, &four_base_key(&crlf, 7, 6)).as_deref(),
            Some(ACGT_MD5),
            "CRLF line endings must be stripped"
        );

        let tab = write_bytes(dir.path(), "tab.fa", b">chr1\nAC\tGT\n");
        assert_eq!(
            read_contig_md5(&tab, &four_base_key(&tab, 6, 6)).as_deref(),
            Some(ACGT_MD5),
            "tab bytes must be stripped"
        );

        let vtab = write_bytes(dir.path(), "vtab.fa", b">chr1\nAC\x0BGT\n");
        assert_eq!(
            read_contig_md5(&vtab, &four_base_key(&vtab, 6, 6)).as_deref(),
            Some(ACGT_MD5),
            "vertical-tab control bytes must be stripped"
        );

        let high = write_bytes(dir.path(), "high.fa", b">chr1\nAC\x80GT\n");
        assert_eq!(
            read_contig_md5(&high, &four_base_key(&high, 6, 6)).as_deref(),
            Some(ACGT_MD5),
            "high (non-ASCII) bytes must be stripped"
        );
    }

    #[test]
    fn m5_stale_or_headerless_index_offsets_are_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fasta = write_bytes(dir.path(), "ref.fa", b">chr1\nACGT\n");
        // Offset 7 points one byte into the sequence: the preceding byte is
        // a base, not a newline, so the cheap ownership heuristic rejects it.
        // (A line-aligned stale offset follows a sequence-line newline and
        // would pass the heuristic — a documented residual, not proof.)
        let stale = M5Key {
            offset: 7,
            length: 3,
            ..four_base_key(&fasta, 6, 5)
        };
        assert!(
            read_contig_md5(&fasta, &stale).is_none(),
            "a mid-line stale offset that does not follow a newline is unknown"
        );
        // Offset 0 has no preceding header line at all.
        let headerless = M5Key {
            offset: 0,
            ..four_base_key(&fasta, 6, 5)
        };
        assert!(read_contig_md5(&fasta, &headerless).is_none());
    }

    #[test]
    fn m5_cache_key_normalizes_one_fasta_spelled_two_ways() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fasta = write_bytes(dir.path(), "ref.fa", b">chr1\nACGT\n");
        let row = FaiRow {
            name: "chr1".to_string(),
            length: Some(4),
            offset: Some(6),
            line_bases: Some(4),
            line_width: Some(5),
        };
        let dotted = PathBuf::from(format!("{}/./ref.fa", dir.path().display()));
        let mut cache = EvidenceCache::default();
        let absolute_digest = cache.m5_digest(&fasta, &row).expect("absolute path");
        let dotted_digest = cache.m5_digest(&dotted, &row).expect("dotted path");
        assert_eq!(absolute_digest, dotted_digest);
        assert_eq!(
            cache.m5.len(),
            1,
            "one FASTA must share one digest cache entry"
        );
        assert_eq!(
            cache.m5_bases_hashed, 5,
            "the analysis budget must be charged once"
        );
        assert_eq!(cache.files_read, 1, "the FASTA must be admitted once");
    }

    #[test]
    fn m5_line_count_cap_is_unknown_without_reading() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fasta = write_bytes(dir.path(), "ref.fa", b">chr1\nACGT\n");
        // 8M+1 one-base lines would fit the 256 MiB byte budget but exceed
        // the line cap; the reject happens before any read or budget charge.
        let row = FaiRow {
            name: "chr1".to_string(),
            length: Some(MAX_FASTA_LINES + 1),
            offset: Some(6),
            line_bases: Some(1),
            line_width: Some(2),
        };
        let mut cache = EvidenceCache::default();
        assert!(cache.m5_digest(&fasta, &row).is_none());
        assert_eq!(
            cache.m5_bases_hashed, 0,
            "a line-cap reject must not consume the byte budget"
        );
    }

    #[test]
    fn m5_reads_one_base_per_line_and_a_line_at_the_buffer_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        // A pathological but valid 1-base-per-line wrapping.
        let one_per_line = write_bytes(dir.path(), "one.fa", b">chr1\nA\nC\nG\nT\n");
        assert_eq!(
            read_contig_md5(
                &one_per_line,
                &M5Key {
                    fasta: one_per_line.clone(),
                    name: "chr1".to_string(),
                    offset: 6,
                    length: 4,
                    line_bases: 1,
                    line_width: 2,
                }
            )
            .as_deref(),
            Some(ACGT_MD5)
        );

        // A line exactly at the 1 MiB buffer cap is readable; one byte wider
        // is unknown (the cap check runs before opening the file).
        let bases = MAX_FASTA_LINE_BYTES - 1;
        let mut content = Vec::with_capacity(6 + bases as usize + 1);
        content.extend_from_slice(b">chr1\n");
        content.extend(std::iter::repeat_n(b'A', bases as usize));
        content.push(b'\n');
        let wide = write_bytes(dir.path(), "wide.fa", &content);
        let at_cap = M5Key {
            fasta: wide.clone(),
            name: "chr1".to_string(),
            offset: 6,
            length: bases,
            line_bases: bases,
            line_width: MAX_FASTA_LINE_BYTES,
        };
        let digest = read_contig_md5(&wide, &at_cap).expect("a line at the cap is readable");
        assert_eq!(digest.len(), 32);
        let too_wide = M5Key {
            line_width: MAX_FASTA_LINE_BYTES + 1,
            ..at_cap
        };
        assert!(read_contig_md5(&wide, &too_wide).is_none());
    }

    #[test]
    fn m5_over_cap_over_budget_or_unreadable_is_unknown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fasta = dir.path().join("ref.fa");
        std::fs::write(&fasta, ">chr1\nACGT\n").expect("write fasta");
        let row = |length: u64| FaiRow {
            name: "chr1".to_string(),
            length: Some(length),
            offset: Some(6),
            line_bases: Some(4),
            line_width: Some(5),
        };

        let mut cache = EvidenceCache::default();
        assert_eq!(
            cache.m5_digest(&fasta, &row(4)).as_deref(),
            Some("f1f8f4bf413b16ad135722aa4591043e")
        );

        // A contig longer than the per-contig cap is never hashed.
        assert!(
            cache
                .m5_digest(&fasta, &row(MAX_M5_CONTIG_BASES + 1))
                .is_none(),
            "an over-cap contig is unknown"
        );
        // A spent aggregate budget makes every further contig unknown.
        let mut spent = EvidenceCache {
            m5_bases_hashed: MAX_M5_TOTAL_BASES,
            ..EvidenceCache::default()
        };
        assert!(spent.m5_digest(&fasta, &row(4)).is_none());
        // A row located past its own file is unknown, not a failed read.
        let past_eof = FaiRow {
            offset: Some(1_000_000),
            ..row(4)
        };
        assert!(
            EvidenceCache::default()
                .m5_digest(&fasta, &past_eof)
                .is_none()
        );
        // Missing FASTA is unknown.
        assert!(
            EvidenceCache::default()
                .m5_digest(&dir.path().join("absent.fa"), &row(4))
                .is_none()
        );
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
        assert_eq!(cache.fai(&fai).expect("read").len(), 1);

        // Past the aggregate budget a fresh file is unknown ...
        cache.files_read = MAX_EVIDENCE_FILES;
        let other = dir.path().join("other.fa.fai");
        std::fs::write(&other, "chr2\t100\t6\t60\t61\n").expect("write");
        assert!(cache.fai(&other).is_none());
        // ... while an already-parsed file remains cached.
        assert_eq!(cache.fai(&fai).expect("cached").len(), 1);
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
