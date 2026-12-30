# Use Environments

This guide provides practical recipes for the environment backends supported
by oxo-flow. The engine ships eight backends: `conda`, `mamba`, `pixi`,
`docker`, `singularity`, `venv`, `modules` (HPC environment modules), and
`system` (the implicit fallback when a rule declares no environment).
Recipes below cover the most commonly used ones; `mamba` uses the same YAML
syntax as `conda`, and `modules` takes a list of HPC module names.

---

## Conda Environments

### Create an environment file

```yaml
# envs/alignment.yaml
name: alignment
channels:
  - bioconda
  - conda-forge
dependencies:
  - bwa=0.7.19
  - samtools=1.24
  - picard=3.1.1
```

### Reference it in a rule

```toml
[[rules]]
name = "align"
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem ref.fa reads.fastq.gz | samtools sort -o aligned.bam"
```

### How it works

1. oxo-flow checks if the environment already exists (keyed by the YAML specification)
2. If not, it creates it from the YAML file
3. The shell command runs inside the environment via `conda run --no-capture-output -n <env-name> bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; <command>'`, where `<env-name>` is the `name:` from your YAML plus a short content-hash suffix for file specs (`<name>-<hash8>`, see workflow-format) — so two different YAMLs that happen to share a name never collide
4. The environment is created once and reused by every rule that references the same YAML

!!! tip "Reuse environments"
    Multiple rules can share the same conda YAML file. oxo-flow creates the environment once and reuses it — identical YAML content reuses the same env even across workflows.

---

## Docker Containers

### Use a BioContainers image

```toml
[[rules]]
name = "align"
environment = { docker = "quay.io/biocontainers/bwa:0.7.19--h577a1d6_1" }
shell = "bwa mem ref.fa reads.fastq.gz | samtools sort -o aligned.bam"
```

### Use a custom image

```toml
environment = { docker = "myregistry.io/my-tools:1.0.0" }
```

### Volume mounting

oxo-flow automatically mounts the working directory into the container. Input and output paths are resolved relative to the mount point.

### Pull policy

Images are pulled on first use. If you need offline operation, pre-pull images:

```bash
docker pull quay.io/biocontainers/bwa:0.7.19--h577a1d6_1
```

Bare image names get one automatic retry against quay.io after a Docker
Hub miss — Biocontainers publishes on quay.io, not Docker Hub:

- `biocontainers/bwa:0.7.17` → retried as `quay.io/biocontainers/bwa:0.7.17`
- `bwa:0.7.17` (single name) → retried as `quay.io/biocontainers/bwa:0.7.17`

Explicit registries (`quay.io/…`, `docker.io/…`, `localhost:5000/…`) are
pulled verbatim and never shadowed by the retry.

---

## Singularity / Apptainer

### Pull from Docker Hub

```toml
[[rules]]
name = "align"
environment = { singularity = "docker://quay.io/biocontainers/bwa:0.7.19--h577a1d6_1" }
shell = "bwa mem ref.fa reads.fastq.gz > aligned.sam"
```

### Use a local SIF file

```toml
environment = { singularity = "/shared/containers/bwa-0.7.17.sif" }
```

### HPC considerations

Singularity is the preferred container runtime for HPC clusters because it:

- Does not require root privileges
- Integrates with cluster schedulers (SLURM, PBS)
- Supports shared filesystem mounts automatically

On the cluster path (`run --profile` / `cluster submit`), a pull URI is
resolved on the submit host to a local SIF before job submission, so compute
nodes need no registry access. For air-gapped sites, pre-stage the SIF on a
shared filesystem and map the URI with `[cluster.singularity_sifs]` or
`cluster submit --singularity-sif URI=PATH`. See
[Run on a cluster](run-on-cluster.md#environment-wrapping).

---

## Pixi Environments

### Create a pixi.toml

```toml
# pixi.toml — at the workflow root (the directory you run oxo-flow from)
[project]
name = "qc-tools"
channels = ["bioconda", "conda-forge"]
platforms = ["linux-64"]

[dependencies]
fastqc = "0.12.1"
fastp = "0.23.4"
```

### Reference in a rule

The `pixi` value is the path to the **manifest file** (`pixi.toml`),
relative to the workflow root:

```toml
[[rules]]
name = "fastqc"
environment = { pixi = "pixi.toml" }
shell = "fastqc input.fastq.gz -o qc/"
```

oxo-flow runs `pixi install --manifest-path pixi.toml` once, then wraps the
command as `pixi run --manifest-path pixi.toml bash -c '<command>'` — the
`bash -c` wrapper keeps shell operators and multi-line scripts inside the
pixi environment (`pixi run` is a child-process env, not a PATH mutation).

---

## Python Virtual Environments

### Create a requirements file

```text
# envs/requirements.txt
pandas>=2.0
matplotlib>=3.8
seaborn>=0.13
```

### Reference in a rule

The `venv` value is the **directory** where the virtual environment is
created; the requirements file goes in the separate `venv_requirements`
field (defaults to `requirements.txt` in the working directory):

```toml
[[rules]]
name = "plot_results"
environment = { venv = "venv/", venv_requirements = "envs/requirements.txt" }
shell = "python scripts/plot.py --input results.csv --output plot.png"
```

### How it works

1. oxo-flow creates the venv at the given directory with `python3 -m venv` (or reuses it if it already exists)
2. Packages from the requirements file are installed with pip
3. The shell command runs with the venv activated (`source <dir>/bin/activate && <command>`)

---

## Environments on Cluster Backends

Local runs always execute the environment wrapper on the machine running
oxo-flow (`docker run`, `singularity exec`, `conda run`, …). On the
**Kubernetes** cluster backend a container environment is instead rendered as
the pod's own image, so the pod needs no container runtime:

| Declared environment | Kubernetes rendering | Local run (unchanged) |
|---|---|---|
| `docker = "<image>"` | **Image mode** — pod `image:` = `<image>`, no wrapper | `docker run` wrapper |
| `singularity = "docker://<image>"` | **Image mode** — pod `image:` = the underlying `<image>` | `singularity exec` on the pulled SIF |
| `singularity = "/path/x.sif"` or another URI scheme | **Wrapper fallback** — folded `singularity exec` runs in the pod (cannot get a runtime-bearing base image: adding `docker` wins `kind()` → image mode) | `singularity exec` |
| `conda` / `mamba` / `pixi` | **Wrapper fallback** — folded runtime wrapper runs in the pod; declare `docker = "<image with the runtime>"` too (these rank above `docker`) | native wrapper |
| `venv` | **Wrapper fallback** — activation runs in the pod (adding `docker` wins `kind()` → image mode; bake or run locally) | native wrapper |
| `modules` | **Wrapper fallback** — `module load` runs in the pod shell (`modules` + `docker` is rejected) | native `module load` |
| no environment | **`system`** — no wrapper exists; the command runs in `ubuntu:latest` (the historical pod base image) | host shell |

Image mode applies `OXO_REGISTRY_MIRRORS` when the manifest's `image:` field is
rendered; the environment identity (cache key, run provenance) keeps the
workflow-declared spec, so a mirrored box and a direct box agree. It also keeps
the local container wrapper's shell contract: the pod starts `/bin/sh` and runs
the rule text (and each Indexed-Job command file) with bash when the image has
it, else with `sh`, so a bash-less image still starts and a bash-bearing image
keeps `set -euo pipefail`/`[[ ]]` semantics.

Fallbacks are visible in the Job manifest (`oxoflow.io/environment-render:
wrapper-fallback`; a `system` rule is `system`) and in one warning per rendered
Job. `OXO_FLOW_K8S_IMAGE_RENDER=0` forces the fallback box-wide (the warning
then says rendering is disabled, not impossible). The fallback pod's base image
is `ubuntu:latest` unless the rule also declares `docker`: `mamba`/`conda`/`pixi`
rank above `docker`, so those can pair a runtime-bearing base image with their
wrapper and run; a local SIF and `venv` rank below `docker` (adding an image
flips to image mode), and `modules` + `docker` is rejected — those three are
rendered and warned about but cannot execute on Kubernetes today: bake an image
and declare `docker = …`, or run them on a local/HPC backend. The fallback is
also functional for a docker rule that opts out (pair it with
`OXO_FLOW_K8S_DOCKER_SOCKET=1`) and for a `system` rule that invokes docker
itself.

The full matrix, provenance record, and limits are documented in
[Run on a Cluster → Container environments on Kubernetes](run-on-cluster.md#container-environments-on-kubernetes).

---

## Mixing Backends in One Workflow

```toml
[[rules]]
name = "align"
environment = { docker = "biocontainers/bwa:0.7.19--h577a1d6_1" }
# ...

[[rules]]
name = "call_variants"
environment = { conda = "envs/gatk.yaml" }
# ...

[[rules]]
name = "annotate"
environment = { singularity = "docker://ensemblorg/ensembl-vep:112.0" }
# ...

[[rules]]
name = "report"
environment = { venv = "venv/", venv_requirements = "envs/requirements.txt" }
# ...
```

### Priority and fallback within one rule

Declaring one backend per rule with no `prefer` is the default and selects it
directly with no fallback; adding `system` to `prefer` is the explicit
host-shell fallback opt-in. When a workflow really ships two non-equivalent
backends for the same rule — e.g. a pixi environment with a conda fallback
for machines where pixi is not installed — list them in an explicit priority
order (issue #1605):

```toml
environment = { pixi = "envs/pixi.toml", conda = "envs/tools.yaml", prefer = ["pixi", "conda"] }
```

The resolver tries the candidates in `prefer` order and uses the first one
usable on the execution host (Docker also checks the daemon answers); fallback
is opt-in by the author. Declaring several backends without `prefer` is
validation error `E026`. Operators can override the order host-wide without
editing the workflow via `OXO_FLOW_ENV_PREFER=pixi,conda` or `[cluster]
environment_prefer = [...]` in a cluster profile; the override replaces the
author's `prefer` and restricts eligibility, failing closed when it excludes
every declared backend. On cluster paths the generated job script is wrapped
for the backend selected from the submit host's view (compute-node capability
is not probed); `run --locked` fails if the host would select a different
backend than the lock pinned. Static spec-file checks follow the same
selection (issue #1649): only the candidate(s) in contention — the first
host-usable candidate, or every eligible candidate when none is usable — are
checked, so an unused fallback's missing or invalid spec does not fail the
run.
The backend actually selected is recorded in
the checkpoint and report, and switching it (including a capability fallback)
re-runs previously completed rules.

---

## Mamba and HPC Modules

The `mamba` backend uses the exact same YAML format as `conda` with a faster
solver (and falls back to conda when only conda is installed); the `modules`
backend loads HPC environment modules (`Lmod`/Environment Modules) before the
rule's shell command. Both have dedicated walkthroughs in the
[Environment Management tutorial](../tutorials/environment-management.md#mamba)
— see its [HPC Modules](../tutorials/environment-management.md#hpc-modules)
section for `modules = ["gcc/11.2.0", …]` recipes.

The `modules` backend is host-verified under the rule shell's environment
policy (`PATH`, `HOME`, `LANG`, `LC_*`, `OXO_FLOW_ENV_PASSTHROUGH`, and the
rule's declared `envvars`): `env check` and the `run` preflight/bootstrap
load every declared module sequentially through the host module system (using
the same init chain as the rule wrapper) before reporting the environment
ready. A typo or missing module fails closed with the module name and reason
in the error; failure diagnostics printed even on exit 0 are caught, and a
broken `modulecmd`/`module` wrapper is reported as found-but-broken rather
than not installed. Ambient `MODULEPATH` is hidden from rule shells, so declare
it in `rules.envvars` or pass it through `OXO_FLOW_ENV_PASSTHROUGH`. Probes are
cached per rule environment + module list and bounded by
`OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` (default 30 s). Static
`validate` checks remain offline and host-independent, and hosts without a
module system keep the existing unavailable-backend diagnosis.

---

## Checking Availability

```bash
# List all backends available on this system
oxo-flow env list

# Check all environments in a specific workflow
oxo-flow env check pipeline.oxoflow
```

`env check` also resolves declared HPC module names through the host module
system, so a missing module on the target host is reported before a run rather
than inside the first rule shell. It is a static check: environment creation
(solver resolution, downloads, and Anaconda Terms of Service acceptance) is
verified only at run time, by the first `run`.

---

## Troubleshooting

| Problem | Solution |
|---|---|
| `conda: command not found` | Install Miniconda/Miniforge and ensure `conda` is on your `$PATH` |
| `CondaToSNonInteractiveError` / `Terms of Service have not been accepted` on the first run | Accept the Anaconda Terms of Service with the two `conda tos accept` commands (see [troubleshooting](troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)), or install Miniforge3 (conda-forge by default, no ToS gate) |
| Docker permission denied | Add your user to the `docker` group or use Singularity |
| Singularity pull fails | Check network access and `OXO_REGISTRY_MIRRORS`; pre-stage SIFs / map URIs with `[cluster.singularity_sifs]` or `cluster submit --singularity-sif`, or pre-pull images with `singularity pull` |
| Pip install fails in venv | Ensure `python3` and `pip` are available on the system |

---

## See Also

- [Environment Management tutorial](../tutorials/environment-management.md) — getting started with environments
- [Environment System reference](../reference/environment-system.md) — architecture details
