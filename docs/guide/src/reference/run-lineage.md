# Run Lineage

Every run has a lasting id, and so has every start of it. oxo-flow records
both next to the checkpoint, so that a result can be traced to the run that
made it even after retries, a move, or a copy of the folder.

- A **run** is the result lineage of one checkpoint: the checkpoint and the
  outputs it describes.
- An **attempt** is one start that works on this run: `run`, `resume`, a
  retry, or a detached worker.

`oxo-flow status` shows the run id and its attempts, and
`run --json` and `resume --json` report the ids of their own start.

---

## New run or new attempt

The checkpoint decides, not the name of the command.

| Situation | What is recorded |
|---|---|
| The checkpoint exists | A new attempt of the same run |
| The checkpoint is missing | A new run and its first attempt |
| The checkpoint is missing, and the recorded run never had one | A new attempt of the same run |
| The checkpoint exists, but has no lineage record | A new run with `predates_lineage: true` and its first attempt |

- `--resume-failed`, `--rerun`, `--from-rule`, `--verify-outputs`, and an
  edited workflow on the same checkpoint are attempts of the same run. Each
  attempt records the digest of its workflow file, so an edit is visible.
- For a new run in the same directory, use another
  [`--checkpoint`](../commands/run.md#variant-checkpoints-checkpoint).
  Variant checkpoints are separate runs.
- After you delete the checkpoint, the next start is a new run. The lines of
  the old run stay in the file.
- A copied folder keeps its run id. Both copies then record their own
  attempts, so one run id can be found in two places.

**When a run never had a checkpoint.** A start can fail before the first
checkpoint is saved, for example on a syntax error. The next start then
continues this run, so that an id given for a planned run survives a failed
first start. To tell this case from a deleted checkpoint, the engine writes
the event `checkpoint_written` once per run, right after the first save of
the checkpoint and before any rule starts. A process killed before this event
has not run any rule, and its run continues. A process killed after it is
known to have had a checkpoint.

Which starts are recorded:

- The attempt is recorded after the workdir lock is taken and before the
  workflow is parsed. A start that fails from then on is an attempt. A start
  that is refused earlier (the directory is in use, or a given id is refused)
  is not.
- With `--background`, the detached worker is the attempt, and the launcher
  records nothing.
- `dry-run` records nothing. A `resume` that reports `nothing_to_resume`
  records nothing.
- The verification rerun after an applied repair is part of the attempt that
  started it.

---

## Giving your own ids

```bash
oxo-flow run pipeline.oxoflow --run-id cohort-7 --attempt-id cohort-7.1
oxo-flow resume .oxo-flow/checkpoint.json --run-id cohort-7 --attempt-id cohort-7.2
```

Without these options, oxo-flow makes random UUIDs (version 4). An id is an
opaque text: not empty, at most 128 bytes, and without control characters.

The start is refused before any rule runs (exit code 1) in these cases:

- `--run-id` differs from the recorded run that this start would continue, or
  names an earlier run whose checkpoint is gone.
- `--attempt-id` is already used in this run.
- An id was given and cannot be written down.

Without a given id, a record that cannot be written is only a warning, and
the run goes on.

---

## The file

The record is `<checkpoint>.lineage.jsonl`, by default
`.oxo-flow/checkpoint.json.lineage.jsonl`. It has one JSON object per line:

```json
{"schema_version":1,"event":"run","run_id":"cohort-7","at":"2027-01-02T09:00:00Z","predates_lineage":false}
{"schema_version":1,"event":"attempt_started","run_id":"cohort-7","attempt_id":"cohort-7.1","at":"2027-01-02T09:00:00Z","command":"run","oxo_flow_version":"0.39.0","workflow_sha256":"sha256:9f86d081…"}
{"schema_version":1,"event":"checkpoint_written","run_id":"cohort-7","attempt_id":"cohort-7.1","at":"2027-01-02T09:00:01Z"}
{"schema_version":1,"event":"attempt_ended","run_id":"cohort-7","attempt_id":"cohort-7.1","at":"2027-01-02T09:12:40Z","outcome":"succeeded"}
```

| Event | Fields besides `schema_version`, `event`, `run_id`, `at` |
|---|---|
| `run` | `predates_lineage`: the checkpoint is older than this record, and earlier attempts are unknown |
| `attempt_started` | `attempt_id`; `command` (`run`, `resume`, or `test`); `oxo_flow_version`; `workflow_sha256`, the same value as `workflow_content_hash` in the checkpoint, absent when the file could not be read |
| `checkpoint_written` | `attempt_id`; at most once per run |
| `attempt_ended` | `attempt_id`; `outcome` (`succeeded` or `failed`) |

Rules for programs that read this file:

- Lines are only added. The file is never rewritten, so an older oxo-flow
  cannot drop what a newer one wrote.
- Ignore unknown fields and unknown events. They do not change
  `schema_version`.
- A crash can cut the last line. The next writer ends it first and then adds
  its own. Skip a line that you cannot read and go on; oxo-flow does the same
  and names it by file and line number.
- The last run in the file is the current one.
- An attempt without `attempt_ended` is still running, or its process was
  killed or stopped by a signal. `status` shows it as `interrupted` when no
  live process holds the workdir lock, and as `running` otherwise. The lock
  belongs to the directory: while another checkpoint in the same directory is
  being run, an attempt that was killed is shown as `running` too.
- oxo-flow does not follow a symlink in place of this file, and does not read
  it when it is larger than 64 MiB.

---

## What other tools can rely on

The lineage file names runs and attempts. What a run made is in the
checkpoint. These are its guarantees and its limits.

| Checkpoint field | What is recorded | What is not |
|---|---|---|
| `output_manifests` | For every successful rule with declared outputs, with or without `--provenance`: path, size, and `sha256` of each output | `sha256` is absent for files over 64 MiB (`OXO_FLOW_MANIFEST_HASH_MAX_BYTES`) and for anything that is not a regular file. Absent means unverified. There is no modification time. An output that oxo-flow deleted itself, such as a temporary file, has no entry |
| `input_manifests` | Path, size, modification time, and `hash` of each input | `hash` is absent for files over 64 MiB |
| `checksums` | Checksums of outputs | Written only with `--provenance`, or for a rule with its own `checksum` setting. When the rule runs again without them, the old entry stays, so it can describe an earlier output. Compare with `output_manifests` |
| `when_verdicts` | One true or false per rule | The values that led to it |
| `rule_runs` | The latest record of each rule | Earlier attempts. A rule that runs again overwrites its record and its output manifest |

- **No history of outputs.** The lineage file does not copy manifests. To keep
  the values of one attempt, copy the checkpoint when the attempt ends.
- **Paths are not portable.** The checkpoint records the absolute paths of the
  workflow and of the working directory, and `resume` needs the workflow at
  its recorded path. In a moved or copied folder, use `run` with the workflow
  in the new place. The run id does not depend on a path.
- **Self-declared, not authenticated.** `.oxo-flow/` is inside the directory
  where rules run, and any rule can write to it. The ids and the record are
  evidence from a cooperating process, not proof against a hostile one.
- **Old checkpoints.** A checkpoint from before this feature has no run id,
  and `status` says so. oxo-flow does not invent a past for it. The next
  attempt begins the record.
- **Cleaning.** [`clean`](../commands/clean.md) and
  [`runs gc`](../commands/runs.md) do not read the lineage file.
