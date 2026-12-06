#!/usr/bin/env bash
# Kubernetes live-matrix qualification on kind (OPT-18, issue #1520).
#
# Drives the SHIPPED oxo-flow binary against a real kube-apiserver and a real
# kubelet (kind = kindest/node running under docker). Every scenario asserts on
# observable state (Job/pod objects, files on the submit host, checkpoint
# contents, CLI narration), never on mocks.
#
# Usage:
#   OXO_BIN=/path/to/oxo-flow scripts/live/kubernetes/kind-live-matrix.sh [single|multinode|all]
#
# Prerequisites on a Linux host:
#   - docker, kind (https://kind.sigs.k8s.io), kubectl
#   - OXO_BIN built from the tree under test
#   - docker images ubuntu:22.04, ubuntu:latest, busybox:1.36 (the script pulls
#     them if missing)
#   - for `multinode`: an NFS export of NFS_EXPORT (default /srv/oxoflow)
#     reachable from the kind nodes; the audit host exports it with
#     `*(rw,sync,no_subtree_check,insecure,no_root_squash)`. The scenario
#     SKIPs (never passes silently) when the export is unusable.
#
# Environment:
#   OXO_BIN       CLI binary under test (default: target/debug/oxo-flow)
#   WORKROOT      host directory shared with the kind nodes via extraMounts
#                 (default: $HOME/oxo-live)
#   NFS_EXPORT    host path exported over NFS for the multi-node scenario
#                 (default: /srv/oxoflow)
#   RUN_ID        suffix for cluster-scoped object names (default: pid+time)
#   KIND_NODE_IMAGE  kindest/node image pinned in every `kind create` (default:
#                 kindest/node:v1.31.2 — the Kubernetes version the audit records)
#   KEEP=1        leave the kind clusters running for inspection
#   SKIP_SINGLE=1 / SKIP_MULTI=1  restrict `all`
#
# The multi-node scenario leaves its workdir under $NFS_EXPORT (evidence);
# remove it manually after inspection.
#
# Exit: 0 when every executed scenario passed; 1 on any failure or missing
# prerequisite (skipped scenarios are not failures and print SKIP).
set -u

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
WF_DIR=$SCRIPT_DIR/workflows
OXO_BIN=${OXO_BIN:-$(cd "$SCRIPT_DIR/../../.." && pwd)/target/debug/oxo-flow}
KIND=${KIND:-kind}
# kind is often installed into ~/.local/bin (not always on a non-login PATH)
if ! command -v "$KIND" >/dev/null 2>&1 && [ -x "$HOME/.local/bin/kind" ]; then
  KIND=$HOME/.local/bin/kind
fi
KUBECTL=${KUBECTL:-kubectl}
# kind writes its kubeconfig to ~/.kube/config; pin it explicitly so a stale
# exported KUBECONFIG from the host profile cannot leak into the run.
export KUBECONFIG=${OXO_KIND_KUBECONFIG:-$HOME/.kube/config}
# Pin the node image: kind v0.25.0 defaults to kindest/node:v1.31.2, but an
# unpinned default can move between kind releases and silently change the
# recorded Kubernetes version.
KIND_NODE_IMAGE=${KIND_NODE_IMAGE:-kindest/node:v1.31.2}
WORKROOT=${WORKROOT:-$HOME/oxo-live}
NFS_EXPORT=${NFS_EXPORT:-/srv/oxoflow}
RUN_ID=${RUN_ID:-$(date +%s)-$$}
KEEP=${KEEP:-0}
MODE=${1:-all}

SINGLE_CLUSTER=oxoflow-live-single
MULTI_CLUSTER=oxoflow-live-multi
CREATED_CLUSTERS=()
PASSES=0
FAILS=0
SKIPS=0

pass() { PASSES=$((PASSES + 1)); echo "PASS: $*"; }
fail() { FAILS=$((FAILS + 1)); echo "FAIL: $*"; }
skip() { SKIPS=$((SKIPS + 1)); echo "SKIP: $*"; }

check_eq() { # label actual expected
  if [ "$2" = "$3" ]; then pass "$1 ($2)"; else fail "$1: expected '$3', got '$2'"; fi
}
check_grep() { # label file pattern
  if grep -q -- "$3" "$2" 2>/dev/null; then pass "$1"; else fail "$1 (pattern '$3' absent from $2)"; fi
}

# Fail closed unless the active kubeconfig context is the kind cluster under
# test. Destructive `kubectl delete jobs/pods` calls must never run against a
# stale context left in ~/.kube/config by another tool.
require_kind_context() { # cluster-name
  local expected="kind-$1" actual
  actual=$("$KUBECTL" config current-context 2>/dev/null)
  if [ "$actual" = "$expected" ]; then
    pass "kubeconfig context is $expected"
    return 0
  fi
  fail "kubeconfig context is '$actual', expected '$expected' — refusing destructive operations"
  return 1
}

# `kubectl get jobs | wc -l` collapses a kubectl failure to 0. Echo the count
# and return non-zero when kubectl itself failed.
count_jobs() {
  local out rc
  out=$("$KUBECTL" get jobs --no-headers 2>/dev/null); rc=$?
  [ "$rc" -eq 0 ] || return "$rc"
  printf '%s\n' "$out" | grep -c . || true
}

cleanup() {
  [ "$KEEP" = "1" ] && { echo "KEEP=1: leaving clusters: ${CREATED_CLUSTERS[*]:-none}"; return; }
  for c in "${CREATED_CLUSTERS[@]:-}"; do
    [ -n "$c" ] && "$KIND" delete cluster --name "$c" >/dev/null 2>&1
  done
}
trap cleanup EXIT

require_tools() {
  local missing=0
  for t in docker "$KIND" "$KUBECTL"; do
    command -v "$t" >/dev/null 2>&1 || { echo "missing required tool: $t" >&2; missing=1; }
  done
  [ -x "$OXO_BIN" ] || { echo "OXO_BIN is not executable: $OXO_BIN" >&2; missing=1; }
  [ "$missing" = "0" ] || exit 1
  for img in ubuntu:22.04 ubuntu:latest busybox:1.36; do
    docker image inspect "$img" >/dev/null 2>&1 || docker pull "$img" >/dev/null || exit 1
  done
}

cluster_exists() { "$KIND" get clusters 2>/dev/null | grep -qx "$1"; }

create_single_cluster() {
  if cluster_exists "$SINGLE_CLUSTER"; then
    echo "cluster $SINGLE_CLUSTER already exists; delete it first (kind delete cluster --name $SINGLE_CLUSTER)" >&2
    exit 1
  fi
  mkdir -p "$WORKROOT"
  cat > "$WORKROOT/.kind-single.yaml" <<EOF
kind: Cluster
apiVersion: kind.x-k8s.io/v1alpha4
nodes:
- role: control-plane
  extraMounts:
  - hostPath: $WORKROOT
    containerPath: $WORKROOT
EOF
  if ! "$KIND" create cluster --name "$SINGLE_CLUSTER" --image "$KIND_NODE_IMAGE" \
      --config "$WORKROOT/.kind-single.yaml" --wait 240s >/dev/null 2>&1; then
    fail "kind create cluster $SINGLE_CLUSTER failed — refusing to run scenarios"
    return 1
  fi
  CREATED_CLUSTERS+=("$SINGLE_CLUSTER")
  "$KUBECTL" config use-context "kind-$SINGLE_CLUSTER" >/dev/null
  require_kind_context "$SINGLE_CLUSTER" || return 1
  for img in ubuntu:22.04 ubuntu:latest busybox:1.36; do
    "$KIND" load docker-image "$img" --name "$SINGLE_CLUSTER" >/dev/null 2>&1
  done
}

# wait for the single Job in the namespace to reach a running pod; echoes the job name
wait_job_running() {
  local job="" phase=""
  for _ in $(seq 1 90); do
    job=$("$KUBECTL" get jobs -o jsonpath='{.items[0].metadata.name}' 2>/dev/null)
    if [ -n "$job" ]; then
      phase=$("$KUBECTL" get pods -l "batch.kubernetes.io/job-name=$job" \
        -o jsonpath='{.items[0].status.phase}' 2>/dev/null)
      [ "$phase" = "Running" ] && { echo "$job"; return 0; }
    fi
    sleep 1
  done
  return 1
}

write_profile() { # dir backend-name [volume lines...]
  local dir=$1 backend=$2
  shift 2
  mkdir -p "$dir/profiles"
  {
    echo '[cluster]'
    echo "backend = \"$backend\""
    echo 'max_submitted = 4'
    echo 'poll_interval = "2s"'
    for line in "$@"; do echo "$line"; done
  } > "$dir/profiles/k8s.toml"
}

### scenarios -----------------------------------------------------------------

scenario_baseline() {
  echo
  echo "===== SCENARIO baseline: submit/observe/artifacts/logs ====="
  require_kind_context "$SINGLE_CLUSTER" || return 1
  local dir=$WORKROOT/k8s-live-baseline-$RUN_ID
  rm -rf "$dir"; mkdir -p "$dir"
  write_profile "$dir" kubernetes
  cp "$WF_DIR/basic.oxoflow" "$dir/"
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  (
    cd "$dir" || exit 1
    timeout 300 "$OXO_BIN" run basic.oxoflow --profile k8s --provenance > run.log 2>&1
  )
  check_eq "baseline run exit" "$?" "0"
  check_grep "baseline all rules succeeded" "$dir/run.log" "3 succeeded, 0 failed"
  check_grep "baseline make output" "$dir/a.txt" "stage=make"
  check_grep "baseline derive output" "$dir/b.txt" "stage=derive"
  local logs
  logs=$("$KUBECTL" logs "job/$(cd "$dir" && "$KUBECTL" get jobs --no-headers | awk '/oxoflow-logger/{print $1; exit}')" 2>&1)
  case "$logs" in
    *hello-from-kind-pod*) pass "baseline cluster logs returned the pod stdout" ;;
    *) fail "baseline cluster logs missing pod stdout: $logs" ;;
  esac
  local verify
  verify=$(cd "$dir" && "$OXO_BIN" provenance verify .oxo-flow/checkpoint.json 2>&1)
  printf '%s\n' "$verify" > "$dir/verify.log"
  case "$verify" in
    *"2 matched, 0 mismatched"*) pass "baseline provenance verify 2/2" ;;
    *) fail "baseline provenance verify: $verify" ;;
  esac
}

scenario_image() {
  echo
  echo "===== SCENARIO image: #1388 image-based environment rendering ====="
  require_kind_context "$SINGLE_CLUSTER" || return 1
  local dir=$WORKROOT/k8s-live-image-$RUN_ID
  rm -rf "$dir"; mkdir -p "$dir"
  write_profile "$dir" kubernetes
  cp "$WF_DIR/image.oxoflow" "$dir/"
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  (
    cd "$dir" || exit 1
    env -u OXO_FLOW_K8S_DOCKER_SOCKET -u OXO_FLOW_K8S_IMAGE_RENDER \
      timeout 300 "$OXO_BIN" run image.oxoflow --profile k8s --provenance > run.log 2>&1
  )
  check_eq "image run exit" "$?" "0"
  check_grep "image all rules succeeded" "$dir/run.log" "2 succeeded, 0 failed"
  check_eq "image pod OS is ubuntu 22.04 (host is not)" "$(cat "$dir/os.txt" 2>/dev/null)" "VERSION_ID=22.04"
  check_eq "image pod has no docker socket" "$(cat "$dir/socket.txt" 2>/dev/null)" "socket-absent"
  check_eq "image pod has no docker CLI" "$(cat "$dir/docker_cli.txt" 2>/dev/null)" "docker-cli-absent"
  check_eq "bash-less busybox image ran via the sh shim" "$(cat "$dir/bb_bash.txt" 2>/dev/null)" "bash-absent"
  local rendered=""
  for j in $("$KUBECTL" get jobs -o jsonpath='{.items[*].metadata.name}'); do
    rendered+=$("$KUBECTL" get job "$j" -o jsonpath='{.spec.template.spec.containers[0].image} ' 2>/dev/null)
  done
  case "$rendered" in
    *"ubuntu:22.04"*"busybox:1.36"*|*"busybox:1.36"*"ubuntu:22.04"*)
      pass "image rendered pod images: $rendered" ;;
    *) fail "image rendered pod images unexpected: $rendered" ;;
  esac
  local verify
  verify=$(cd "$dir" && "$OXO_BIN" provenance verify .oxo-flow/checkpoint.json 2>&1)
  printf '%s\n' "$verify" > "$dir/verify.log"
  case "$verify" in
    *"6 matched, 0 mismatched"*) pass "image provenance verify 6/6" ;;
    *) fail "image provenance verify: $verify" ;;
  esac
}

scenario_pvc() {
  echo
  echo "===== SCENARIO pvc: [cluster.volume] kind=pvc (dynamic + static PV) ====="
  require_kind_context "$SINGLE_CLUSTER" || return 1
  local dyn="oxoflow-dyn-$RUN_ID" static="oxoflow-static-$RUN_ID" pv="oxoflow-static-pv-$RUN_ID"
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  "$KUBECTL" delete pods --all --wait=false >/dev/null 2>&1

  # --- dynamic provisioning through the cluster's default StorageClass ---
  local dir=$WORKROOT/k8s-live-pvc-dyn-$RUN_ID
  rm -rf "$dir"; mkdir -p "$dir/pvc/run"
  write_profile "$dir/pvc/run" kubernetes \
    '[cluster.volume]' 'kind = "pvc"' "claim_name = \"$dyn\"" \
    "volume_root = \"$dir/pvc\"" 'mount_root = "/oxoflow"'
  cp "$WF_DIR/pvc.oxoflow" "$dir/pvc/run/"
  cat > "$dir/pvc.yaml" <<EOF
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: $dyn
spec:
  accessModes: ["ReadWriteOnce"]
  storageClassName: standard
  resources:
    requests:
      storage: 1Gi
EOF
  "$KUBECTL" apply -f "$dir/pvc.yaml" >/dev/null
  # the in-pod workdir must exist on the claim (documented volume contract)
  cat > "$dir/setup.yaml" <<EOF
apiVersion: v1
kind: Pod
metadata:
  name: pvc-setup-$RUN_ID
spec:
  restartPolicy: Never
  containers:
  - name: setup
    image: busybox:1.36
    command: ["sh", "-c", "mkdir -p /oxoflow/run"]
    volumeMounts:
    - {name: shared, mountPath: /oxoflow}
  volumes:
  - name: shared
    persistentVolumeClaim:
      claimName: $dyn
EOF
  "$KUBECTL" apply -f "$dir/setup.yaml" >/dev/null
  "$KUBECTL" wait --for=jsonpath='{.status.phase}'=Succeeded "pod/pvc-setup-$RUN_ID" --timeout=120s >/dev/null 2>&1
  (
    cd "$dir/pvc/run" || exit 1
    timeout 300 "$OXO_BIN" run pvc.oxoflow --profile k8s --provenance > run.log 2>&1
  )
  check_eq "pvc dynamic run exit" "$?" "0"
  check_grep "pvc dynamic rule succeeded" "$dir/pvc/run/run.log" "1 succeeded, 0 failed"
  local bound
  bound=$("$KUBECTL" get pvc "$dyn" -o jsonpath='{.status.phase}' 2>/dev/null)
  check_eq "pvc dynamic claim bound by the provisioner" "$bound" "Bound"
  cat > "$dir/verifier.yaml" <<EOF
apiVersion: v1
kind: Pod
metadata:
  name: pvc-verifier-$RUN_ID
spec:
  restartPolicy: Never
  containers:
  - name: verifier
    image: busybox:1.36
    command: ["sh", "-c", "cat /oxoflow/run/pvc.txt"]
    volumeMounts:
    - {name: shared, mountPath: /oxoflow}
  volumes:
  - name: shared
    persistentVolumeClaim:
      claimName: $dyn
EOF
  "$KUBECTL" apply -f "$dir/verifier.yaml" >/dev/null
  "$KUBECTL" wait --for=jsonpath='{.status.phase}'=Succeeded "pod/pvc-verifier-$RUN_ID" --timeout=120s >/dev/null 2>&1
  local seen
  seen=$("$KUBECTL" logs "pvc-verifier-$RUN_ID" 2>&1)
  case "$seen" in
    *pvc-ok*) pass "pvc dynamic pod wrote into the claim: $seen" ;;
    *) fail "pvc dynamic content not found in the claim: $seen" ;;
  esac

  # --- static hostPath PV: the submit host mounts the same volume ---
  dir=$WORKROOT/k8s-live-pvc-static-$RUN_ID
  local volroot=$dir/vol
  rm -rf "$dir"; mkdir -p "$volroot/run"
  write_profile "$volroot/run" kubernetes \
    '[cluster.volume]' 'kind = "pvc"' "claim_name = \"$static\"" \
    "volume_root = \"$volroot\"" 'mount_root = "/oxoflow"'
  cp "$WF_DIR/pvc.oxoflow" "$volroot/run/"
  cat > "$dir/pv.yaml" <<EOF
apiVersion: v1
kind: PersistentVolume
metadata:
  name: $pv
spec:
  capacity: {storage: 1Gi}
  accessModes: ["ReadWriteOnce"]
  persistentVolumeReclaimPolicy: Retain
  storageClassName: oxoflow-static-$RUN_ID
  hostPath: {path: $volroot}
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: $static
spec:
  accessModes: ["ReadWriteOnce"]
  storageClassName: oxoflow-static-$RUN_ID
  resources:
    requests: {storage: 1Gi}
EOF
  "$KUBECTL" apply -f "$dir/pv.yaml" >/dev/null
  # Remove the dynamic scenario's completed Job so the Job objects inspected
  # below belong unambiguously to this static-PVC run.
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  (
    cd "$volroot/run" || exit 1
    timeout 300 "$OXO_BIN" run pvc.oxoflow --profile k8s --provenance > run.log 2>&1
  )
  check_eq "pvc static run exit" "$?" "0"
  check_grep "pvc static rule succeeded" "$volroot/run/run.log" "1 succeeded, 0 failed"
  check_grep "pvc static output visible on the submit host" "$volroot/run/pvc.txt" "pvc-ok"
  local verify
  verify=$(cd "$volroot/run" && "$OXO_BIN" provenance verify .oxo-flow/checkpoint.json 2>&1)
  printf '%s\n' "$verify" > "$volroot/run/verify.log"
  case "$verify" in
    *"1 matched, 0 mismatched"*) pass "pvc static provenance verify 1/1" ;;
    *) fail "pvc static provenance verify: $verify" ;;
  esac
  local spec args
  spec=$("$KUBECTL" get jobs -o jsonpath='{range .items[*]}{.spec.template.spec.volumes}{"\n"}{end}' 2>/dev/null)
  args=$("$KUBECTL" get jobs -o jsonpath='{range .items[*]}{.spec.template.spec.containers[0].args}{"\n"}{end}' 2>/dev/null)
  case "$spec" in
    *persistentVolumeClaim*) pass "pvc static Job mounts the claim" ;;
    *) fail "pvc static Job volume spec: $spec" ;;
  esac
  case "$spec" in
    *hostPath*) fail "pvc mode must not render a submit-host hostPath: $spec" ;;
    *) pass "pvc mode renders no hostPath" ;;
  esac
  # The in-pod /oxoflow path is produced only by the [cluster.volume] rewrite;
  # the hostPath fallback would carry the submit-host workdir path instead.
  case "$args" in
    *"/oxoflow/run"*) pass "pvc static command rewritten to the in-pod mount root" ;;
    *) fail "pvc static command paths are not rewritten: $args" ;;
  esac
}

scenario_cancel() {
  echo
  echo "===== SCENARIO cancel: SIGINT cancellation reconciliation ====="
  require_kind_context "$SINGLE_CLUSTER" || return 1
  local dir=$WORKROOT/k8s-live-cancel-$RUN_ID
  rm -rf "$dir"; mkdir -p "$dir"
  write_profile "$dir" kubernetes
  cp "$WF_DIR/cancel.oxoflow" "$dir/"
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  ( cd "$dir" || exit 1; exec "$OXO_BIN" run cancel.oxoflow --profile k8s > run.log 2>&1 ) &
  local pid=$!
  if wait_job_running >/dev/null; then
    pass "cancel drill reached a running Job"
  else
    fail "cancel drill never reached a running Job"
  fi
  kill -INT "$pid" 2>/dev/null
  wait "$pid"; local code=$?
  check_eq "SIGINT exit code" "$code" "130"
  check_grep "cancel narration names the interrupted job" "$dir/run.log" "cancelled=1"
  local jobs
  if jobs=$(count_jobs); then
    check_eq "SIGINT deleted the in-flight Job" "$jobs" "0"
  else
    fail "kubectl get jobs failed while counting after SIGINT"
  fi
  local failed
  failed=$(python3 - "$dir/.oxo-flow/checkpoint.json" <<'PY'
import json,sys
c=json.load(open(sys.argv[1]))
print(",".join(c.get("failed_rules") or []))
PY
)
  check_eq "SIGINT recorded the rule as interrupted/failed" "$failed" "slow"
}

scenario_crash() {
  echo
  echo "===== SCENARIO crash: SIGKILL driver, resume re-attach (issue #1427) ====="
  require_kind_context "$SINGLE_CLUSTER" || return 1
  local dir=$WORKROOT/k8s-live-crash-$RUN_ID
  rm -rf "$dir"; mkdir -p "$dir"
  write_profile "$dir" kubernetes
  cp "$WF_DIR/crash.oxoflow" "$dir/"
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  ( cd "$dir" || exit 1; exec "$OXO_BIN" run crash.oxoflow --profile k8s --provenance > run.log 2>&1 ) &
  local pid=$!
  local job
  job=$(wait_job_running) || true
  [ -n "${job:-}" ] && pass "crash drill reached a running Job ($job)" || fail "crash drill never reached a running Job"
  kill -9 "$pid" 2>/dev/null
  wait "$pid" 2>/dev/null; local code=$?
  check_eq "SIGKILL exit code" "$code" "137"
  local recorded
  recorded=$(python3 - "$dir/.oxo-flow/checkpoint.json" <<'PY'
import json,sys
c=json.load(open(sys.argv[1]))
print(",".join((c.get("cluster_jobs") or {}).keys()))
PY
)
  check_eq "checkpoint recorded the live scheduler job" "$recorded" "work"
  local before
  if before=$(count_jobs); then
    pass "crash drill Job count before resume is $before"
  else
    fail "kubectl get jobs failed before resume"
  fi
  (
    cd "$dir" || exit 1
    "$OXO_BIN" resume .oxo-flow/checkpoint.json > resume.log 2>&1
  )
  check_eq "resume re-attach exit" "$?" "0"
  check_grep "resume waited for and adopted the recorded job" "$dir/resume.log" "adopted from the scheduler"
  check_grep "resume submitted nothing new" "$dir/resume.log" "nothing to submit"
  check_grep "adopted rule output exists" "$dir/out.txt" "crash-ok"
  local after
  if after=$(count_jobs); then
    check_eq "no duplicate Job was submitted" "$after" "$before"
  else
    fail "kubectl get jobs failed after resume"
  fi

  echo "-- resume --abandon-jobs variant --"
  local dir2=$WORKROOT/k8s-live-abandon-$RUN_ID
  rm -rf "$dir2"; mkdir -p "$dir2"
  write_profile "$dir2" kubernetes
  cp "$WF_DIR/abandon.oxoflow" "$dir2/"
  "$KUBECTL" delete jobs --all --wait=false >/dev/null 2>&1
  ( cd "$dir2" || exit 1; exec "$OXO_BIN" run abandon.oxoflow --profile k8s > run.log 2>&1 ) &
  pid=$!
  wait_job_running >/dev/null || fail "abandon drill never reached a running Job"
  kill -9 "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
  (
    cd "$dir2" || exit 1
    "$OXO_BIN" resume .oxo-flow/checkpoint.json --abandon-jobs > resume.log 2>&1
  )
  check_eq "resume --abandon-jobs exit" "$?" "0"
  check_grep "abandon cancelled the recorded job" "$dir2/resume.log" "cancelled kubernetes job"
  check_grep "abandon re-ran the rule to success" "$dir2/resume.log" "1 succeeded, 0 failed"
  check_grep "abandon re-run output exists" "$dir2/short.txt" "done"
}

scenario_multinode() {
  echo
  echo "===== SCENARIO multinode: three-node kind + NFS PVC + image mode ====="
  if ! systemctl is-active --quiet nfs-server 2>/dev/null; then
    skip "multinode: no nfs-server on this host (export $NFS_EXPORT required)"
    return
  fi
  # free the single-node cluster before creating the three-node one
  if cluster_exists "$SINGLE_CLUSTER"; then
    "$KIND" delete cluster --name "$SINGLE_CLUSTER" >/dev/null 2>&1
  fi
  if cluster_exists "$MULTI_CLUSTER"; then
    fail "multinode: cluster $MULTI_CLUSTER already exists; delete it first"
    return
  fi
  mkdir -p "$WORKROOT"
  cat > "$WORKROOT/.kind-multi.yaml" <<EOF
kind: Cluster
apiVersion: kind.x-k8s.io/v1alpha4
nodes:
- role: control-plane
  extraMounts:
  - hostPath: $WORKROOT
    containerPath: $WORKROOT
- role: worker
  extraMounts:
  - hostPath: $WORKROOT
    containerPath: $WORKROOT
- role: worker
  extraMounts:
  - hostPath: $WORKROOT
    containerPath: $WORKROOT
EOF
  if ! "$KIND" create cluster --name "$MULTI_CLUSTER" --image "$KIND_NODE_IMAGE" \
      --config "$WORKROOT/.kind-multi.yaml" --wait 240s >/dev/null 2>&1; then
    fail "kind create cluster $MULTI_CLUSTER failed — refusing to run the scenario"
    return 1
  fi
  CREATED_CLUSTERS+=("$MULTI_CLUSTER")
  "$KUBECTL" config use-context "kind-$MULTI_CLUSTER" >/dev/null
  require_kind_context "$MULTI_CLUSTER" || return 1
  echo "multinode node versions: $("$KUBECTL" get nodes --no-headers -o wide 2>/dev/null | awk '{print $1" "$5}' | tr '\n' ' ')"
  for img in ubuntu:22.04 ubuntu:latest busybox:1.36; do
    "$KIND" load docker-image "$img" --name "$MULTI_CLUSTER" >/dev/null 2>&1
  done
  local nodes_out nodes
  nodes_out=$("$KUBECTL" get nodes --no-headers 2>/dev/null) || { fail "kubectl get nodes failed"; return 1; }
  nodes=$(printf '%s\n' "$nodes_out" | grep -c . || true)
  check_eq "multinode cluster has 3 nodes (1 control-plane + 2 workers)" "$nodes" "3"

  # the NFS export must be mountable from a node (kubelet mounts it)
  local gw
  gw=$(docker network inspect kind --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}' \
    | grep -oE '([0-9]{1,3}\.){3}[0-9]{1,3}' | head -1)
  if docker exec "$MULTI_CLUSTER-worker" sh -c \
      "mkdir -p /mnt/nfsprobe && mount -t nfs -o vers=4.2 $gw:$NFS_EXPORT /mnt/nfsprobe && umount /mnt/nfsprobe" >/dev/null 2>&1; then
    pass "NFS export $NFS_EXPORT is mountable from a kind node (server $gw)"
  else
    skip "multinode: NFS export $NFS_EXPORT not mountable from the kind node (server $gw)"
    return
  fi

  local run=$NFS_EXPORT/oxoflow-live-mn-$RUN_ID/run
  # Pods run as root and the export may be no_root_squash: a previous attempt's
  # files can be root-owned inside root-owned directories. Best-effort cleanup;
  # a unique RUN_ID avoids collisions, and sudo is only a convenience.
  rm -rf "$NFS_EXPORT/oxoflow-live-mn-$RUN_ID" 2>/dev/null \
    || sudo -n rm -rf "$NFS_EXPORT/oxoflow-live-mn-$RUN_ID" 2>/dev/null || true
  mkdir -p "$run/profiles"
  cat > "$run/profiles/k8s.toml" <<EOF
[cluster]
backend = "kubernetes"
max_submitted = 4
poll_interval = "2s"

[cluster.volume]
kind = "pvc"
claim_name = "oxoflow-nfs-$RUN_ID"
volume_root = "$NFS_EXPORT"
mount_root = "/oxoflow"
EOF
  cp "$WF_DIR/multinode.oxoflow" "$run/"
  cat > "$run/pv.yaml" <<EOF
apiVersion: v1
kind: PersistentVolume
metadata:
  name: oxoflow-nfs-pv-$RUN_ID
spec:
  capacity: {storage: 1Gi}
  accessModes: ["ReadWriteMany"]
  persistentVolumeReclaimPolicy: Retain
  storageClassName: oxoflow-nfs-$RUN_ID
  nfs: {server: $gw, path: $NFS_EXPORT}
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: oxoflow-nfs-$RUN_ID
spec:
  accessModes: ["ReadWriteMany"]
  storageClassName: oxoflow-nfs-$RUN_ID
  resources:
    requests: {storage: 1Gi}
EOF
  "$KUBECTL" apply -f "$run/pv.yaml" >/dev/null

  # kind taints the control-plane, so the two array elements are spread across
  # the two workers by their CPU requests. Once both are Running (already
  # scheduled), cordon worker 1 so the dependent rule can only land on
  # worker 2. This is environment manipulation, not engine behaviour, and is
  # reported as such.
  (
    for _ in $(seq 1 120); do
      total=$("$KUBECTL" get pods --no-headers 2>/dev/null | wc -l | tr -d ' ')
      running=$("$KUBECTL" get pods --no-headers 2>/dev/null | grep -c " Running " || true)
      if [ "$total" -ge 2 ] && [ "$running" -ge 2 ]; then
        "$KUBECTL" cordon "$MULTI_CLUSTER-worker" >/dev/null 2>&1
        break
      fi
      sleep 1
    done
  ) &
  (
    cd "$run" || exit 1
    env -u OXO_FLOW_K8S_DOCKER_SOCKET -u OXO_FLOW_K8S_IMAGE_RENDER \
      timeout 600 "$OXO_BIN" run multinode.oxoflow --profile k8s --provenance > run.log 2>&1
  )
  local code=$?
  "$KUBECTL" uncordon "$MULTI_CLUSTER-worker" >/dev/null 2>&1
  check_eq "multinode run exit" "$code" "0"
  check_grep "multinode all rules succeeded" "$run/run.log" "3 succeeded, 0 failed"

  local placement
  placement=$("$KUBECTL" get pods -o jsonpath='{range .items[*]}{.metadata.name}={.spec.nodeName}{"\n"}{end}' 2>/dev/null)
  echo "pod placement:"
  printf '%s\n' "$placement" | sed 's/^/  /'
  local el0 el1
  el0=$(printf '%s\n' "$placement" | awk -F= '/^oxoflow-array-make-.*-0-[a-z0-9]+=/{print $2}')
  el1=$(printf '%s\n' "$placement" | awk -F= '/^oxoflow-array-make-.*-1-[a-z0-9]+=/{print $2}')
  if [ -n "$el0" ] && [ -n "$el1" ] && [ "$el0" != "$el1" ]; then
    pass "array element 0 and element 1 ran on different workers ($el0, $el1)"
  else
    fail "array element placement: element0='$el0' element1='$el1'"
  fi
  local foldnode
  foldnode=$(printf '%s\n' "$placement" | awk -F= '/oxoflow-fold/{print $2}')
  check_eq "dependent rule landed on worker 2 (worker 1 cordoned)" "$foldnode" "$MULTI_CLUSTER-worker2"
  local vol
  vol=$("$KUBECTL" get jobs -o jsonpath='{.items[*].spec.template.spec.volumes}' 2>/dev/null)
  case "$vol" in
    *"persistentVolumeClaim"*) pass "multinode Jobs mount the NFS-backed claim" ;;
    *) fail "multinode Job volume spec: $vol" ;;
  esac
  case "$vol" in
    *hostPath*) fail "multinode mode must not render a hostPath: $vol" ;;
    *) pass "multinode mode renders no hostPath" ;;
  esac
  local args
  args=$("$KUBECTL" get jobs -o jsonpath='{.items[*].spec.template.spec.containers[0].args}' 2>/dev/null)
  case "$args" in
    *"/oxoflow/oxoflow-live-mn-$RUN_ID/run"*) pass "commands rewritten onto the in-pod mount root" ;;
    *) fail "multinode command paths not rewritten: $args" ;;
  esac
  local images
  images=$("$KUBECTL" get jobs -o jsonpath='{.items[*].spec.template.spec.containers[0].image}' 2>/dev/null)
  case "$images" in
    *ubuntu:22.04*) pass "multinode rules run in image mode: $images" ;;
    *) fail "multinode images: $images" ;;
  esac
  check_grep "multinode outputs returned through NFS (S1)" "$run/raw/S1.txt" "sample=S1"
  check_grep "multinode outputs returned through NFS (S2)" "$run/raw/S2.txt" "sample=S2"
  check_grep "multinode dependent output returned through NFS" "$run/final.txt" "fold pod="
  local verify
  verify=$(cd "$run" && "$OXO_BIN" provenance verify .oxo-flow/checkpoint.json 2>&1)
  printf '%s\n' "$verify" > "$run/verify.log"
  case "$verify" in
    *"3 matched, 0 mismatched"*) pass "multinode provenance verify 3/3" ;;
    *) fail "multinode provenance verify: $verify" ;;
  esac
}

### main ----------------------------------------------------------------------

require_tools
echo "kind-live-matrix: binary=$OXO_BIN mode=$MODE workroot=$WORKROOT run_id=$RUN_ID"

if [ "$MODE" = "single" ] || [ "$MODE" = "all" ]; then
  if [ "${SKIP_SINGLE:-0}" = "1" ]; then
    skip "single-node scenarios disabled by SKIP_SINGLE"
  elif create_single_cluster; then
    scenario_baseline
    scenario_image
    scenario_pvc
    scenario_cancel
    scenario_crash
  fi
fi
if [ "$MODE" = "multinode" ] || [ "$MODE" = "all" ]; then
  if [ "${SKIP_MULTI:-0}" = "1" ]; then
    skip "multi-node scenario disabled by SKIP_MULTI"
  else
    scenario_multinode
  fi
fi

echo
echo "kind-live-matrix summary: $PASSES passed, $FAILS failed, $SKIPS skipped"
[ "$FAILS" -eq 0 ]
