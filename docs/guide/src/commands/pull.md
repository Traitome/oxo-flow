# oxo-flow pull

Fetch an oxo-flow workflow from a remote source. Two modes:

- **Bundle mode** — download a published bundle, verify every
  manifest-listed file's SHA-256 checksum, ready for `oxo-flow run --bundle`.
- **Repository mode** — `git clone` a workflow repository directly. No
  packaging step is needed on the publishing side: anything that is a git
  repo with an `.oxoflow` file at its root works.

## Usage

```
oxo-flow pull [OPTIONS] <URL>
```

## Description

### Supported URL Schemes

| Scheme | Mode | Example |
|---|---|---|
| GitHub Release | bundle | `gh:owner/repo@tag` — first `.tar.zst`/`.tar.gz` asset |
| HTTPS archive | bundle | `https://example.com/bundle.tar.zst` |
| Local bundle | bundle | `file:///data/bundles/pipeline.tar.zst` |
| GitHub repo | **repository** | `gh:owner/repo` — clone the default branch |
| Git URL | **repository** | `https://example.com/team/pipeline.git` |
| Local repo | **repository** | `file:///path/to/repo` (a directory) |

The distinction is deterministic: `@tag` selects the GitHub Release namespace
(bundle); without `@` (or a `.git` URL / a directory path) the repository is
cloned. A `scheme://` prefix outside this table (`foo://bar`, `ftp://…`) is
rejected up front with an error naming the supported forms — it is never
treated as a local path. Repository mode auto-discovers the workflow
(`main.oxoflow` first, else the alphabetically first `*.oxoflow`),
sanity-parses it with the engine, and prints the `oxo-flow run` command to
use. Private repositories work through your normal git credentials.

### China mirror fallback

For `github.com` clones, the official URL is tried first; if it fails, the
`ghfast.top` and `gh-proxy.com` mirrors are tried automatically in order.
Every failure is reported with a pointer to the
[China Mirrors guide](../how-to/china-mirrors.md).

---

## Options

| Option | Short | Description |
|---|---|---|
| `--output` | `-o` | Output path for the downloaded bundle / clone directory (default: derived from URL). See [Output path and bundle extension](#output-path-and-bundle-extension) |

### Output path and bundle extension

In bundle mode, `-o` accepts a path with or without a bundle extension:

- A recognized bundle extension (`.tar.zst`, `.tar.gz`, `.tgz`) is honored as given, and the downloaded payload must match it: a gzip bundle saved as `.tar.zst` (or a zstd bundle saved as `.tar.gz`) fails with an extension-mismatch error before any file is written.
- A path without a recognized extension gets the extension matching the downloaded payload appended — `-o mybundle` is saved as `mybundle.tar.zst` for a zstd bundle or `mybundle.tar.gz` for a gzip bundle — and the final path is reported in the `✓ Pulled and verified` line.
- A payload that is neither zstd nor gzip (magic `28 B5 2F FD` / `1F 8B`) fails with an actionable error naming the expected formats, and no output file is left behind.

When `-o` is omitted, the name derived from the URL takes the extension matching the downloaded payload in the same way.

## Examples

```bash
# Pull from a GitHub release (bundle mode)
oxo-flow pull gh:WangLabCSU/oxo-flow-circrna@v0.38.1

# Pull from an HTTPS URL (.tar.zst format)
oxo-flow pull https://example.com/pipelines/circrna-bundle.tar.zst

# Pull from an HTTPS URL (.tar.gz format)
oxo-flow pull https://example.com/pipelines/align-bundle.tar.gz

# Pull to a custom path
oxo-flow pull gh:user/repo@v2 -o my-pipeline.tar.zst

# -o without a bundle extension: the extension is appended from the payload format
oxo-flow pull gh:user/repo@v2 -o my-pipeline
# ✓ Pulled and verified my-pipeline.tar.zst (501 B)

# Pull and execute in one step (bundle)
oxo-flow pull gh:user/repo@v1 -o repo-bundle.tar.zst && oxo-flow run --bundle repo-bundle.tar.zst -j 16 --yes

# Repository mode — no bundle required: clone + auto-discover the workflow
oxo-flow pull gh:WangLabCSU/oxo-flow-circrna
# ✓ Cloned into ./oxo-flow-circrna (workflow: main.oxoflow, 12 rules)
#   Run with: oxo-flow run ./oxo-flow-circrna/main.oxoflow
```

### Publishing with Format Selection

```bash
# Publish with zstd compression (default, smaller files)
oxo-flow publish pipeline.oxoflow

# Publish with gzip compression (universal compatibility)
oxo-flow publish pipeline.oxoflow --format tar.gz
```

## Verification

Every downloaded bundle is verified against its `manifest.json` before being
saved. If any file's SHA-256 checksum doesn't match the manifest, the download
is rejected with a clear error message showing which file failed. The archive's
magic bytes must also agree with its file extension — a contradicting extension
is rejected before any file is written (see
[Output path and bundle extension](#output-path-and-bundle-extension)).

Bundle extraction uses the same validated archive reader as Web remote result
pulls: absolute/`..` member paths and absolute/`..` symlink or hard-link
targets are rejected by name with the policy and remediation, while relative
in-tree symlink targets without `..` are extracted verbatim. See
[Symlink outputs policy](../how-to/run-on-cluster.md#symlink-outputs-policy).

### Size limit

Bundles are buffered in memory before verification, so every source — GitHub
releases, HTTP(S) URLs, and local files (`pull <file>.tar.zst`) — is capped at
`OXO_FLOW_PULL_MAX_BYTES` bytes (default 1 GiB). A larger source is rejected
before it is read; raise the variable for genuinely bigger bundles:

```bash
OXO_FLOW_PULL_MAX_BYTES=4294967296 oxo-flow pull ./big-bundle.tar.zst
```

## See Also

- [oxo-flow publish](publish.md) — create bundles
- [oxo-flow run](run.md) — `--bundle` flag for executing bundles
