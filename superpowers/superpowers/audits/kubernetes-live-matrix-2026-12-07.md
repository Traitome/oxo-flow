# Kubernetes live-matrix gaps — kind qualification (OPT-18, 2026-12-07)

Live-campaign evidence for **OPT-18 / issue #1520** ("Cluster live-matrix
gaps"). The item was deferred pending a maintainer decision; the deferral was
lifted on 2026-12-05. The scope here is the Kubernetes matrix on the prepared
`tx-ubuntu` host using **kind**, not the AWS/GCP campaigns (#1390 remains
closed as not planned and was not reopened).

**Result: 4 of the 6 named Kubernetes gaps are now measured live** — PVC
provisioning, cancel reconciliation, crash recovery (including the re-attach
path that was mock-tested only), and image mode combined with a multi-node
`[cluster.volume]` — plus a re-qualification of the core
submit/observe/artifacts/logs and image-mode paths on a second runtime
(kind/containerd instead of k3s). **The other two stay deferred and named**:
HA / multi-control-plane (§7) and cloud-provider volumes (§8); a Tencent
Batch live re-test is also deferred for lack of credentials. No engine defect
was found; no production code changed. The harness is committed as
[`scripts/live/kubernetes/kind-live-matrix.sh`](../../../scripts/live/kubernetes/kind-live-matrix.sh).

Raw harness transcript (all commands and PASS/FAIL lines):
[`data/kubernetes-live-matrix-2026-12-07/harness.log`](data/kubernetes-live-matrix-2026-12-07/harness.log).

## 1. Environment (§8 provenance)

| Item | Value |
| --- | --- |
| Host | `tx-ubuntu` `VM-4-4-ubuntu`, Ubuntu 24.04.4 LTS, kernel `6.8.0-137-generic`, x86_64, 4 vCPU, 3.6 GiB RAM, 59 GiB root (5-12 GiB free during the campaign) |
| Cluster tool | **kind v0.25.0** (`go1.22.9 linux/amd64`), node image **`kindest/node:v1.31.2`** (pinned with `kind create --image`; the harness fails closed if creation fails) |
| Cluster runtime | Kubernetes **v1.31.2**, containerd **1.7.18**, node OS Debian GNU/Linux 12 (bookworm) inside the kind node containers (one shared host kernel) |
| Client | `kubectl` v1.31.4+k3s1 (pointed at kind's `~/.kube/config`; the host profile's stale `KUBECONFIG` is overridden by the harness) |
| Engine | oxo-flow `0.32.0`, source commit `a8831788` (branch `feat/1520-opt18-cluster-matrix`), **debug build** `cargo build -p oxo-flow-cli` with rustc 1.98.0; the checkout was rsynced without `.git`, so run logs record `git_sha="(none)"` (the tested engine code equals `a8831788`; this change adds scripts/docs only) |
| Images | `ubuntu:22.04` (`sha256:4c738ec3…`), `ubuntu:latest`, `busybox:1.36` (`sha256:b116e155…`), loaded into every node with `kind load docker-image` |
| NFS (multi-node) | host export `/srv/oxoflow` (`*(rw,sync,no_subtree_check,insecure,no_root_squash)`), nfs-kernel-server `1:2.6.4-3ubuntu5.1`; kind network gateway `172.20.0.1`; PV `nfs.server=172.20.0.1`, `path=/srv/oxoflow` |
| Workroot | `<HOST_HOME>/oxo-live`, mounted into every kind node with `extraMounts` so the single-node `hostPath` workdir is a real submit-host path |

## 2. Gap matrix

| Gap | Testable on kind? | Result | Evidence |
| --- | --- | --- | --- |
| Submit / observe / artifacts / logs (re-qualification on containerd) | Yes | **Measured** | §3.1 |
| PVC provisioning | Yes (kind ships the `standard` local-path provisioner; a static PV adds host-visible data) | **Measured** — dynamic claim bound by the provisioner, Job complete, verifier pod read the rule output from the claim; static hostPath PV produced host-visible output | §3.2 |
| Cancel reconciliation | Yes | **Measured** — SIGINT deleted the in-flight Job, exit 130, rule recorded interrupted/failed; SIGKILL + `resume --abandon-jobs` cancelled the live Job and re-ran it to success | §3.3 |
| Crash recovery / live re-attach | Yes | **Measured** — SIGKILLed driver left a truthful `cluster_jobs` record; `resume` waited for the live Job, adopted its success, submitted nothing new (Job count unchanged) | §3.4 |
| Image mode (`#1388`) | Yes | **Measured** — pods ran the declared `ubuntu:22.04` / `busybox:1.36` images, no docker socket or CLI, `provenance verify` 6/6 | §3.5 |
| Image mode + multi-node `[cluster.volume]` | Yes (three kind nodes: 1 control-plane + 2 workers, host NFS export) | **Measured** — three-node kind, NFS-backed PVC mounted at `/oxoflow`, array elements on both workers, dependent rule forced onto worker 2, outputs returned through NFS, `provenance verify` 3/3 | §3.6 |
| HA / multi-control-plane | Partly (kind can run 3 control planes behind a load balancer) | **Deferred** — feasibility and its precise limits are in §7 | §7 |
| Cloud-provider volumes (EBS/CBS/cloud volume classes) | No | **Deferred** — requires a cloud cluster and account credentials, none available; not attempted | §8 |
| Tencent Batch live re-test | No | **Deferred** — no Tencent credentials on the host (`TENCENTCLOUD_SECRET_ID`/`KEY` unset, `tccli` absent); the 2026-11-26 record stands | §8 |
| AWS/GCP Batch live campaigns | No | **Not reopened** — #1390 closed as not planned; no credentials | §8 |

## 3. Measured scenarios

Every scenario is executed by the committed harness against the shipped
binary; the harness asserts on Job/pod objects, submit-host files, checkpoint
contents, and CLI narration. Invocation:

```bash
export PATH=$HOME/.local/bin:$PATH
OXO_BIN=$HOME/oxo-flow-opt18/target/debug/oxo-flow \
  bash scripts/live/kubernetes/kind-live-matrix.sh all
```

The harness creates `oxoflow-live-single` (one control-plane node, `extraMounts`
workroot), runs the single-node scenarios, deletes it, then creates
`oxoflow-live-multi` (control-plane + two workers) for the multi-node scenario,
and deletes both on exit unless `KEEP=1`. The final `all` invocation reported
**`64 passed, 0 failed, 0 skipped`** (run id `1796580643-2317771`; the
transcript is the committed `harness.log`).

### 3.1 Baseline: submit / observe / artifacts / logs

Three rules (`make` writes `a.txt`, `derive` consumes it and writes `b.txt`,
`logger` prints to stdout), `run --profile k8s --provenance`:

```text
Cluster: submitting 3 jobs to kubernetes (max 4 in flight)
Cluster: 3 succeeded, 0 failed, 0 skipped
a.txt: stage=make pod=oxoflow-make-1183f57a-t7gmc kernel=6.8.0-137-generic
b.txt: stage=make … / stage=derive pod=oxoflow-derive-02e2edff-pqdxz
kubectl logs job/oxoflow-logger-… → hello-from-kind-pod
provenance verify → Summary: 2 matched, 0 mismatched, 0 missing
```

### 3.2 PVC provisioning

**Dynamic provisioning.** A `PersistentVolumeClaim` with
`storageClassName: standard` (kind's local-path provisioner), profile
`[cluster.volume] kind = "pvc" claim_name = … volume_root = <submit-host dir>
mount_root = "/oxoflow"`. The Job rendered
`volumes=[{persistentVolumeClaim:{claimName: …}}]` and
`mounts=[{mountPath:"/oxoflow"}]`; the claim bound (`Bound`,
`pvc-…`), the rule succeeded (`1 succeeded, 0 failed`), and a verifier pod
mounting the same claim read the rule's output back:

```text
pvc-ok pod=oxoflow-write-678baf6c-4vlmm at=2026-12-06T18:11:56+00:00
```

**Static provisioning with host-visible data.** A `hostPath` PV whose path is
the submit-host volume root (shared into the node by `extraMounts`) backed the
claim; the rule wrote `pvc.txt` and the file was present at the submit-host
workdir. The rendered pod spec contains the claim and **no** `hostPath`, the
rendered command uses the in-pod mount root (`/oxoflow/run` — the hostPath
fallback would carry the submit-host workdir path instead), and the harness
runs `provenance verify` on the completed run (1 matched).

Note the volume contract this exercises: the in-pod workdir must already exist
on the volume (the engine does not create it). The harness pre-creates
`/oxoflow/run` inside the dynamic claim with a setup pod; for the static PV the
submit-host workdir is the volume content. `volume_root` must name the
**claim's** submit-host mount point (for an NFS export, the export root — a
one-directory-off value renders `/oxoflow/run` where the pod sees
`/oxoflow/<subdir>/run`, and the rule dies on `cd`).

### 3.3 Cancel reconciliation

**SIGINT.** A `sleep 600` rule; SIGINT once the Job's pod is Running:

```text
WARN interrupt received — cancelling in-flight jobs signal=SIGINT cancelled=1
Cancelled: interrupted by SIGINT; in-flight jobs cancelled
driver exit=130
kubectl get jobs → No resources found
checkpoint: failed_rules = ["slow"], cluster_jobs absent, running_rules absent
```

**`resume --abandon-jobs`.** SIGKILL the driver while the Job runs, then
`resume <checkpoint> --abandon-jobs`:

```text
Note: --abandon-jobs: live recorded jobs will be cancelled, not waited for
⊝ short: cancelled kubernetes job oxoflow-short-c776fd11 (--abandon-jobs) — it will re-run
Cluster: 1 succeeded, 0 failed, 0 skipped
short.txt = done
```

The re-run is a new Job (new run-scope suffix after the cancelled one was
deleted); the checkpoint ends with `completed_rules = ["short"]`, no
`cluster_jobs`.

### 3.4 Crash recovery and live re-attach (#1427)

A rule that sleeps 25 s then writes `out.txt`; SIGKILL the driver once its pod
is Running:

```text
driver exit=137
kubectl get jobs → oxoflow-work-9592e3d7   Running   0/1
checkpoint cluster_jobs = {"work": {"job_id": "oxoflow-work-9592e3d7", "backend": "kubernetes", …}}
completed_rules = [], running_rules = None
```

`resume .oxo-flow/checkpoint.json`:

```text
Cluster: re-attaching to 1 job recorded scheduler job(s) (recorded profile 'k8s')
  ... waiting for 1 of 1 recorded scheduler job(s) to settle: oxoflow-work-9592e3d7
  ✓ work: kubernetes job oxoflow-work-9592e3d7 finished successfully — adopted from the scheduler
Cluster: everything is up to date — nothing to submit
resume exit=0; cluster_jobs cleared; completed_rules = ["work"]
Job count before/after resume: 1 / 1 (no duplicate submission)
out.txt = crash-ok
```

This is the live counterpart of the mock-scheduler re-attach tests: the
scheduler-side Job kept running while the driver was dead, and the resumed
process adopted it instead of re-submitting.

### 3.5 Image mode (#1388)

Two docker-environment rules (`ubuntu:22.04`, `busybox:1.36`), run with
`OXO_FLOW_K8S_DOCKER_SOCKET` and `OXO_FLOW_K8S_IMAGE_RENDER` explicitly unset:

```text
Cluster: 2 succeeded, 0 failed, 0 skipped
os.txt = VERSION_ID=22.04          (node OS is Debian 12, host is Ubuntu 24.04)
socket.txt = socket-absent
docker_cli.txt = docker-cli-absent
bb_bash.txt = bash-absent          (busybox has no bash; the sh shim ran it)
rendered images: busybox:1.36 (render=image), ubuntu:22.04 (render=image)
provenance verify → cluster images: 2 rule(s) … Summary: 6 matched, 0 mismatched, 0 missing
```

### 3.6 Multi-node `[cluster.volume]` + image mode

Three kind nodes (control-plane + two workers), a static NFS PV/PVC over the host
export, the run workdir **inside** the export, and a fan-out workflow (2-element
`make` array + `fold`) where each rule declares `docker = "ubuntu:22.04"`.
Each array element requests 3 CPUs (two cannot fit on one 4-CPU node), so the
scheduler must spread them; once both elements were Running the harness
cordoned worker 1 so `fold` could only land on worker 2 (an environment
manipulation, stated as such). kind taints the control-plane, so workloads
never run there.

```text
Cluster: 3 succeeded, 0 failed, 0 skipped
pod placement (from the committed harness log):
  oxoflow-array-make-2e643668-0-mkblc=worker2
  oxoflow-array-make-2e643668-1-jb6bv=worker1
  oxoflow-fold-1e859363-fd86c=worker2
Job volumes = [{name: oxoflow-shared, persistentVolumeClaim: {claimName: oxoflow-nfs-…}}]
Job mounts  = [{mountPath: "/oxoflow", name: "oxoflow-shared"}]   (no hostPath anywhere)
Job args    = … sh "/oxoflow/oxoflow-live-mn-…/run/.oxo-flow/runs/…/jobs/make/chunk-1/cmd.${INDEX}.sh"
Job images  = ubuntu:22.04
raw/S1.txt, raw/S2.txt, final.txt present on the submit host through the NFS export
provenance verify → Summary: 3 matched, 0 mismatched, 0 missing
```

The output files record the pod hostname, kernel, and `workdir-fs=<export>
nfs4`, proving the writes traversed the NFS mount rather than a submit-host
`hostPath`.

## 4. Gap closures and what they do NOT prove

| Gap | Now measured | Still not proven |
| --- | --- | --- |
| PVC provisioning | claim rendering, dynamic local-path binding, static PV binding, pod write/read, host-visible static PV data | dynamic **network** provisioners (NFS subdir, CSI), PVC expansion/snapshots, cloud volume classes |
| Cancel reconciliation | SIGINT cancel (job deleted, run recorded), `resume --abandon-jobs` (live job cancelled, re-run) | cancel during driver death + automatic scheduler-side cleanup (the engine deliberately leaves the choice to the operator) |
| Crash recovery | truthful `cluster_jobs` record, re-attach wait/adopt, no duplicate submission, output-manifest re-check on resume | node loss, kubelet loss, apiserver outage (see §7), pod eviction/backoff semantics |
| Image mode | pod runs the declared image, bash-less shim, no daemon/socket, `cluster_images` provenance | image pull failures, private registries, node-side digest attestation (the recorded digest is submit-host docker evidence) |
| Image + multi-node volume | both nodes used, NFS-backed PVC, in-pod path rewrite, outputs through NFS, provenance closure | cordon-free placement forcing (the fold placement used a cordon), true multi-host (kind nodes share one kernel), pod-to-pod networking |

## 5. Runtime differences from the k3s campaigns

- kind nodes are **docker containers on one host sharing one kernel**; the
  prior k3s campaigns ran on the host (single node) or two Lima VMs (separate
  kernels). The kind matrix therefore does not add a multi-host claim.
- The workdir `hostPath` on kind refers to the **node container's** filesystem;
  the harness mounts the submit-host workroot into every node with
  `extraMounts`, which is what makes single-node `hostPath` outputs (and the
  static PV) host-visible. Without it, outputs stay inside the node.
- The NFS PV is statically provisioned; kind ships `local-path` (node-local)
  as its default StorageClass, and no dynamic NFS/CSI provisioner was
  installed.
- kind taints the control-plane, so a multi-node workload layout needs at
  least two worker nodes (the first draft used one control-plane + one worker
  and the second array element could never schedule).
- Ports/network: the kind network gateway (`172.20.0.1`) is the NFS server
  address from inside the nodes; the kubeconfig endpoint is kind's
  external-facing mapping on the host.

## 6. Committed harness inventory

- [`scripts/live/kubernetes/kind-live-matrix.sh`](../../../scripts/live/kubernetes/kind-live-matrix.sh) —
  modes `single`, `multinode`, `all`; refuses to run over existing clusters;
  prints `PASS`/`FAIL`/`SKIP` and exits non-zero on any failure.
- Workflows under
  [`scripts/live/kubernetes/workflows/`](../../../scripts/live/kubernetes/workflows/):
  `basic.oxoflow`, `image.oxoflow`, `pvc.oxoflow`, `cancel.oxoflow`,
  `crash.oxoflow`, `abandon.oxoflow`, `multinode.oxoflow`.
- The harness is host-driven (Linux + docker + kind + kubectl) rather than a
  `cargo test`: it executes the same binary an operator runs and asserts on
  real scheduler state. It is not part of `make ci` (no privileged/container
  runtime in CI), matching the `desktop-smoke` / `bench-execution` pattern.
- Bootstrap is fail-closed: a failed `kind create` stops the run, and every
  scenario asserts `kubectl config current-context` is the kind cluster under
  test before any `kubectl delete` — a stale host context can never be
  targeted.
- Provenance-verify logs committed as evidence are the files the harness
  itself wrote (`verify.log`); the harness asserts baseline 2/2, image 6/6,
  static PVC 1/1, and multinode 3/3.
- The prior k3s campaigns left reproduction sketches, not scripts; the
  baseline and image-mode scenarios reproduce their core steps (submit,
  observe, artifacts, logs, image rendering) so the new runtime is compared
  against the already-qualified behaviour, not just against new assertions.

## 7. HA / multi-control-plane decision

kind can run multiple control planes behind an external load balancer, so an
apiserver-endpoint failover is constructible. It is **deferred as production
evidence** for two independent reasons:

- **Semantics.** Even a successful probe on this host would measure a
  load-balancer/container restart on one machine with one shared kernel, not
  control-plane failover across independent hosts. A meaningful HA
  qualification needs ≥3 independent control-plane hosts (or a managed
  cluster) with a real external API endpoint, plus node-loss and partition
  drills.
- **Host budget.** The prepared host is a 4-vCPU / 3.6 GiB VM. A 3-control-plane
  kind cluster plus the kind load balancer and a workload leaves little
  headroom (the multi-node bootstrap alone took minutes of wall time here, and
  the campaign already pruned images to keep ~5 GiB free). A resource-starved
  probe would say more about the host than about HA.

The honest statement therefore remains: **HA, multi-control-plane, and
apiserver-failover behaviour are not qualified.** The engine's poll path has
no kubectl-level retry (a non-zero `kubectl` exit is an error), which is the
specific behaviour a future HA campaign should measure first.

## 8. Deferred items (named, not claimed)

- **HA / multi-control-plane** — see §7.
- **Cloud-provider volumes** (EBS/CBS/cloud volume classes) — no cloud
  cluster/credentials on the host; the NFS and hostPath PV/PVC shapes are
  measured, vendor volume plugins are not.
- **Tencent Batch live re-test** — no Tencent credentials on the host
  (`TENCENTCLOUD_SECRET_ID`/`TENCENTCLOUD_SECRET_KEY` unset; `tccli` absent).
  The 2026-11-26 live record
  ([`tencent-batch-live-2026-11-26.md`](tencent-batch-live-2026-11-26.md))
  stands; the live array/artifact-pull campaign remains outstanding.
- **AWS/GCP Batch** — #1390 remains closed as not planned; no credentials; not
  reopened by OPT-18.
- **Production-scale and node-loss behaviour** — not exercised (see §4/§5).

## 9. Reproduction

```bash
# host: docker + kind + kubectl + the built CLI + an NFS export for multinode
export PATH=$HOME/.local/bin:$PATH
git clone <repo> ~/oxo-flow && cd ~/oxo-flow
cargo build -p oxo-flow-cli

# single-node scenarios (baseline, image, PVC, cancel, crash/abandon)
OXO_BIN=target/debug/oxo-flow scripts/live/kubernetes/kind-live-matrix.sh single

# multi-node NFS scenario (deletes the single-node cluster first)
sudo exportfs -ra   # export /srv/oxoflow to the kind network
OXO_BIN=target/debug/oxo-flow scripts/live/kubernetes/kind-live-matrix.sh multinode

# everything
OXO_BIN=target/debug/oxo-flow scripts/live/kubernetes/kind-live-matrix.sh all
```
