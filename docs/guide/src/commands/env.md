# `oxo-flow env`

Manage software environments. Provides subcommands for listing available backends, checking workflow environment requirements, and maintaining the shared environment store.

---

## Usage

```
oxo-flow env <SUBCOMMAND>
```

---

## Subcommands

### `env list`

List available environment backends, or list environments defined in a workflow.

```bash
oxo-flow env list [WORKFLOW] [--json]
```

When called without arguments, lists all backends detected on the system.
When given a workflow file, lists the environment each rule will actually run
in. Resolution follows the run's own precedence — `env_group` → the rule's
`environment` → `[defaults] environment` — so a rule that inherits the
defaults is reported with the backend the run will bootstrap, not as
`system`. `run` and `dry-run` fold that same resolved spec onto every rule
before scheduling, so the listing and the executed backend
cannot disagree — including a rule that declares both an `env_group` and a
conflicting inline `environment`: the group wins on both surfaces. A rule
that resolves to no environment is reported as `system`.

**Output:**

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
https://github.com/Traitome/oxo-flow
Available environment backends:
  ✓ conda
  ✓ docker
  ✓ singularity
  ✓ venv
```

The two banner lines print only at an interactive terminal. All of this output goes to **stderr** — capture it with `2>` or `2>&1`; stdout stays empty.

**`--json` output**: pass `--json` to emit one machine-readable
document to stdout instead. Without a workflow the `backends` array is filled
and `rules` is empty; with a workflow the reverse holds. `resolved_binary` is
present only where the resolver names the binary it would invoke (the
conda family).

```bash
oxo-flow env list --json
```

```json
{
  "command": "env list",
  "backends": [
    { "name": "system", "available": true },
    { "name": "conda", "available": true, "resolved_binary": "conda" },
    { "name": "venv", "available": true }
  ],
  "rules": []
}
```

```bash
oxo-flow env list pipeline.oxoflow --json
```

```json
{
  "command": "env list",
  "workflow": "pipeline.oxoflow",
  "backends": [],
  "rules": [
    { "name": "align", "backend": "conda" },
    { "name": "call_variants", "backend": "docker" }
  ]
}
```

`backend` reflects the static selection under the workflow's `prefer`
order and the operator preference (`OXO_FLOW_ENV_PREFER` > `[cluster]
environment_prefer`, issue #1605); `env check` additionally probes host
availability and reports the candidate selected on this host.

**Failure behavior**: `env list <workflow>` fails closed on E026-invalid
environment specifications rather than presenting a selected backend for a
non-runnable spec. It applies the same shared findings as the `run`/`dry-run`
and lock plan gates over `env_groups`, `[defaults].environment`, every rule's
effective environment, and `[[references]]` environments: multiple backends
without `prefer`, an unknown/duplicate/empty-selection `prefer`, `modules`
combined with another backend, or an operator preference excluding every
declared backend. The text path prints the `[E026]` diagnostics to stderr and
exits `1` without any `✓ rule [backend]` row; `--json` emits the shared
failure envelope on stdout and exits `1`:

```json
{
  "command": "env list",
  "workflow": "pipeline.oxoflow",
  "errors": [
    {
      "code": "E026",
      "message": "[E026] align: environment declares multiple backends (conda, docker) without an explicit `prefer` order — …"
    }
  ]
}
```

Reference-build environments are validated by the same gate even though the
listing rows are per rule. A missing workflow file (`NOT_FOUND`), parse errors
(`PARSE`), and invalid operator preference lists (`ERROR`) use the same
envelope under `--json`.

### `env check`

Check that all environments declared in a workflow file are valid and their backends are available. Each rule's environment is resolved with the same precedence the run uses (`env_group` → rule `environment` → `[defaults] environment`) and selected using the same `prefer` / operator preference rules as `run`, so a rule that inherits the defaults is validated against the backend that will actually execute.

It is a **static check**: it verifies backend availability and that declared
file-backed specs exist, but it does not create, solve, or install
environments. Environment creation — solver resolution, package downloads,
and Anaconda Terms of Service acceptance — is verified only at run time, by
the first `run`; a green `env check` therefore does not guarantee that
creation will succeed (see [Conda environment creation fails with Anaconda
Terms of Service (ToS) error](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)).
Both the text output and the JSON document carry a `note` saying so.

For the `modules` backend the check is host-aware and runs under the same rule
shell environment policy as execution (`env_clear` + `PATH`/`HOME`/`LANG`/
`LC_*`, `OXO_FLOW_ENV_PASSTHROUGH`, and the rule's declared `envvars`). Every
declared module is loaded sequentially in declared order through the host
module system (sourcing the same init chain as the rule wrapper; preferring
the sourced `module` function, then `$LMOD_CMD`, then `modulecmd`), checking
both exit status and captured failure diagnostics (legacy wrappers can exit 0
while printing `Unable to locate a modulefile ...`, `ERROR:150` conflicts,
`ERROR:102` Tcl failures, prerequisite errors, a broken-module-system
message, or canonical wrapper diagnostics such as `command not found`,
`not found`, `no such`, `bad shell`, `bad option`, `not loaded`, `missing`,
or `unavailable`). A module the host cannot resolve fails closed, naming the module
and reason in the rule's `error`. Probes are cached per rule environment +
init selection + module list and bounded by
`OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` (default 30 s, capped at 86400 s). A
found-but-broken module wrapper (nonzero exit with an invalid version body,
empty output, or error words in place of a version banner) is reported as
such — the version probe requires a version-shaped response
(`Modules Release`, `VERSION=`, Lmod/Lua, or a version keyword paired with
digits such as `Modules 5.0`; bare numbers are rejected), rejects bare error
words, and detects a direct-only `modulecmd` from the shell-first probe's exit
status. Legacy Environment Modules 3.x, whose `module --version` exits 1 while
still printing a valid `VERSION=...` body, is accepted. Benign load banners
(such as `requires glibc/2.28`, `depends on glibc/2.28` with a success
marker and no failure context, `no error`, `conflict resolved`,
`conflicts have been resolved`, `fail-safe`, or zero counts on either side
such as `0 errors`/`errors: 0` and `0 failures`/`failures: 0`) are not
treated as failures, while `ERROR:` codes, bare conflict/prerequisite wording
(for example `conflicts with` or `depends on`), and broken-module-system
messages fail even on exit 0. Hosts without a module
system keep the existing unavailable-backend diagnosis. Without a workflow,
global backend availability requires a meaningful version probe and ambient
`MODULEPATH` is not read unless passed through the rule-shell policy.

```bash
oxo-flow env check [WORKFLOW] [--json]
```

| Argument | Description |
|---|---|
| `[WORKFLOW]` | Optional path to the `.oxoflow` workflow file. If omitted, checks system-wide backend availability instead. |

**Output (all valid):**

```
  ✓ align (conda)
  ✓ call_variants (docker)
  ✓ annotate (singularity)
Note: env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.
```

Without a workflow, each available backend also names the binary that a run
would resolve — the engine prefers `mamba` → `micromamba` → `conda`, so on a
machine with several conda-family installs the resolved binary is what
actually gets invoked:

```
Environment backend availability:
  ✓ mamba (resolved: micromamba)
  ✓ conda
  ✗ docker (not found)
Note: env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.
```

**`--json` output**: with `--json`, `env check` emits one
document with a per-rule verdict (`rules[].ok`, and `rules[].error` when a
rule fails) plus a top-level `all_ok` summary. The exit code is preserved: a
failing check still exits `1`, so `all_ok` and the process status agree. The
document also carries an informational `note` stating that the check is
static and environment creation is verified only at run time; it never
affects `all_ok` or the exit code. A
workflow that cannot be loaded — a missing file (`NOT_FOUND`), a TOML syntax
error (`PARSE`), or an invalid operator preference list (`ERROR`) — emits the
shared failure envelope (`errors[]`) under `--json` exactly like `env list`,
never a fabricated verdict document. Static E026 problems (multiple backends
without `prefer`, an invalid `prefer`, `modules` combined with another
backend, or an operator preference excluding every declared backend) stay
per-rule check results: the affected rule carries `ok: false`, `all_ok` is
`false`, and the exit code is `1`.

```bash
oxo-flow env check pipeline.oxoflow --json
```

```json
{
  "command": "env check",
  "workflow": "pipeline.oxoflow",
  "all_ok": false,
  "note": "env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.",
  "backends": [],
  "rules": [
    { "name": "align", "backend": "conda", "ok": true },
    {
      "name": "call_variants",
      "backend": "docker",
      "ok": false,
      "error": "environment error (docker): docker is not installed or not in PATH"
    }
  ]
}
```

Without a workflow, `--json` reports backend availability instead
(`backends[]` filled, `rules` empty) and `all_ok` stays `true` — availability
is informational, matching the text path's exit `0`.

A failing `modules` rule reports the unresolvable module name in `error`, and
its `ok`/`all_ok`/exit-code verdict matches the text path:

```json
{
  "command": "env check",
  "workflow": "pipeline.oxoflow",
  "all_ok": false,
  "note": "env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.",
  "backends": [],
  "rules": [
    {
      "name": "align",
      "backend": "modules",
      "ok": false,
      "error": "environment error (modules): unresolvable module(s) for the host module system: 'samtools/9.9' (module load exited with status 1) — check the declared module name(s), MODULEPATH, and rule envvars"
    }
  ]
}
```

```bash
oxo-flow env check --json
```

### `env create`

Create a new environment from a specification file.

```bash
oxo-flow env create [OPTIONS] <SPEC>
```

| Argument | Description |
|---|---|
| `<SPEC>` | Path to the environment specification file (`.yaml`/`.yml`, `.toml`, `.lock`) |

| Option | Short | Description |
|---|---|---|
| `--name` | `-n` | Custom name for the created environment (default: derived from the spec filename) |
| `--ai` | — | Generate the environment spec from a natural-language description (SPEC is the description) |
| `--backend` | — | Environment backend to generate: conda (YAML) or pixi (TOML). Default: inferred from the spec's extension, or conda with `--ai` |

**Output (missing backend):**

```
  ✓ align (conda)
  ✗ call_variants — environment error (docker): docker is not installed or not in PATH
```

### `env gc`

Inspect and clean up the **opt-in** shared environment store.

The store is **disabled by default**: a workflow is self-contained and its
pixi/venv environments materialize inside the workflow tree exactly like any
other artifact — the tree stays copyable, movable, and deletable on its own.

Setting `OXO_FLOW_ENV_STORE` to a non-empty path **activates** the store
(location IS activation). When enabled, pixi and venv environments
materialize **once per content key** under the store root; the in-tree
location the engine already uses (`.pixi` next to the manifest, the venv
dir) becomes a symlink into the store, so wraps like
`pixi run --manifest-path` and `source .venv/bin/activate` keep working
unchanged. Repeated runs across many pipeline checkouts reuse the same
environment instead of re-downloading and re-building it per tree. A broken
link (e.g. the store dir was deleted) is detected automatically on the next
run: the cached entry is invalidated, the dangling in-tree symlink is
detached, and the environment is rebuilt, no manual intervention needed.

```bash
oxo-flow env gc [--min-age-days N] [--dry-run]
```

| Option | Default | Description |
|---|---|---|
| `--min-age-days` | `90` | Minimum age (mtime) before an unreferenced store dir may be deleted |
| `--dry-run` | off | Report what would be deleted without touching anything |

With the store disabled (`OXO_FLOW_ENV_STORE` unset), `env gc` prints a note
and exits — there is nothing to collect.

**Where environments live (store enabled):**

- Store root: exactly the path `OXO_FLOW_ENV_STORE` points at — there is no implicit default; the environment variable is per-process, so on a multi-user server each user who opts in gets their own store unless an operator deliberately points everyone at a shared filesystem path
- Each environment: `<root>/<backend>-<sha256-16hex of its content key>` (e.g. `pixi-3f2a…`)
- Workflow trees: a symlink (`.pixi` for pixi rules, the venv path for venv rules) pointing into the store

**What `env gc` deletes:**

- Only store dirs **not referenced** by any discovered run checkpoint (`env_store_refs` in `.oxo-flow/checkpoint.json`), AND older than `--min-age-days`
- Checkpoint discovery covers the CURRENT workflow directory only — runs in other worktrees/workdirs sharing the store are invisible to GC and are protected **solely by the age gate**. The 90-day default is sized for that: keep it well above the longest interval between runs in any workdir sharing the store, and always check `--dry-run` output before a real collection
- Referenced dirs are always kept — a running or resumable run keeps its environments
- Young dirs are kept even when torn/incomplete: a fresh torn dir may be a concurrent run mid-setup, so the age gate protects those too
- Deleting a still-needed env is recoverable: the next run detects the broken link and rebuilds

```bash
# Preview
OXO_FLOW_ENV_STORE=~/.cache/oxo-flow/envs oxo-flow env gc --dry-run

Shared environment store: /home/user/.cache/oxo-flow/envs (3 env dirs)
  pixi-3f2a91b0c4d5e6f7 [pixi] referenced by a checkpoint — kept
      1.2 GiB /home/user/.cache/oxo-flow/envs/pixi-3f2a91b0c4d5e6f7
  venv-8b7c6d5e4f3a2b1c [venv] unreferenced and old enough — eligible
      310.4 MiB /home/user/.cache/oxo-flow/envs/venv-8b7c6d5e4f3a2b1c

Summary: 1 store dir(s) would be deleted, freeing ~310.4 MiB (dry run — nothing touched)
```

**Notes:**

- GC discovery covers the checkpoint of the workdir you run it from (`.oxo-flow/checkpoint.json`); runs in other trees are protected by the age gate. Check `--dry-run` output before a real run when multiple worktrees share one store
- `oxo-flow env gc` only ever deletes inside the store root — workflow-tree symlinks are never followed or removed, and store contents are never modified, only whole dirs deleted
- Store re-homing is best-effort and non-destructive: if the env cannot be moved into the store (cross-device, permissions), the run keeps the plain in-tree environment and simply misses the dedup

---

## Options

| Option | Short | Description |
|---|---|---|
| `--verbose` | `-v` | Enable debug-level logging |
| `--json` | — | Emit a machine-readable JSON document instead of text. Supported by `env list` and `env check`; `env create` and `env gc` reject it |

---

## Examples

```bash
# List available backends
oxo-flow env list

# Check a specific workflow
oxo-flow env check pipeline.oxoflow

# Machine-readable
oxo-flow env list pipeline.oxoflow --json
oxo-flow env check pipeline.oxoflow --json

# Opt into the shared env store for this shell session, then preview GC
export OXO_FLOW_ENV_STORE=~/.cache/oxo-flow/envs
oxo-flow env gc --dry-run
```

---

## Notes

- `env check` exits with code `1` if any environment validation fails
- `env list <workflow>` exits with code `1` on E026-invalid environment
  specifications (including operator preference exclusions and `[[references]]`
  environments) and prints no selected backend for them; `--json` reports the
  shared failure envelope with `code: "E026"`
- The check verifies backend availability **and** that a declared file-backed
  environment spec exists: `conda`/`mamba` YAML files and the `pixi` manifest
  are stat-checked at their resolved path (relative specs resolve against the
  workflow file's directory). Static spec-file checks apply only to the
  candidate(s) actually in contention for selection — the first host-usable
  candidate under `prefer`/operator preference, or every eligible candidate
  when none is usable (issue #1649) — so an unused fallback's missing spec
  does not fail `env check`, while a selected candidate's missing or invalid
  spec fails closed. Only genuinely **file-backed local** specs are
  resolved against that directory; inline conda package lists, bare
  environment names (for example `base`), and remote `conda` definitions
  (`https://…/environment.yaml`, which conda fetches itself) reach the
  backend verbatim and need no local file. An unqualified inline package
  list (`python=3.11 numpy`, with no `channel::package` token) is likewise
  accepted by `env check` but is not the `inline_conda_packages` form the
  backend creates from — it is treated as an environment name and fails at
  execution, so qualify packages with a channel (for example
  `conda-forge::numpy`) to use the inline-create path. A missing local spec
  fails `env check` with the resolved path instead of surfacing later as
  conda's `EnvironmentFileNotFound` mid-run. The check does not verify that named
  conda environments or Docker images are already present — it confirms that
  the required *type* of environment manager is installed.
- `env check` is a static check: it never creates, solves, or installs an
  environment. Environment creation — solver resolution, package downloads,
  and Anaconda Terms of Service acceptance — is verified only at run time, by
  the first `run`; the text output and the `--json` `note` field both say so.
- Run `env check` before submitting to a cluster to catch environment issues early
- [`oxo-flow test --deep`](test.md#deep-checks-deep) additionally reports
  warning [D002](../reference/glossary.md#diagnostic-codes) for every
  environment definition candidate, including venv directories and
  `venv_requirements` files (whose absence at run time is a warning, not a
  failure — the setup step skips `pip install`)
- Only **pixi** and **venv** environments participate in the shared store — by
  design, not an omission. Conda/mamba name-based environments already live in
  a shared central prefix (the engine's store could not deduplicate them
  further), conda prefix environments are not relocatable (absolute paths are
  baked into the env, so moving breaks activation), Docker and Singularity
  pull images into their own registries, and HPC modules are provided by the
  cluster. See [`env gc`](#env-gc) for store maintenance
