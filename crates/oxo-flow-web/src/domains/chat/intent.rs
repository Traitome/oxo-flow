//! Deterministic intent routing for the chat surface (issue #1040 P2-4).
//!
//! The chat page is advertised as an "AI copilot chat", but every message
//! used to be forced through the pipeline generator: a turn like
//! `"Reply with the single word OK."` burned a full workflow-generation run
//! (163 s in the audit) and returned a DNA-seq pipeline with no
//! conversational text at all.
//!
//! Routing is a keyword/pattern classifier, deliberately NOT a model call:
//! chat is the cheapest surface, and spending a second completion just to
//! decide whether the first one should run would double the token cost of
//! every request. The heuristics are conservative in the direction the
//! product needs — an imperative that plausibly asks for a workflow goes to
//! generation — while obvious conversational turns (greetings, questions
//! that ask for an explanation, meta-instructions like "reply with OK") do
//! not. An explicit run scope or attached data always wins: those requests
//! need the tool loop regardless of phrasing.
//!
//! The classifier lives beside its only caller (the chat domain) so the two
//! chat routes share one decision; pipeline generation itself remains in
//! [`super::service`].

use super::types::ChatContext;

/// What the caller is asking the chat surface for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMode {
    /// Answer conversationally in plain text; no workflow generation.
    Chat,
    /// Run the pipeline-generation agent (validated `.oxoflow` TOML).
    Pipeline,
}

impl ChatMode {
    /// The value carried in the API `mode` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Pipeline => "pipeline",
        }
    }
}

/// Words that name the engine's own artifacts and environment vocabulary.
/// These are pipeline intent on their own ("WGS variant calling workflow").
/// Product names are deliberately NOT here — see [`PRODUCT_NAMES`].
const PIPELINE_ARTIFACTS: &[&str] = &[
    "pipeline",
    "pipelines",
    "workflow",
    "workflows",
    "toml",
    "rule",
    "rules",
    "dag",
    "wildcard",
    "wildcards",
    "samplesheet",
    "sample-sheet",
    "conda",
    "mamba",
    "pixi",
    "docker",
    "singularity",
    "apptainer",
    "slurm",
    "checkpoint",
    "provenance",
    "depends",
    "depends_on",
    "dry-run",
    "lint",
];

/// Names of the product itself. A bare product name is a question ABOUT the
/// tool ("what is oxo-flow?"), not a request to generate a workflow: it
/// counts as pipeline intent only when it co-occurs with a workflow
/// artifact or a generation cue, and an interrogative turn that mentions the
/// product routes to chat unless it carries an imperative generation cue
/// ("generate an oxo-flow workflow for X").
const PRODUCT_NAMES: &[&str] = &["oxoflow", "oxo-flow"];

/// Production imperatives that ask to build or translate a workflow.
/// Deliberately narrower than [`ACTION_VERBS`]: usage/ops verbs ("install",
/// "configure", "run", "update") describe questions about the product, not
/// generation requests.
const GENERATION_CUES: &[&str] = &[
    "build",
    "create",
    "design",
    "generate",
    "write",
    "make",
    "construct",
    "scaffold",
    "draft",
    "produce",
    "develop",
    "implement",
    "automate",
    "port",
    "migrate",
    "convert",
    "translate",
];

/// Weak operational verbs. On their own they describe using or inspecting
/// existing work ("run oxo-flow", "show me my data") — they imply generation
/// only next to an actual workflow artifact and a non-interrogative message.
const WEAK_VERBS: &[&str] = &["run", "execute", "update", "edit", "add", "show"];

/// Assays, file formats, and tools. A message naming one of these is
/// describing work the engine exists to run.
const OMICS_TERMS: &[&str] = &[
    "rna-seq",
    "rnaseq",
    "rna",
    "dna-seq",
    "dnaseq",
    "wgs",
    "wes",
    "chip-seq",
    "chipseq",
    "atac-seq",
    "atacseq",
    "scrna",
    "scrna-seq",
    "single-cell",
    "transcriptome",
    "transcriptomic",
    "variant",
    "variants",
    "germline",
    "somatic",
    "snv",
    "snvs",
    "indel",
    "indels",
    "alignment",
    "alignments",
    "differential",
    "expression",
    "quantification",
    "assembly",
    "annotation",
    "metagenomics",
    "metagenome",
    "microbiome",
    "proteomics",
    "spatial",
    "sequencing",
    "seq",
    "fastq",
    "fq",
    "fasta",
    "bam",
    "cram",
    "vcf",
    "bcf",
    "gtf",
    "gff",
    "hg38",
    "grch38",
    "mm10",
    "genome",
    "fastqc",
    "multiqc",
    "fastp",
    "trimmomatic",
    "cutadapt",
    "bwa",
    "bwa-mem2",
    "hisat2",
    "bowtie",
    "bowtie2",
    "salmon",
    "kallisto",
    "featurecounts",
    "htseq",
    "samtools",
    "bcftools",
    "gatk",
    "picard",
    "markduplicates",
    "cellranger",
    "seurat",
    "scanpy",
    "macs2",
    "deeptools",
    "kraken2",
    "metaphlan",
    "qiime2",
    "dada2",
    "nextflow",
    "snakemake",
    "nf-core",
    "spades",
    "megahit",
    "prokka",
    "abricate",
    "trinity",
    "stringtie",
    "minimap2",
    "nanopore",
    "pacbio",
    "illumina",
    "10x",
];

/// Generic words that only imply a pipeline when paired with an action
/// ("run my samples", "make it 8 threads"); on their own they are chat
/// topics ("is my run done?").
const WEAK_TERMS: &[&str] = &[
    "data",
    "dataset",
    "datasets",
    "file",
    "files",
    "sample",
    "samples",
    "run",
    "runs",
    "job",
    "jobs",
    "step",
    "steps",
    "task",
    "tasks",
    "node",
    "nodes",
    "assay",
    "experiment",
    "threads",
    "thread",
    "cpu",
    "cpus",
    "memory",
    "resource",
    "resources",
    "parameter",
    "parameters",
    "config",
    "configuration",
];

/// Imperatives that ask the engine to do something. Presence alone is not
/// enough — the message must also carry pipeline vocabulary.
const ACTION_VERBS: &[&str] = &[
    "build",
    "create",
    "design",
    "generate",
    "write",
    "make",
    "construct",
    "convert",
    "translate",
    "import",
    "run",
    "execute",
    "diagnose",
    "debug",
    "fix",
    "optimize",
    "optimise",
    "add",
    "modify",
    "edit",
    "update",
    "configure",
    "setup",
    "resume",
    "validate",
    "lint",
    "scaffold",
    "draft",
    "produce",
    "develop",
    "implement",
    "automate",
    "port",
    "migrate",
    "replace",
    "analyze",
    "analyse",
    "process",
    "align",
    "map",
    "quantify",
    "assemble",
    "annotate",
    "trim",
    "filter",
    "merge",
    "sort",
    "index",
    "call",
    "tune",
    "increase",
    "decrease",
    "reduce",
    "set",
    "rerun",
    "restart",
    "submit",
    "install",
    "extract",
    "export",
    "continue",
    "remove",
    "delete",
    "change",
    "switch",
    "enable",
    "disable",
    "include",
    "exclude",
];

/// Run-diagnosis vocabulary. Any of these next to a run/job/rule word means
/// the caller needs the tool loop (run status, logs), not small talk.
const DIAGNOSIS_TERMS: &[&str] = &[
    "diagnose",
    "debug",
    "troubleshoot",
    "failure",
    "failed",
    "fail",
    "fails",
    "error",
    "errors",
    "crash",
    "crashed",
    "stderr",
    "traceback",
    "exit",
];

/// The context a diagnosis term must attach to.
const DIAGNOSIS_CONTEXT: &[&str] = &[
    "run",
    "runs",
    "rule",
    "rules",
    "step",
    "steps",
    "job",
    "jobs",
    "pipeline",
    "workflow",
    "process",
    "execution",
    "task",
    "node",
    "sample",
    "samples",
];

const GREETING_TOKENS: &[&str] = &[
    "hi", "hello", "hey", "thanks", "thank", "thx", "cheers", "bye", "goodbye",
];

const QUESTION_PREFIXES: &[&str] = &[
    "what ",
    "what's ",
    "whats ",
    "why ",
    "how ",
    "who ",
    "when ",
    "where ",
    "which ",
    "is ",
    "are ",
    "was ",
    "were ",
    "do ",
    "does ",
    "did ",
    "can ",
    "could ",
    "should ",
    "would ",
    "will ",
    "explain",
    "describe",
    "define",
    "tell me",
    "difference between ",
    "is it ",
    "are there ",
];

/// Leading words that mark a question. Used for the interrogative override:
/// a question-shaped turn is chat unless it is imperative-shaped.
const INTERROGATIVE_STARTS: &[&str] = &[
    "what", "whats", "why", "how", "who", "when", "where", "which", "is", "are", "was", "were",
    "do", "does", "did", "can", "could", "should", "would", "will", "explain", "describe",
    "define", "tell",
];

/// Small-talk phrases that are chat even when they mention an artifact
/// ("thanks, that pipeline was great"). A co-occurring action verb disables
/// this short-circuit so "thanks, build an RNA-seq pipeline" still routes
/// to generation.
const SMALL_TALK_PHRASES: &[&str] = &[
    "how are you",
    "who are you",
    "what can you do",
    "what are you",
    "good morning",
    "good afternoon",
    "good evening",
    "nice to meet",
    "thank you",
];

/// Classify a chat message.
///
/// Precedence (first match wins):
///
/// 1. explicit run scope or attached data → generation;
/// 2. run-diagnosis vocabulary next to a run/rule/job word → generation
///    (the diagnosis tools live in the agent loop);
/// 3. pure small talk → chat;
/// 4. no pipeline vocabulary at all → chat;
/// 5. an interrogative-shaped turn that is NOT imperative-shaped → chat,
///    even when it names pipeline vocabulary or the product
///    ("How do I build a pipeline?", "Can you explain how to build a
///    pipeline?", "Does oxo-flow update automatically?");
/// 6. otherwise → generation ("Build me a pipeline…", "generate an
///    oxo-flow workflow for X", "Can you build a pipeline for me?").
pub fn classify_message(
    message: &str,
    context: Option<&ChatContext>,
    run_scoped: bool,
) -> ChatMode {
    if run_scoped || context_requests_generation(context) {
        return ChatMode::Pipeline;
    }

    let normalized_text = normalize(message);
    let normalized = strip_leading_politeness(&normalized_text);
    if normalized.is_empty() {
        return ChatMode::Chat;
    }
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    let has_action = contains_any(&tokens, ACTION_VERBS);
    // Weak operational verbs ("run", "show", "update", …) do not count as
    // the action that upgrades weak vocabulary on their own.
    let has_strong_action = ACTION_VERBS
        .iter()
        .any(|verb| tokens.contains(verb) && !WEAK_VERBS.contains(verb));
    let has_artifact = contains_any(&tokens, PIPELINE_ARTIFACTS);
    let has_omics = contains_any(&tokens, OMICS_TERMS);
    let has_weak = contains_any(&tokens, WEAK_TERMS);
    let has_product = contains_any(&tokens, PRODUCT_NAMES);

    if is_run_diagnosis(&tokens) {
        return ChatMode::Pipeline;
    }
    if is_small_talk(normalized, &tokens) && !has_action {
        return ChatMode::Chat;
    }

    // "run a pipeline" is a generation request; a bare "run" is not. Product
    // names only imply generation when paired with a production cue or an
    // actual workflow artifact ("oxo-flow workflow").
    let has_generation_cue = contains_any(&tokens, GENERATION_CUES)
        || (contains_any(&tokens, &["run", "execute"]) && has_artifact);
    let product_is_pipeline_intent = has_product && (has_generation_cue || has_artifact);

    // Weak vocabulary only counts when the caller asks to do something with
    // a strong action verb ("analyze my data"); a bare "run my samples" or
    // "my data looks odd" is a chat turn.
    let has_pipeline_vocabulary =
        has_artifact || has_omics || (has_weak && has_strong_action) || product_is_pipeline_intent;
    if !has_pipeline_vocabulary {
        return ChatMode::Chat;
    }

    // An explanation/usage question is chat even when it names workflow
    // vocabulary or the product. Imperative-shaped turns ("Build me a
    // pipeline?", "Can you build one for me?") still generate.
    let interrogative = is_interrogative(message, normalized);
    let imperative = is_imperative_shaped(normalized, &tokens);
    if interrogative && !imperative {
        return ChatMode::Chat;
    }

    ChatMode::Pipeline
}

/// Attached data is an explicit request to analyze it — generation, not
/// conversation, regardless of the message wording.
fn context_requests_generation(context: Option<&ChatContext>) -> bool {
    let Some(ctx) = context else {
        return false;
    };
    let has_paths = ctx
        .data_paths
        .as_ref()
        .is_some_and(|paths| !paths.is_empty());
    let has_samplesheet = ctx
        .samplesheet
        .as_ref()
        .is_some_and(|sheet| !sheet.trim().is_empty());
    has_paths || has_samplesheet
}

/// Lowercase and turn punctuation into separators while keeping the
/// characters that carry meaning in this vocabulary (`-`, `_`, `{`, `}`,
/// `.`, digits), so `RNA-seq` and `{sample}` survive tokenization.
fn normalize(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for ch in message.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '{' | '}' | '.') {
            out.push(ch);
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strip leading politeness markers so they neither mark a question nor mask
/// an imperative: "please build a pipeline" is generation, while "please
/// explain how to build a pipeline" is a question (the marker itself is not
/// an interrogative word).
fn strip_leading_politeness(mut normalized: &str) -> &str {
    while let Some(rest) = normalized.strip_prefix("please ") {
        normalized = rest;
    }
    normalized
}

fn contains_any(tokens: &[&str], terms: &[&str]) -> bool {
    terms.iter().any(|term| tokens.contains(term))
}

fn is_run_diagnosis(tokens: &[&str]) -> bool {
    contains_any(tokens, DIAGNOSIS_TERMS) && contains_any(tokens, DIAGNOSIS_CONTEXT)
}

fn is_small_talk(normalized: &str, tokens: &[&str]) -> bool {
    let padded = format!(" {normalized} ");
    GREETING_TOKENS
        .iter()
        .any(|greeting| tokens.contains(greeting))
        || SMALL_TALK_PHRASES
            .iter()
            .any(|phrase| padded.contains(&format!(" {phrase} ")))
}

fn is_question(normalized: &str) -> bool {
    let mut prefixed = String::with_capacity(normalized.len() + 1);
    prefixed.push_str(normalized);
    prefixed.push(' ');
    QUESTION_PREFIXES
        .iter()
        .any(|prefix| prefixed.starts_with(prefix))
}

/// Interrogative shape: a trailing question mark, a question-word prefix
/// ("what/how/does/can/explain/tell me…"), or a leading interrogative word
/// not at the very start of the original sentence ("In one sentence, what is
/// oxo-flow?").
fn is_interrogative(message: &str, normalized: &str) -> bool {
    if message.trim_end().ends_with('?') || is_question(normalized) {
        return true;
    }
    normalized
        .split_whitespace()
        .next()
        .is_some_and(|first| INTERROGATIVE_STARTS.contains(&first))
}

/// Imperative shape: the message LEADS with a production verb ("build me a
/// pipeline", "generate an oxo-flow workflow") or explicitly asks for the
/// work ("… for me"). A trailing `?` on such a message does not turn it into
/// an explanation question. Usage verbs (run/show/update/add/edit) are
/// deliberately not leads: "run oxo-flow" stays chat.
fn is_imperative_shaped(normalized: &str, tokens: &[&str]) -> bool {
    let leads_with_production_verb = tokens
        .first()
        .is_some_and(|first| GENERATION_CUES.contains(first));
    if leads_with_production_verb {
        return true;
    }
    let padded = format!(" {normalized} ");
    padded.contains(" for me ") || padded.contains(" for us ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(message: &str) -> ChatMode {
        classify_message(message, None, false)
    }

    #[test]
    fn issue_example_reply_with_ok_is_chat() {
        // The exact turn from issue #1040 P2-4: it took 163 s and returned
        // a DNA-seq pipeline.
        assert_eq!(classify("Reply with the single word OK."), ChatMode::Chat);
    }

    #[test]
    fn greetings_and_small_talk_are_chat() {
        for message in [
            "hello",
            "Hi there!",
            "thanks, that pipeline was great",
            "who are you?",
            "what can you do",
            "good morning",
            "OK",
        ] {
            assert_eq!(classify(message), ChatMode::Chat, "message: {message}");
        }
    }

    #[test]
    fn explanation_questions_are_chat() {
        for message in [
            "What is FastQC?",
            "Explain what a pipeline is",
            "How does STAR alignment work?",
            "What is a DAG?",
            "What is a pipeline?",
            "Tell me about variant calling",
            "What is the difference between STAR and HISAT2?",
            "Can you explain RNA-seq quantification?",
            // A question phrased around building/explaining is still a
            // question: the interrogative override wins over the action
            // verb unless the message is imperative-shaped.
            "How do I build a pipeline for scRNA-seq?",
            "Can you explain how to build a pipeline?",
        ] {
            assert_eq!(classify(message), ChatMode::Chat, "message: {message}");
        }
    }

    #[test]
    fn interrogatives_are_chat_unless_imperative_shaped() {
        for message in [
            "Can oxo-flow edit workflows?",
            "Does oxo-flow update automatically?",
            "Can you build a pipeline?",
            "Can you run my workflow?",
        ] {
            assert_eq!(classify(message), ChatMode::Chat, "message: {message}");
        }
        // Leading production verb or an explicit "for me" keeps generation.
        for message in [
            "Build me a pipeline?",
            "Can you build a pipeline for me?",
            "Generate an oxo-flow workflow for me",
        ] {
            assert_eq!(classify(message), ChatMode::Pipeline, "message: {message}");
        }
    }

    #[test]
    fn leading_politeness_is_transparent() {
        // "please" is not an interrogative marker and must not mask an
        // imperative (regression: it was in QUESTION_PREFIXES).
        for message in [
            "Please build me a pipeline",
            "Please build a pipeline",
            "Please generate an oxo-flow workflow",
            "Please create a workflow for scRNA-seq",
            "Please run my workflow",
            "Please update my workflow",
            "Please build me a pipeline?",
        ] {
            assert_eq!(classify(message), ChatMode::Pipeline, "message: {message}");
        }
        for message in [
            "Please explain how to build a pipeline",
            "Please",
            "Please?",
            "Please help me",
        ] {
            assert_eq!(classify(message), ChatMode::Chat, "message: {message}");
        }
    }

    #[test]
    fn weak_verbs_need_a_workflow_artifact() {
        // run/execute/update/edit/add/show are usage verbs: without a
        // workflow artifact they describe using the product, not generating.
        for message in [
            "run oxo-flow",
            "I want to run oxo-flow",
            "run my samples",
            "show me my data",
            "update oxo-flow",
        ] {
            assert_eq!(classify(message), ChatMode::Chat, "message: {message}");
        }
        // With an artifact (and no question shape) they are pipeline work.
        for message in [
            "run my oxo-flow workflow",
            "update my workflow",
            "show my workflow",
            "edit my workflow",
        ] {
            assert_eq!(classify(message), ChatMode::Pipeline, "message: {message}");
        }
    }

    #[test]
    fn product_questions_are_chat() {
        // A bare product name used to count as pipeline vocabulary, so these
        // turns burned a full generation run (the "what is oxo-flow?" bug).
        for message in [
            "In one sentence, what is oxo-flow?",
            "What is oxo-flow?",
            "How do I install oxo-flow?",
            "Does oxo-flow support Docker?",
            "Does oxo-flow update automatically?",
            "Can oxo-flow edit workflows?",
            "Tell me about oxo-flow",
            "Explain oxoflow",
            "oxo-flow",
            "oxoflow",
        ] {
            assert_eq!(classify(message), ChatMode::Chat, "message: {message}");
        }
    }

    #[test]
    fn product_generation_requests_still_route_to_generation() {
        for message in [
            "generate an oxo-flow workflow for paired-end RNA-seq",
            "Build an oxo-flow pipeline that counts reads with samtools flagstat",
            "Create an oxoflow workflow for trimming",
            "Convert this workflow to oxo-flow",
        ] {
            assert_eq!(classify(message), ChatMode::Pipeline, "message: {message}");
        }
    }

    #[test]
    fn pipeline_requests_route_to_generation() {
        for message in [
            "Build an RNA-seq pipeline with STAR and featureCounts",
            "Build me a pipeline that counts reads with samtools flagstat",
            "run fastqc on my samples",
            "Design a WGS germline variant calling workflow",
            "convert this nextflow workflow to oxo-flow",
            "make a FASTQ QC pipeline",
            "add a rule to my workflow for MultiQC",
            "oxo-flow workflow",
            "Give me a minimal TOML workflow",
            "make it 8 threads",
            "analyze my data",
            "ChIP-seq peak calling with MACS2",
            "RNA-seq",
        ] {
            assert_eq!(classify(message), ChatMode::Pipeline, "message: {message}");
        }
    }

    #[test]
    fn run_diagnosis_routes_to_generation_even_as_a_question() {
        for message in [
            "why did my run fail?",
            "diagnose the failed rule",
            "debug this job error",
        ] {
            assert_eq!(classify(message), ChatMode::Pipeline, "message: {message}");
        }
        // Without a run/job/rule context, the same words are chat.
        assert_eq!(classify("what is an error?"), ChatMode::Chat);
    }

    #[test]
    fn run_scope_forces_generation() {
        assert_eq!(
            classify_message("what does this mean?", None, true),
            ChatMode::Pipeline
        );
    }

    #[test]
    fn attached_data_forces_generation() {
        let context = ChatContext {
            data_paths: Some(vec!["/data/sample1.fastq".into()]),
            samplesheet: None,
            intent: Some("dashboard".into()),
        };
        assert_eq!(
            classify_message("what can I do with this?", Some(&context), false),
            ChatMode::Pipeline
        );
    }

    #[test]
    fn page_context_hint_does_not_force_generation() {
        // The SPA always sends the page name as `context.intent`; it must
        // never turn every chat turn into a pipeline request.
        let context = ChatContext {
            data_paths: None,
            samplesheet: None,
            intent: Some("dashboard".into()),
        };
        assert_eq!(
            classify_message("Reply with the single word OK.", Some(&context), false),
            ChatMode::Chat
        );
    }

    #[test]
    fn empty_message_is_chat() {
        assert_eq!(classify(""), ChatMode::Chat);
        assert_eq!(classify("   "), ChatMode::Chat);
    }

    #[test]
    fn mode_labels_match_the_api_contract() {
        assert_eq!(ChatMode::Chat.as_str(), "chat");
        assert_eq!(ChatMode::Pipeline.as_str(), "pipeline");
    }
}
