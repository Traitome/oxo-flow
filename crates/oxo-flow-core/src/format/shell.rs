use regex::Regex;
use std::sync::LazyLock;

/// Blocking shell patterns shared by lint (E011) and the dry-run preview
/// (issue #142 LOW) — a blocked command must never be previewed as "would
/// execute".
static BLOCKING_PATTERNS: LazyLock<Vec<(Regex, &str, &str)>> = LazyLock::new(|| {
    let patterns: &[(&str, &str, &str)] = &[
        (
            r"rm\s+-rf\s+(?:--\S+\s+)*[/~]",
            "RECURSIVE_DELETION",
            "dangerous recursive deletion of root/home",
        ),
        (
            r"rm\s+-r\s+(?:--\S+\s+)*/",
            "RECURSIVE_DELETION",
            "recursive deletion of root without force flag",
        ),
        (
            r"mkfs\.?\w*",
            "FILESYSTEM_DESTRUCTION",
            "filesystem creation command",
        ),
        (r"mkswap", "FILESYSTEM_DESTRUCTION", "swap creation command"),
        (
            r"dd\s+if=.*of=/dev/sd",
            "FILESYSTEM_DESTRUCTION",
            "dd write to block device",
        ),
        (
            r"dd\s+if=/dev/(?:zero|random|urandom)",
            "DATA_DESTRUCTION",
            "data destruction via dd from /dev",
        ),
        (
            r"chmod\s+.*777\s+/",
            "PERMISSION_ESCALATION",
            "world-writable root permission",
        ),
        (
            r"chmod\s+-R\s+777",
            "PERMISSION_ESCALATION",
            "recursive world-writable permission",
        ),
        (
            r">\s*/dev/sd[a-z]",
            "BLOCK_DEVICE_WRITE",
            "redirect to block device",
        ),
        (
            r">>\s*/dev/sd[a-z]",
            "BLOCK_DEVICE_WRITE",
            "append to block device",
        ),
        (
            r"(?:wget|curl).*\|\s*(?:sh|bash|dash)",
            "REMOTE_EXECUTION",
            "remote script piped to shell",
        ),
        (r"\(\)\s*\{.*:.*\|.*&.*\}", "FORK_BOMB", "fork bomb pattern"),
        (r":\(\)\s*\{", "FORK_BOMB", "fork bomb variant"),
    ];
    patterns
        .iter()
        .filter_map(|(re, name, desc)| Regex::new(re).ok().map(|r| (r, *name, *desc)))
        .collect()
});

/// Whether `shell` matches a blocking (E011) pattern, returning the
/// category and description of the first match.
pub fn shell_blocking_pattern(shell: &str) -> Option<(&'static str, &'static str)> {
    BLOCKING_PATTERNS
        .iter()
        .find_map(|(re, category, description)| {
            re.is_match(shell).then_some((*category, *description))
        })
}
