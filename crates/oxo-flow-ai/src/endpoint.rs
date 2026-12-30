//! Provider endpoint URL normalization (issue #1747).
//!
//! The Claude, OpenAI-compatible (Chat Completions and Responses), and
//! Ollama backends each complete a user-supplied base URL to their route.
//! Deciding whether a URL already carries the route must inspect only its
//! PATH: matching raw substrings over the whole string let the
//! scheme/authority satisfy the check (`http://chat.local:11434` contains
//! `/chat` in `//chat.local`, `http://api.responses.example` contains
//! `/responses`, …) and rewrote correct endpoints to wrong ones.
//!
//! Every helper here splits the URL into `(authority prefix, path,
//! query/fragment tail)` and rebuilds it with the tail preserved verbatim
//! after any appended route.

/// Split a URL into `(prefix, path, tail)` such that
/// `format!("{prefix}{path}{tail}") == url`.
///
/// `prefix` is the scheme + `://` + authority (or the bare authority for a
/// scheme-less string such as `localhost:11434/ollama`); `path` starts at
/// the first `/` of the body (empty when the URL has no path); `tail` is
/// the `?query` / `#fragment` suffix starting at its delimiter.
fn split_url(url: &str) -> (&str, &str, &str) {
    let body_end = url.find(['?', '#']).unwrap_or(url.len());
    let (body, tail) = url.split_at(body_end);
    let path_start = match body.find("://") {
        Some(scheme_end) => body[scheme_end + 3..]
            .find('/')
            .map_or(body.len(), |i| scheme_end + 3 + i),
        None if body.starts_with('/') => 0,
        None => body.find('/').unwrap_or(body.len()),
    };
    (&body[..path_start], &body[path_start..], tail)
}

/// Non-empty `/`-separated path segments.
fn path_segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|segment| !segment.is_empty())
}

/// Append `suffix` to the path of `url`, preserving the query/fragment
/// tail verbatim and trimming any trailing `/` from the existing path so
/// `https://host/v1/` gains `/chat/completions`, not `//chat/completions`.
fn append_path_suffix(url: &str, suffix: &str) -> String {
    let (prefix, path, tail) = split_url(url);
    let path = path.trim_end_matches('/');
    format!("{prefix}{path}{suffix}{tail}")
}

/// An Anthropic-compatible endpoint: keep URLs whose path already ends
/// with `/v1/messages` (ignoring a trailing `/`); otherwise append
/// `/v1/messages` to the path.
pub(crate) fn normalize_claude_url(url: &str) -> String {
    let (_, path, _) = split_url(url);
    if path.trim_end_matches('/').ends_with("/v1/messages") {
        return url.to_string();
    }
    append_path_suffix(url, "/v1/messages")
}

/// Whether a path segment is a version-shaped root (`v` + ASCII digit,
/// e.g. `v4`, `v1beta`).
fn is_versioned_segment(segment: &str) -> bool {
    let mut chars = segment.chars();
    matches!(chars.next(), Some('v')) && chars.next().is_some_and(|c| c.is_ascii_digit())
}

/// An OpenAI-compatible Chat Completions endpoint: keep URLs whose path
/// already ends with `/chat/completions`; a path carrying an exact `v1`
/// segment gains `/chat/completions`; a path carrying another versioned
/// segment (`v4`, `v1beta`, …) gains `/chat/completions` with the
/// versioned-root warning; everything else gains the full
/// `/v1/chat/completions` route.
///
/// A URL whose path already ends with `/responses` is REJECTED instead of
/// being rewritten into `/v1/responses/chat/completions` (issue #1888): the
/// Responses API is a different wire protocol served by the
/// `openai-responses` provider, and silently appending a chat route produced
/// a guaranteed 404 against `/v1/responses`.
pub(crate) fn normalize_openai_url(url: &str) -> Result<String, String> {
    let (_, path, _) = split_url(url);
    let path = path.trim_end_matches('/');
    if path.ends_with("/responses") {
        return Err(format!(
            "OpenAI-compatible API URL '{url}' ends with '/responses', which is the OpenAI \
             Responses API, not Chat Completions. Set OXO_FLOW_AI_PROVIDER=openai-responses \
             (provider 'openai-responses' in Settings / config) to use the Responses API, \
             or point the 'openai' provider at a '/v1' base or a '/chat/completions' endpoint"
        ));
    }
    if path.ends_with("/chat/completions") {
        return Ok(url.to_string());
    }
    if path_segments(path).any(|segment| segment == "v1") {
        return Ok(append_path_suffix(url, "/chat/completions"));
    }
    if path_segments(path).any(is_versioned_segment) {
        // A versioned base that is not /v1 (GLM's /api/paas/v4, /v3, …)
        // already carries its full prefix — appending /v1 produced garbage
        // URLs the gateway answered 404 with no hint why. Callers can
        // still append the suffix by hand if their gateway really hosts
        // chat/completions under a v1 path elsewhere.
        let final_url = append_path_suffix(url, "/chat/completions");
        tracing::warn!(
            "openai-compatible API URL '{}' looks versioned but not /v1 — \
             using '{}' as-is",
            url,
            final_url
        );
        return Ok(final_url);
    }
    Ok(append_path_suffix(url, "/v1/chat/completions"))
}

/// An OpenAI Responses API endpoint (issue #1888): keep URLs whose path
/// already ends with `/responses`; a path carrying an exact `v1` segment
/// gains `/responses`; a path carrying another versioned segment (`v4`,
/// `v1beta`, …) gains `/responses` with the versioned-root warning;
/// everything else (bare host or a non-versioned subpath) gains the full
/// `/v1/responses` route.
///
/// A URL whose path already ends with `/chat/completions` is REJECTED with
/// an actionable error instead of being rewritten into
/// `/chat/completions/responses`: that endpoint speaks the Chat Completions
/// protocol, which is the `openai` provider's job.
pub(crate) fn normalize_openai_responses_url(url: &str) -> Result<String, String> {
    let (_, path, _) = split_url(url);
    let path = path.trim_end_matches('/');
    if path.ends_with("/chat/completions") {
        return Err(format!(
            "OpenAI Responses API URL '{url}' ends with '/chat/completions', which is the \
             OpenAI Chat Completions API, not the Responses API. Use the 'openai' provider \
             for Chat Completions, or point 'openai-responses' at a '/v1' base or a \
             '/responses' endpoint"
        ));
    }
    if path.ends_with("/responses") {
        return Ok(url.to_string());
    }
    if path_segments(path).any(|segment| segment == "v1") {
        return Ok(append_path_suffix(url, "/responses"));
    }
    if path_segments(path).any(is_versioned_segment) {
        let final_url = append_path_suffix(url, "/responses");
        tracing::warn!(
            "OpenAI Responses API URL '{}' looks versioned but not /v1 — \
             using '{}' as-is",
            url,
            final_url
        );
        return Ok(final_url);
    }
    Ok(append_path_suffix(url, "/v1/responses"))
}

/// An Ollama endpoint: keep URLs whose path carries a `chat` segment
/// (`/api/chat`, an OpenAI-compatible `/v1/chat/completions`, a custom
/// `/chat`); otherwise strip a trailing `/api` segment and append
/// `/api/chat` (the canonical daemon route).
pub(crate) fn normalize_ollama_url(url: &str) -> String {
    let (prefix, path, tail) = split_url(url);
    if path_segments(path).any(|segment| segment == "chat") {
        return url.to_string();
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix("/api").unwrap_or(path);
    format!("{prefix}{path}/api/chat{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_url_separates_authority_path_and_tail() {
        assert_eq!(
            split_url("https://api.example.com/v1/chat?x=1#frag"),
            ("https://api.example.com", "/v1/chat", "?x=1#frag")
        );
        assert_eq!(split_url("http://host:8000"), ("http://host:8000", "", ""));
        assert_eq!(
            split_url("http://host:8000?x=1"),
            ("http://host:8000", "", "?x=1")
        );
        // Scheme-less strings: the host[:port] before the first `/` is the
        // authority, never a route.
        assert_eq!(
            split_url("localhost:11434/ollama/api"),
            ("localhost:11434", "/ollama/api", "")
        );
        assert_eq!(split_url("localhost:11434"), ("localhost:11434", "", ""));
        // Path-only strings keep an empty authority.
        assert_eq!(split_url("/v1/chat"), ("", "/v1/chat", ""));
    }

    #[test]
    fn path_segments_ignore_empty_segments() {
        assert_eq!(
            path_segments("/openai/v1/").collect::<Vec<_>>(),
            vec!["openai", "v1"]
        );
        assert_eq!(path_segments("").count(), 0);
    }

    #[test]
    fn versioned_segment_requires_v_plus_digit() {
        assert!(is_versioned_segment("v1beta"));
        assert!(is_versioned_segment("v4"));
        assert!(is_versioned_segment("v9"));
        assert!(is_versioned_segment("v2api"));
        assert!(!is_versioned_segment("v"));
        assert!(!is_versioned_segment("version"));
        assert!(!is_versioned_segment("vX"));
        // Only a path segment is ever passed here: the authority
        // `v1-gateway.local` never reaches this check (the splitter keeps
        // it in the prefix), which the OpenAI matrix pins end to end.
        let (prefix, path, _) = split_url("http://v1-gateway.local:8000");
        assert_eq!(prefix, "http://v1-gateway.local:8000");
        assert_eq!(path, "");
    }

    #[test]
    fn openai_chat_normalizer_appends_the_chat_route() {
        let cases: &[(&str, &str)] = &[
            (
                "https://api.openai.com/v1",
                "https://api.openai.com/v1/chat/completions",
            ),
            (
                "https://api.openai.com/v1/",
                "https://api.openai.com/v1/chat/completions",
            ),
            (
                "https://api.openai.com",
                "https://api.openai.com/v1/chat/completions",
            ),
            (
                "https://gw.example/v1beta",
                "https://gw.example/v1beta/chat/completions",
            ),
            (
                "https://gw.example/openai/v1",
                "https://gw.example/openai/v1/chat/completions",
            ),
            (
                "https://api.openai.com/v1/chat/completions",
                "https://api.openai.com/v1/chat/completions",
            ),
            ("http://h/v1?x=1", "http://h/v1/chat/completions?x=1"),
            // Issue #1747 regression: the hostname is authority text, not a
            // route, so a "responses"-looking host never triggers rejection.
            (
                "http://api.responses.example",
                "http://api.responses.example/v1/chat/completions",
            ),
            (
                "http://v1-gateway.local:8000",
                "http://v1-gateway.local:8000/v1/chat/completions",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                normalize_openai_url(input).as_deref(),
                Ok(*expected),
                "input {input}"
            );
        }
    }

    #[test]
    fn openai_chat_normalizer_rejects_a_responses_endpoint() {
        for input in [
            "https://api.openai.com/v1/responses",
            "https://api.openai.com/v1/responses/",
            "https://gateway.example/openai/v1/responses?x=1",
        ] {
            let err = normalize_openai_url(input).expect_err("a /responses URL must be rejected");
            assert!(err.contains(input), "error names the offending URL: {err}");
            assert!(
                err.contains("openai-responses"),
                "error names the provider: {err}"
            );
            assert!(
                !err.contains("/responses/chat/completions"),
                "error must not suggest the old rewritten path: {err}"
            );
        }
    }

    #[test]
    fn openai_responses_normalizer_appends_or_keeps_the_responses_route() {
        let cases: &[(&str, &str)] = &[
            // Complete endpoint passes through (trailing slash included).
            (
                "https://api.openai.com/v1/responses",
                "https://api.openai.com/v1/responses",
            ),
            (
                "https://api.openai.com/v1/responses/",
                "https://api.openai.com/v1/responses/",
            ),
            // A `/v1` base gains only `/responses`.
            ("http://127.0.0.1:9/v1", "http://127.0.0.1:9/v1/responses"),
            ("https://gw.example/v1/", "https://gw.example/v1/responses"),
            (
                "https://gw.example/openai/v1",
                "https://gw.example/openai/v1/responses",
            ),
            // A bare host or a non-versioned subpath gains `/v1/responses`.
            (
                "https://api.openai.com",
                "https://api.openai.com/v1/responses",
            ),
            (
                "http://responses-gateway.local:8000",
                "http://responses-gateway.local:8000/v1/responses",
            ),
            (
                "https://gw.example/gateway",
                "https://gw.example/gateway/v1/responses",
            ),
            // Non-v1 versioned bases gain only `/responses`.
            (
                "https://gw.example/v1beta",
                "https://gw.example/v1beta/responses",
            ),
            (
                "https://open.bigmodel.cn/api/paas/v4",
                "https://open.bigmodel.cn/api/paas/v4/responses",
            ),
            // Query strings survive verbatim after the appended suffix.
            ("http://h/v1?x=1", "http://h/v1/responses?x=1"),
            ("http://h/v1/responses?x=1", "http://h/v1/responses?x=1"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                normalize_openai_responses_url(input).as_deref(),
                Ok(*expected),
                "input {input}"
            );
        }
    }

    #[test]
    fn openai_responses_normalizer_rejects_a_chat_completions_endpoint() {
        for input in [
            "https://api.openai.com/v1/chat/completions",
            "https://api.openai.com/v1/chat/completions/",
            "http://h/v1/chat/completions?x=1",
        ] {
            let err = normalize_openai_responses_url(input)
                .expect_err("a /chat/completions URL must be rejected");
            assert!(err.contains(input), "error names the offending URL: {err}");
            assert!(err.contains("openai"), "error names the provider: {err}");
            assert!(
                err.contains("'/chat/completions'"),
                "error names the conflicting route: {err}"
            );
        }
    }

    #[test]
    fn existing_chat_matrix_is_byte_identical_for_non_responses_inputs() {
        // The Responses support must not change any pre-existing chat URL.
        let cases: &[(&str, &str)] = &[
            (
                "https://api.openai.com/v1/chat/completions",
                "https://api.openai.com/v1/chat/completions",
            ),
            (
                "http://127.0.0.1:9/v1",
                "http://127.0.0.1:9/v1/chat/completions",
            ),
            (
                "https://gateway.example.com",
                "https://gateway.example.com/v1/chat/completions",
            ),
            (
                "http://v1-gateway.local:8000",
                "http://v1-gateway.local:8000/v1/chat/completions",
            ),
            (
                "https://api.chat.example.cn",
                "https://api.chat.example.cn/v1/chat/completions",
            ),
            (
                "https://gw.example/v1beta",
                "https://gw.example/v1beta/chat/completions",
            ),
            (
                "https://open.bigmodel.cn/api/paas/v4",
                "https://open.bigmodel.cn/api/paas/v4/chat/completions",
            ),
            (
                "https://gw.example/chatbot",
                "https://gw.example/chatbot/v1/chat/completions",
            ),
            ("http://h/v1?x=1", "http://h/v1/chat/completions?x=1"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                normalize_openai_url(input).as_deref(),
                Ok(*expected),
                "input {input}"
            );
        }
    }
}
