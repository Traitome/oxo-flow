//! Execution-time placeholder gate (issue #1078 F2).
//!
//! Engine placeholders are a closed vocabulary: every one of them resolves
//! to a value for an executing rule. A token that survives rendering
//! therefore means the rule never got a value for it, and the shell is
//! about to receive the literal brace text — live: an unexpanded per-sample
//! rule ran TRUST4 with `{meta.bam_genomic}` as its BAM path, and the tool
//! failed on a file that never existed.
//!
//! The gate is deliberately conservative about what counts as a
//! placeholder:
//!
//! - `${...}` is shell parameter syntax, not engine syntax, and is left
//!   alone (F7: rule shells legitimately use `${#parts[@]}`,
//!   `${ch##*.clones_}`, `{ ...; }` groups).
//! - `\{...}` is an escaped literal brace.
//! - Bare tokens must match the engine's fan-out vocabulary
//!   ([`FAN_OUT_TOKENS`]); brace expansion and awk programs never match.
//! - Namespaced tokens must use one of the engine namespaces
//!   (`meta.`, `config.`, `params.`, `input`/`output`, `wildcard.`,
//!   `values.`).
//!
//! Callers strip shell comments before scanning (comments are prose, not
//! executed code).

/// Bare engine placeholders that must have a binding for every executing
/// rule. One list feeds both the render-time warning (so `dry-run`/`debug`
/// still surface the finding) and the execution-time gate; it cannot drift
/// the way hand-copied pairs did.
pub const FAN_OUT_TOKENS: &[&str] = &[
    "sample",
    "group",
    "pair_id",
    "experiment",
    "control",
    "tumor",
    "normal",
    "log",
    "threads",
    "memory",
    "effective_threads",
    "effective_memory_mb",
    "chunks",
];

/// Which engine namespace a surviving token belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceholderClass {
    /// A per-instance binding (`{sample}`, `{group}`, `{input…}`,
    /// `{wildcard.*}`, `{values.*}`, `{log}`, `{threads}`, …). A survivor
    /// means the rule never expanded or the token was never declared.
    FanOut,
    /// `{meta.<column>}` with no metadata row bound. A one-row metadata
    /// table resolves before this point (the supported constant read); a
    /// multi-row table with no sample-like binding leaves the token here.
    Meta,
    /// `{input…}` / `{output…}` namespace token left unsubstituted.
    Io,
    /// `{config.<key>}` whose key has no value.
    Config,
    /// `{params.<key>}` the rule does not declare.
    Params,
}

impl PlaceholderClass {
    /// Stable label for diagnostics and tests.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FanOut => "fan-out",
            Self::Meta => "meta",
            Self::Io => "input/output",
            Self::Config => "config",
            Self::Params => "params",
        }
    }
}

/// One engine placeholder that reached the rendered command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalePlaceholder {
    pub class: PlaceholderClass,
    /// The token exactly as the shell would receive it, braces included
    /// (e.g. `{meta.bam_genomic}`).
    pub token: String,
}

/// Reserved engine placeholders the engine substitutes only from a RULE
/// DECLARATION (`{log}` from `log =`, `{memory}` from `memory =`, and
/// `{chunks}` only inside a transform combine stage), with the fix that
/// actually resolves them (issue #1463 F1).
///
/// This generic form is for surfaces that only know the surviving token —
/// the execution-time gate's fix hint and the render-time warning. The
/// static E024 check uses [`reserved_placeholder_check`], which also knows
/// WHERE the token appeared (a declaration only helps on rendered command
/// text; `envvars`/parameter/output values are never substituted).
#[must_use]
pub fn reserved_placeholder_fix(token: &str) -> Option<&'static str> {
    let name = token
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))?;
    if name == "log" || name.starts_with("log[") {
        return Some(
            "`{log}` and `{log[0]}` resolve from the rule's `log` field, and only in rendered \
             command text — use `{log}` with `log = \"logs/<rule>.log\"` declared, and keep the \
             token out of environment-variable values, input paths, parameter values, and \
             output paths (which are never placeholder-rendered)",
        );
    }
    if name == "memory" {
        return Some(
            "`{memory}` resolves from the rule's `memory = \"8G\"` (or \
             `[rules.resources] memory` / `[defaults] memory`) declaration, and only in \
             rendered command text — declare it there and keep the token out of \
             environment-variable values, input paths, parameter values, and output paths",
        );
    }
    if name == "chunks" {
        return Some(
            "`{chunks}` is injected only into a transform combine shell — move the command \
             into `[rules.transform.combine]`, or remove the placeholder",
        );
    }
    None
}

/// Where a reserved placeholder was found. Whether a rule declaration can
/// bind the token depends on the surface (issue #1463 review F1): rendered
/// command text substitutes `{log}`/`{memory}`, while `envvars` values,
/// string parameter values, and output paths never receive those
/// substitutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedSurface {
    /// Text rendered by `render_shell_command` and scanned by the
    /// execution-time gate: the shell, a script path, lifecycle hooks,
    /// the `log` path, and a transform map shell.
    Rendered,
    /// The `log` field itself. The renderer deliberately keeps a
    /// self-referential `log` path literal (recursion guard), so `{log}`
    /// there survives into the gated command.
    LogPath,
    /// The `benchmark` path: rendered like [`Self::Rendered`] but never
    /// values-namespace-expanded by the fan-out pass (review of #1477).
    BenchmarkPath,
    /// A transform combine shell — the ONE place `{chunks}` is injected.
    CombineShell,
    /// An `envvars` value: wildcard-expanded, then exported into the gated
    /// command line without the rendered-command substitutions.
    EnvValue,
    /// An output pattern: the output-path gate rejects any surviving token
    /// unconditionally, so no declaration can bind one here.
    OutputPath,
    /// An input pattern interpolated by `{input}`/`{input[N]}`/`{input.key}`
    /// in a rendered command. Input substitution happens AFTER the
    /// `{log}`/`{memory}` replacements, so a reserved token inside the
    /// pattern always survives into the gated command.
    InputPath,
    /// A string parameter value interpolated through `{params.<key>}`
    /// AFTER placeholder resolution, so a reserved token in it always
    /// survives.
    ParameterValue,
}

impl ReservedSurface {
    /// Whether the fan-out pass applies `expand_values_namespace` to this
    /// surface (review of issue #1477).
    ///
    /// Commands and paths the fan-out expands carry the namespaced
    /// `{values.<name>}` binding; `envvars` values, string parameter values,
    /// and the `benchmark` path never receive that expansion (the executor
    /// expands bare wildcard keys there and leaves the namespace literal),
    /// so a `{values.<name>}` reference on them can never resolve.
    #[must_use]
    pub fn values_namespace_expanded(self) -> bool {
        matches!(
            self,
            Self::Rendered
                | Self::LogPath
                | Self::CombineShell
                | Self::OutputPath
                | Self::InputPath
        )
    }
}

/// The static verdict for one (token, surface) pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedCheck {
    /// Not an engine-reserved token; not this check's concern.
    NotReserved,
    /// The token is resolved on this surface (declaration present, or the
    /// token is the surface's own mechanism).
    Bound,
    /// The engine never substitutes the token here; `&str` is the fix.
    Unbound(&'static str),
}

/// Decide whether a reserved token can be bound on a given surface, and the
/// fix when it cannot (issue #1463 review F1/F3).
///
/// `has_log`/`has_memory` must reflect the effective declarations (including
/// `[defaults] memory`); they only matter on rendered surfaces.
#[must_use]
pub fn reserved_placeholder_check(
    token: &str,
    surface: ReservedSurface,
    has_log: bool,
    has_memory: bool,
) -> ReservedCheck {
    let Some(name) = token
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return ReservedCheck::NotReserved;
    };
    let is_log = name == "log" || name.starts_with("log[");
    let is_memory = name == "memory";
    let is_chunks = name == "chunks";
    if !(is_log || is_memory || is_chunks) {
        return ReservedCheck::NotReserved;
    }
    // Surfaces that never receive the rendered-command substitutions: no
    // declaration can bind a reserved token there.
    match surface {
        ReservedSurface::EnvValue => {
            return ReservedCheck::Unbound(
                "environment-variable values are wildcard-expanded but not placeholder-rendered \
                 — move the token into the rule's shell, or remove it",
            );
        }
        ReservedSurface::OutputPath => {
            return ReservedCheck::Unbound(
                "reserved placeholders are never substituted in output paths — use a concrete \
                 path (or a declared wildcard such as `{sample}`)",
            );
        }
        ReservedSurface::ParameterValue => {
            return ReservedCheck::Unbound(
                "parameter values are interpolated after placeholder resolution, so a reserved \
                 token always survives — reference it from the command directly instead",
            );
        }
        ReservedSurface::InputPath => {
            return ReservedCheck::Unbound(
                "input paths are interpolated after placeholder resolution, so a reserved token \
                 always survives — remove it from the input pattern",
            );
        }
        ReservedSurface::Rendered
        | ReservedSurface::LogPath
        | ReservedSurface::BenchmarkPath
        | ReservedSurface::CombineShell => {}
    }
    if is_log {
        // The renderer substitutes `{log}` and `{log[0]}` only.
        let is_indexed_ok = name == "log" || name == "log[0]";
        if surface == ReservedSurface::LogPath {
            return ReservedCheck::Unbound(
                "the `log` path cannot reference `{log}` itself — give it a literal or \
                 wildcard path",
            );
        }
        if !is_indexed_ok {
            return ReservedCheck::Unbound(if has_log {
                "the renderer substitutes `{log}` and `{log[0]}` only — use `{log}`"
            } else {
                "the renderer substitutes `{log}` and `{log[0]}` only — use `{log}`, and \
                 declare `log = \"logs/<rule>.log\"` (no `log` is declared)"
            });
        }
        return if has_log {
            ReservedCheck::Bound
        } else {
            ReservedCheck::Unbound(
                "declare `log = \"logs/<rule>.log\"` on this rule — `{log}` resolves only from \
                 the rule's own `log` field",
            )
        };
    }
    if is_memory {
        return if has_memory {
            ReservedCheck::Bound
        } else {
            ReservedCheck::Unbound(
                "declare `memory = \"8G\"` (or `[rules.resources] memory`, or `[defaults] \
                 memory`) on this rule, or remove the placeholder",
            )
        };
    }
    // `{chunks}`: injected only into a transform combine shell.
    if surface == ReservedSurface::CombineShell {
        ReservedCheck::Bound
    } else {
        ReservedCheck::Unbound(
            "`{chunks}` is injected only into a transform combine shell — move the command \
             into `[rules.transform.combine]`, or remove the placeholder",
        )
    }
}

/// Brace bodies that are candidates for engine placeholder syntax, using
/// the shared traversal for [`stale_placeholders`] and
/// [`contains_placeholder_token`]:
///
/// - `${...}` is shell parameter syntax; `\{...}` is an escaped literal.
///   Skip the whole brace group so its interior is not scanned as engine
///   syntax.
/// - A literal/outer brace with another opening brace before the next `}`
///   (a quoted `'{'`, a nested group) must not swallow the nested token —
///   advance one char and keep scanning (issue #1078 R6).
/// - A doubled `{{...}}` is the host-language escape (Python f-string
///   `{{sample}}`), so it stays untouched.
pub(crate) fn engine_brace_bodies(text: &str) -> Vec<&str> {
    let mut bodies = Vec::new();
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find('{') {
        let start = cursor + offset;
        if let Some(prev) = text[..start].chars().next_back()
            && matches!(prev, '$' | '\\')
        {
            cursor = match text[start + 1..].find('}') {
                Some(end) => start + 1 + end + 1,
                None => break,
            };
            continue;
        }
        let Some(end) = text[start + 1..].find('}') else {
            break;
        };
        let inner = &text[start + 1..start + 1 + end];
        if classify(inner).is_none() && inner.contains('{') && !inner.starts_with('{') {
            cursor = start + 1;
            continue;
        }
        bodies.push(inner);
        cursor = start + 1 + end + 1;
    }
    bodies
}

/// Byte ranges of shell parameter expansions (`${...}`) in `text`.
///
/// Uses the gate's traversal rule: the expansion runs from `${` to the
/// FIRST following `}` (the same conservative rule that leaves
/// `${x:-{sample}}` untouched). The renderer masks these ranges so engine
/// placeholder substitution cannot rewrite shell-owned syntax.
pub(crate) fn shell_parameter_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find("${") {
        let start = cursor + offset;
        match text[start + 2..].find('}') {
            Some(end) => {
                let stop = start + 2 + end + 1;
                ranges.push(start..stop);
                cursor = stop;
            }
            None => break,
        }
    }
    ranges
}

/// A shell text whose `${...}` parameter expansions are replaced by
/// brace-free sentinels.
///
/// Masking is the one mechanism that keeps every placeholder substitution
/// — the executor renderer's `str::replace` sequence and the config-time
/// regex/value passes — from rewriting shell-owned syntax such as
/// `echo ${q:-{sample}}`. The sentinel is a per-call token checked against
/// the input text, so an injected lookalike (the old `U+0001<index>U+0002`
/// scheme collided with a TOML `\u0001`/`\u0002` escape) can never be
/// mistaken for masking state, and no original group can contain a later
/// sentinel that replacement order would corrupt (round-3 R3).
pub(crate) struct MaskedShellParameters {
    masked: String,
    token: String,
    groups: Vec<String>,
}

/// A per-call token that occurs nowhere in `text`.
///
/// The hasher seed is random (`RandomState`), so a rendered value cannot
/// predict the token; the loop additionally guarantees it does not occur
/// in the authored text, however many control characters that text holds.
fn shell_parameter_token(text: &str) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos() as u64),
    );
    hasher.write_u32(std::process::id());
    let mut value = hasher.finish();
    loop {
        let token = format!("__oxo_flow_shell_param_{value:016x}__");
        if !text.contains(&token) {
            return token;
        }
        value = value.wrapping_add(1);
    }
}

/// Replace every `${...}` shell parameter expansion with a brace-free
/// sentinel, returning the masked text and the original groups in order.
///
/// The renderer runs a sequence of plain `str::replace` calls over the
/// command; masking the shell-owned ranges is the only way to make every
/// one of them skip `${...}` without retyping the traversal at each call
/// site. [`MaskedShellParameters::restore`] puts the groups back after all
/// engine substitutions have run.
pub(crate) fn mask_shell_parameter_expansions(text: &str) -> MaskedShellParameters {
    let ranges = shell_parameter_ranges(text);
    if ranges.is_empty() {
        return MaskedShellParameters {
            masked: text.to_string(),
            token: String::new(),
            groups: Vec::new(),
        };
    }
    let token = shell_parameter_token(text);
    let mut masked = String::with_capacity(text.len());
    let mut groups = Vec::with_capacity(ranges.len());
    let mut cursor = 0usize;
    for range in ranges {
        masked.push_str(&text[cursor..range.start]);
        masked.push_str(&token);
        masked.push('[');
        masked.push_str(&groups.len().to_string());
        masked.push(']');
        groups.push(text[range.clone()].to_string());
        cursor = range.end;
    }
    masked.push_str(&text[cursor..]);
    MaskedShellParameters {
        masked,
        token,
        groups,
    }
}

/// Run `expand` over `text` with every shell `${...}` group masked, then
/// restore the groups.
///
/// Shared by the executor renderer and every config-time placeholder pass,
/// so no substitution site can rewrite shell parameter syntax that the
/// shell itself owns (round-3 R1).
pub(crate) fn map_shell_parameters(text: &str, expand: impl FnOnce(&str) -> String) -> String {
    let masked = mask_shell_parameter_expansions(text);
    let expanded = expand(masked.masked.as_str());
    masked.restore(expanded)
}

impl MaskedShellParameters {
    /// Put the original `${...}` groups back into `expanded`.
    ///
    /// The token was verified absent from the input and is random per call,
    /// so neither a masked group nor a rendered value can contain a
    /// sentinel; sequential replacement is therefore order-safe.
    pub(crate) fn restore(self, expanded: String) -> String {
        let mut out = expanded;
        for (index, group) in self.groups.iter().enumerate() {
            out = out.replace(&format!("{}[{index}]", self.token), group);
        }
        out
    }
}

/// Scan one rendered command text for surviving engine placeholders.
///
/// The input must already have shell comments stripped
/// ([`crate::wildcard::strip_shell_comments`]). First-appearance order is
/// preserved and duplicate tokens are reported once.
#[must_use]
pub fn stale_placeholders(text: &str) -> Vec<StalePlaceholder> {
    let mut found: Vec<StalePlaceholder> = Vec::new();
    for inner in engine_brace_bodies(text) {
        if let Some(class) = classify(inner) {
            let token = format!("{{{inner}}}");
            if !found.iter().any(|p| p.token == token) {
                found.push(StalePlaceholder { class, token });
            }
        }
    }
    found
}

/// Whether `text` contains the exact engine placeholder `token` (braces
/// included), under the same syntax rules as [`stale_placeholders`].
///
/// [`stale_placeholders`] only reports tokens of the engine's closed
/// vocabulary; a bare `{input}`/`{output}` is not one of them (the I/O
/// namespace requires a selector). The output-path gate nevertheless
/// rejects those two, so the static output-surface check must be able to
/// see them (issue #1463 delta review item 2).
#[must_use]
pub fn contains_placeholder_token(text: &str, token: &str) -> bool {
    let Some(name) = token
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    engine_brace_bodies(text).contains(&name)
}

/// Classify one brace body, or `None` when it is not engine syntax.
fn classify(inner: &str) -> Option<PlaceholderClass> {
    if FAN_OUT_TOKENS.contains(&inner) {
        return Some(PlaceholderClass::FanOut);
    }
    // The log renderer substitutes the snakemake-style indexed form too.
    if inner.starts_with("log[") {
        return Some(PlaceholderClass::FanOut);
    }
    // Namespaced forms. `input_group` must be checked before `input`.
    let (namespace, key) = inner.split_once(['.', '['])?;
    if key.is_empty() && !inner.contains('[') {
        return None;
    }
    match namespace {
        "input_group" => Some(PlaceholderClass::Io),
        "input" | "output" => Some(PlaceholderClass::Io),
        "config" => Some(PlaceholderClass::Config),
        "params" => Some(PlaceholderClass::Params),
        "meta" => Some(PlaceholderClass::Meta),
        "wildcard" | "values" => Some(PlaceholderClass::FanOut),
        _ => None,
    }
}

/// The gate's verdict for one rule.
#[derive(Debug, Default)]
pub struct GateOutcome {
    /// Every surviving token, first-appearance order.
    pub survivors: Vec<StalePlaceholder>,
    /// Survivors that must fail the rule.
    pub fatal: Vec<StalePlaceholder>,
}

impl GateOutcome {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.survivors.is_empty()
    }

    /// `{token}, {token}` — the rendered list used by the error/warn text.
    #[must_use]
    pub fn tokens(&self, list: &[StalePlaceholder]) -> String {
        list.iter()
            .map(|p| p.token.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Evaluate the gate over the rendered command texts of one rule.
///
/// `enabled` comes from [`crate::config::resolve_placeholder_gate`]; when
/// disabled every survivor is a warning (the historical behavior, emitted
/// by the render-time scan). When enabled, a survivor of ANY class fails
/// the rule — `singleton` only softens the static W041 diagnosis and opts
/// out of meta-implied fan-out; it never lets a literal engine token reach
/// a shell (issue #1078 F2/H1). A one-row metadata table resolves
/// `{meta.<column>}` before this point, which is the supported constant
/// read.
#[must_use]
pub fn evaluate<'a>(texts: impl IntoIterator<Item = &'a str>, enabled: bool) -> GateOutcome {
    let mut outcome = GateOutcome::default();
    for text in texts {
        for stale in stale_placeholders(text) {
            if !outcome.survivors.iter().any(|p| p.token == stale.token) {
                outcome.survivors.push(stale);
            }
        }
    }
    if enabled {
        outcome.fatal = outcome.survivors.clone();
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(text: &str) -> Vec<(PlaceholderClass, String)> {
        stale_placeholders(text)
            .into_iter()
            .map(|p| (p.class, p.token))
            .collect()
    }

    #[test]
    fn flags_engine_fan_out_tokens() {
        assert_eq!(
            classes("tool --sample {sample} --threads {threads} {input[0]}"),
            vec![
                (PlaceholderClass::FanOut, "{sample}".to_string()),
                (PlaceholderClass::FanOut, "{threads}".to_string()),
                (PlaceholderClass::Io, "{input[0]}".to_string()),
            ]
        );
    }

    #[test]
    fn flags_namespaced_placeholders() {
        assert_eq!(
            classes("x={meta.batch} y={config.threads} z={params.q} v={wildcard.read}"),
            vec![
                (PlaceholderClass::Meta, "{meta.batch}".to_string()),
                (PlaceholderClass::Config, "{config.threads}".to_string()),
                (PlaceholderClass::Params, "{params.q}".to_string()),
                (PlaceholderClass::FanOut, "{wildcard.read}".to_string()),
            ]
        );
    }

    #[test]
    fn flags_the_indexed_log_form() {
        // The renderer substitutes `{log[0]}` too; a survivor must not slip
        // through the classifier (issue #1078 L2).
        assert_eq!(
            classes("cmd 2> {log[0]}"),
            vec![(PlaceholderClass::FanOut, "{log[0]}".to_string())]
        );
    }

    #[test]
    fn shell_parameter_expansion_is_not_a_placeholder() {
        // F7: `${...}` is the shell's own grammar. The gate must never
        // turn a working bash construct into a run-killing error. The body
        // is shell text by contract, even when it contains a brace group
        // (`${x:-{sample}}` is a default value, not an engine token).
        let text = "echo ${#parts[@]} ${ch##*.clones_} ${sample} ${meta.id} \
                    ${config[x]} ${x:-{sample}}";
        assert!(classes(text).is_empty(), "{:?}", classes(text));
    }

    #[test]
    fn escaped_and_braced_literals_are_not_placeholders() {
        assert!(classes(r"echo \{sample\}").is_empty());
        assert!(classes("bs={1..10}; echo {a,b}; awk '{print $1}'").is_empty());
        assert!(classes("echo {{meta.x}}").is_empty());
    }

    #[test]
    fn brace_groups_and_shell_blocks_are_not_placeholders() {
        assert!(classes("{ echo hi; } { sample; }").is_empty());
    }

    #[test]
    fn dedupes_repeated_tokens() {
        assert_eq!(
            classes("{sample} {sample} {meta.x} {meta.x}").len(),
            2,
            "each distinct token is reported once"
        );
    }

    #[test]
    fn literal_brace_before_a_token_does_not_hide_it() {
        // A quoted `'{'` (or a nested group) must not swallow the next
        // engine token (issue #1078 R6).
        assert_eq!(
            classes("echo '{' ; echo {sample}"),
            vec![(PlaceholderClass::FanOut, "{sample}".to_string())]
        );
        assert_eq!(
            classes("{ echo {meta.x}; }"),
            vec![(PlaceholderClass::Meta, "{meta.x}".to_string())]
        );
    }

    #[test]
    fn unterminated_brace_does_not_panic() {
        assert!(classes("echo {sample").is_empty());
    }

    #[test]
    fn enabled_gate_makes_every_survivor_fatal() {
        let outcome = evaluate(["echo {meta.x} {sample}"], true);
        assert_eq!(outcome.survivors.len(), 2);
        assert_eq!(
            outcome.fatal.len(),
            2,
            "singleton only softens the static diagnosis, never the runtime gate"
        );
    }

    #[test]
    fn disabled_gate_reports_no_fatal_survivors() {
        let outcome = evaluate(["echo {sample}"], false);
        assert_eq!(outcome.survivors.len(), 1);
        assert!(outcome.fatal.is_empty());
    }

    #[test]
    fn reserved_placeholders_name_their_real_fix() {
        // Issue #1463 F1: the fan-out hint ("declare a value source:
        // sample_pattern/[[values]]…") is wrong for a reserved token —
        // only a rule declaration (on a rendered surface) can bind these.
        assert!(
            reserved_placeholder_fix("{log}")
                .unwrap()
                .contains("`log =")
        );
        assert!(
            reserved_placeholder_fix("{log[0]}")
                .unwrap()
                .contains("`log =")
        );
        assert!(
            reserved_placeholder_fix("{memory}")
                .unwrap()
                .contains("`memory =")
        );
        assert!(
            reserved_placeholder_fix("{chunks}")
                .unwrap()
                .contains("transform combine")
        );
        // The keep-out list names every surface that never receives the
        // substitution — input paths included (second delta review item 5).
        for token in ["{log}", "{memory}"] {
            let fix = reserved_placeholder_fix(token).unwrap();
            assert!(
                fix.contains("environment-variable values")
                    && fix.contains("input paths")
                    && fix.contains("parameter values")
                    && fix.contains("output paths"),
                "{token}: {fix}"
            );
        }
        // Fan-out and namespaced tokens keep their class-specific hints.
        for token in [
            "{sample}",
            "{meta.batch}",
            "{input[0]}",
            "{config.threads}",
            "{params.q}",
        ] {
            assert_eq!(reserved_placeholder_fix(token), None, "{token}");
        }
    }

    /// Bare `{input}`/`{output}` are outside the classifier's namespaced
    /// vocabulary, so the output-surface check uses this exact-token
    /// matcher (issue #1463 second delta review item 2). It must follow
    /// the same syntax rules as `stale_placeholders`.
    #[test]
    fn contains_placeholder_token_matches_the_scanner_rules() {
        assert!(contains_placeholder_token("cat {input} > out", "{input}"));
        assert!(contains_placeholder_token(
            "cat {output}.txt > x",
            "{output}"
        ));
        // Shell parameter syntax and escaped literals are not engine syntax.
        assert!(!contains_placeholder_token("echo ${input}", "{input}"));
        assert!(!contains_placeholder_token(r"echo \{input\}", "{input}"));
        // A doubled host-language escape is untouched.
        assert!(!contains_placeholder_token("echo {{input}}", "{input}"));
        // A literal brace does not swallow the following token.
        assert!(contains_placeholder_token("echo '{' {output}", "{output}"));
        // Selector forms are a different token, not the bare one.
        assert!(!contains_placeholder_token("cat {input[0]}", "{input}"));
    }

    #[test]
    fn reserved_check_is_surface_aware() {
        // Issue #1463 review F1/F3: a declaration only binds the token on
        // rendered command text. Envvars/parameter/output surfaces never
        // receive the substitution, so declaring `log` cannot fix them.
        use ReservedCheck::{Bound, NotReserved, Unbound};
        use ReservedSurface::{
            CombineShell, EnvValue, LogPath, OutputPath, ParameterValue, Rendered,
        };

        // Declared on rendered surfaces → bound.
        assert_eq!(
            reserved_placeholder_check("{log}", Rendered, true, false),
            Bound
        );
        assert_eq!(
            reserved_placeholder_check("{log[0]}", Rendered, true, false),
            Bound
        );
        assert_eq!(
            reserved_placeholder_check("{memory}", Rendered, false, true),
            Bound
        );
        assert_eq!(
            reserved_placeholder_check("{chunks}", CombineShell, false, false),
            Bound
        );

        // Undeclared on rendered surfaces → the declaration fix.
        assert!(matches!(
            reserved_placeholder_check("{log}", Rendered, false, false),
            Unbound(fix) if fix.contains("declare `log =")
        ));
        assert!(matches!(
            reserved_placeholder_check("{memory}", Rendered, false, false),
            Unbound(fix) if fix.contains("declare `memory =")
        ));
        // `{chunks}` outside the combine shell is never injected, even in a
        // transform map shell.
        assert!(matches!(
            reserved_placeholder_check("{chunks}", Rendered, false, false),
            Unbound(fix) if fix.contains("transform combine")
        ));

        // No declaration can bind a token on a never-rendered surface.
        for surface in [EnvValue, OutputPath, ParameterValue] {
            assert!(matches!(
                reserved_placeholder_check("{log}", surface, true, true),
                Unbound(_)
            ));
        }

        // `{log[N]}` for N > 0 is never substituted, even with `log =` set;
        // the fix must not tell the user to declare what exists.
        assert!(matches!(
            reserved_placeholder_check("{log[1]}", Rendered, true, false),
            Unbound(fix) if fix.contains("use `{log}`") && !fix.contains("declare `log =")
        ));
        // Without `log =`, the indexed-out-of-range fix also names the
        // declaration (delta review item 4).
        assert!(matches!(
            reserved_placeholder_check("{log[1]}", Rendered, false, false),
            Unbound(fix) if fix.contains("use `{log}`") && fix.contains("declare `log =")
        ));
        // A log path referencing its own placeholder is a self-reference.
        assert!(matches!(
            reserved_placeholder_check("{log}", LogPath, true, false),
            Unbound(fix) if fix.contains("cannot reference")
        ));

        // Non-reserved tokens are untouched.
        assert_eq!(
            reserved_placeholder_check("{sample}", Rendered, false, false),
            NotReserved
        );
    }

    #[test]
    fn masking_preserves_injected_control_sequences() {
        // Round-3 R3: the old sentinel was U+0001<index>U+0002 — text a
        // TOML `\u0001`/`\u0002` escape can inject. The token is now unique
        // per call, so masked/restored text is byte-identical and no
        // sentinel shape leaks into the result.
        let text = "echo \u{1}0\u{2} ${q:-\u{1}1\u{2}} \u{1}2\u{2} ${x}";
        assert_eq!(map_shell_parameters(text, |s| s.to_string()), text);
        let masked = mask_shell_parameter_expansions(text);
        assert!(
            !masked.masked.contains('$'),
            "every shell group is masked: {:?}",
            masked.masked
        );
        let round_trip = masked.masked.clone();
        assert_eq!(masked.restore(round_trip), text);
    }
}
