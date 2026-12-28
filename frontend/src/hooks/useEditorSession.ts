import { useCallback, useEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { api, ApiError, describeApiError } from '../api/client';
import type { DagJson, KnowledgeTool, ValidateResponse } from '../api/types';
import type { RunOptions } from '../components/RunDialog';
import type { RunResult } from '../context/PipelineSession';
import type { EditorViewMode } from './useEditorView';
import { detectGuidedUnsupported } from '../utils/guidedSafety';
import { scanTomlTopLevelSections } from '../utils/tomlSections';

const DEFAULT_TOML = `[workflow]
name = "my-pipeline"
version = "1.0.0"
description = "A sample bioinformatics pipeline"

[[rules]]
name = "fastqc"
input = ["{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
shell = "fastqc {input} -o qc/"
threads = 2

[[rules]]
name = "align"
input = ["{sample}.fastq.gz"]
output = ["bam/{sample}.bam"]
shell = "bwa mem ref/genome.fa {input} > {output}"
threads = 8
`;

// UX-03 (issue #1145): the validation verdict is fail-closed. `unavailable`
// records that the validation REQUEST failed (network/5xx) — the document was
// never judged, which is not the same as passing. It always ships with
// `valid: false` so a stale success can never keep the Run affordances
// enabled; only a genuinely successful validation clears it.
export interface ValidationState {
  valid: boolean;
  errors: Array<{ code: string; message: string; rule: string | null; suggestion: string | null; line?: number | null }>;
  unavailable?: boolean;
}

/** The narrow slice of PipelineSession the editor session needs. */
export interface EditorSessionBridge {
  state: { pipelineToml: string; dagData: DagJson | null };
  setPipelineToml: (toml: string) => void;
  setDagData: (dag: DagJson | null) => void;
  setRunResult: (result: RunResult | null) => void;
  setActiveRunId: (id: string | null) => void;
}

interface UseEditorSessionOptions {
  session: EditorSessionBridge;
  t: (key: string) => string;
  navigate: (path: string) => void;
  searchParams: URLSearchParams;
  /** Update the URL query (react-router setSearchParams). After the first
   *  create, the editor switches to update mode by adding ?pipeline=<id>. */
  setSearchParams?: (updater: (prev: URLSearchParams) => URLSearchParams, options?: { replace?: boolean }) => void;
  /** The editor view mode; a guided save on an unsupported document is refused. */
  viewMode: EditorViewMode;
  /** Close the run dialog (owned by useEditorView) when a launch is refused. */
  setShowRunDialog: (show: boolean) => void;
}

export interface EditorSessionResult {
  toml: string;
  setToml: (toml: string) => void;
  dagJson: DagJson | null;
  validation: ValidationState | null;
  showErrors: boolean;
  setShowErrors: Dispatch<SetStateAction<boolean>>;
  running: boolean;
  /** True while a save (validate + create/update) is in flight (issue #1823);
   *  Save buttons disable on it and a second call is refused. */
  saving: boolean;
  /** Set when the last save hit a 409 PIPELINE_VERSION_CONFLICT (issue #1824):
   *  the local text is stale — the editor offers "Reload latest". */
  saveConflict: boolean;
  /** Re-fetch the saved pipeline and replace the editor content with it
   *  (the conflict recovery path, issue #1824). */
  reloadLatest: () => Promise<void>;
  pipelineId: string;
  guidedUnsupported: string[];
  runEdit: (operation: string, payload: Record<string, unknown>, baseToml?: string) => Promise<string | null>;
  connect: (from: string, to: string) => Promise<boolean>;
  disconnect: (edges: Array<{ from: string; to: string }>) => Promise<void>;
  removeRules: (names: string[]) => Promise<boolean>;
  addTool: (tool: KnowledgeTool) => void;
  undo: () => Promise<void>;
  redo: () => Promise<void>;
  format: () => Promise<void>;
  lint: () => Promise<void>;
  save: () => Promise<void>;
  run: (dryRun?: boolean, options?: RunOptions) => Promise<void>;
  /** Take the monotonic edit ticket for a guarded writer (history load). */
  beginEdit: () => number;
  /** Apply a guarded result only when no newer edit superseded it. */
  applyIfCurrent: (seq: number, toml: string) => boolean;
  /** Apply content that supersedes every in-flight edit (AI proposal accept). */
  applyToml: (toml: string) => void;
}

/**
 * The editor draft document and its server-backed session state: TOML,
 * DAG/validation, the monotonic edit sequence guarding out-of-order
 * responses, canvas edits, undo/redo, format/lint, save and run. Extracted
 * from PipelineEditor.tsx (issue #1490 P3) without behavior changes.
 */
export function useEditorSession(options: UseEditorSessionOptions): EditorSessionResult {
  const { session, t, navigate, searchParams, setSearchParams, viewMode, setShowRunDialog } = options;
  // The id this editor instance created (or opened) itself: the load effect
  // skips refetching it so switching to update mode after a create cannot
  // clobber the just-saved TOML (issue #1758).
  const selfManagedId = useRef<string | null>(null);
  const [toml, setToml] = useState(() => session.state.pipelineToml || DEFAULT_TOML);
  const [dagJson, setDagJson] = useState<DagJson | null>(() => session.state.dagData);
  const [validation, setValidation] = useState<ValidationState | null>(null);
  const [showErrors, setShowErrors] = useState(false);
  // Monotonic edit sequence: debounced validation and canvas edits resolve
  // out of order — only the latest request may apply its result (issue #79
  // P1-09: stale responses interleaved content into garbled state).
  const editSeq = useRef(0);
  const [running, setRunning] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveConflict, setSaveConflict] = useState(false);
  const [pipelineId] = useState(() => 'draft-' + Math.random().toString(36).slice(2, 9));
  // Optimistic concurrency (issue #1824): the ETag of the saved pipeline
  // this editor last loaded/created/updated, sent as If-Match on the next
  // update. null means unknown → the PUT stays unconditional.
  const pipelineEtagRef = useRef<string | null>(null);
  // Synchronous single-flight guard for save(): a double click fires before
  // React has re-rendered the disabled Save buttons.
  const savingRef = useRef(false);

  // Issue #1143 (audit UX-01): the guided form cannot represent advanced
  // TOML constructs. The builder renders a refusal instead of editable
  // cards, and the guided Save path below refuses to run — the same
  // detector drives both so the message and the guard cannot drift.
  const guidedUnsupported = useMemo(() => detectGuidedUnsupported(toml), [toml]);

  // Load a template or a saved pipeline when navigated with
  // ?template=<id> / ?pipeline=<id> (dashboard quick-start, My Pipelines).
  useEffect(() => {
    const templateId = searchParams.get('template');
    const pipelineId = searchParams.get('pipeline');
    if (pipelineId !== selfManagedId.current) selfManagedId.current = null;
    if (pipelineId) {
      // The URL now names the pipeline this editor just created: keep the
      // current TOML instead of refetching and overwriting it (#1758).
      if (pipelineId === selfManagedId.current) return;
      let cancelled = false;
      api
        .getPipelineWithEtag(pipelineId)
        .then(({ data: pl, etag }) => {
          if (cancelled) return;
          pipelineEtagRef.current = etag;
          setSaveConflict(false);
          setToml(pl.toml_content);
          session.setRunResult({
            message: t('editor.load.opened').replace('{{name}}', pl.name),
            type: 'success',
          });
        })
        .catch((err: unknown) => {
          const msg = describeApiError(err, t('editor.load.notFound'));
          session.setRunResult({ message: t('editor.load.failed').replace('{{error}}', msg), type: 'error' });
        });
      return () => {
        cancelled = true;
      };
    }
    // Leaving a saved pipeline (no ?pipeline=) drops its ETag: the next save
    // creates a new row instead of guarding a different pipeline.
    pipelineEtagRef.current = null;
    if (!templateId) return;
    let cancelled = false;
    api
      .getTemplate(templateId)
      .then((tpl) => {
        if (cancelled || !tpl.toml_content) return;
        setToml(tpl.toml_content);
        session.setRunResult({
          message: t('editor.template.loaded').replace('{{name}}', tpl.name),
          type: 'success',
        });
      })
      .catch((err: unknown) => {
        const msg = describeApiError(err, t('editor.template.notFound'));
        session.setRunResult({ message: t('editor.template.failed').replace('{{error}}', msg), type: 'error' });
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [searchParams]);

  // Sync TOML and DAG to the session context.
  useEffect(() => {
    if (session.state.pipelineToml !== toml) session.setPipelineToml(toml);
  }, [toml, session]);
  useEffect(() => {
    if (dagJson && session.state.dagData !== dagJson) session.setDagData(dagJson);
  }, [dagJson, session]);

  // UX-03 (issue #1145): a validation request that FAILS is not a validation.
  // The verdict is unknown, so the prior result is invalidated instead of kept
  // (the audit baseline retained it, leaving a green "Valid" badge and an
  // enabled Run button on content that was never validated).
  const markValidationUnavailable = useCallback((reason: string) => {
    setValidation({
      valid: false,
      unavailable: true,
      errors: [{ code: 'VALIDATION_UNAVAILABLE', message: reason, rule: null, suggestion: null }],
    });
  }, []);

  const updateDag = useCallback(async (content: string) => {
    const seq = ++editSeq.current;
    try {
      const [dag, val] = await Promise.all([api.buildDag(content), api.validate(content)]);
      if (seq !== editSeq.current) return; // a newer edit superseded this one
      setDagJson(dag);
      setValidation(val);
    } catch (err: unknown) {
      if (seq !== editSeq.current) return; // a newer edit owns the outcome
      const msg = describeApiError(err, t('common.unknownError'));
      markValidationUnavailable(msg);
    }
  }, [t, markValidationUnavailable]);

  // Debounced buildDag+validate runs in both view modes: guided mode gates
  // its Run/Dry-Run buttons on `validation`, which nothing else populates
  // (in canvas mode it also keeps the DAG panel in sync).
  useEffect(() => {
    const timer = setTimeout(() => updateDag(toml), 300);
    return () => clearTimeout(timer);
  }, [toml, updateDag]);

  const run = useCallback(async (
    dryRun = false,
    options: RunOptions = { maxJobs: 4, keepGoing: false, samples: [], targets: [] },
  ) => {
    // UX-03 (issue #1145): the buttons gate on `validation?.valid`, but the
    // Run dialog can already be open when a validation request fails. Refuse
    // to launch from a missing/unavailable/stale verdict (fail closed).
    if (!validation?.valid) {
      setShowRunDialog(false);
      session.setRunResult({ message: t('editor.runBlockedUnvalidated'), type: 'error' });
      return;
    }
    setRunning(true);
    try {
      // Issue #79 P1-12: runs launched from an opened saved pipeline must
      // carry its pipeline_id so the backend reuses the persistent workdir —
      // checkpoint invalidation then skips up-to-date rules (incremental
      // reruns) instead of rebuilding everything from a fresh sandbox.
      const savedPipelineId = searchParams.get('pipeline') ?? undefined;
      const res = await api.createRun(toml, {
        max_jobs: options.maxJobs,
        dry_run: dryRun,
        keep_going: options.keepGoing,
        samples: options.samples,
        targets: options.targets,
        pipeline_id: savedPipelineId,
        cluster_id: options.clusterId,
        provenance: options.provenance,
        allow_protected_drift: options.allowProtectedDrift,
        config_overrides: options.configOverrides?.length ? options.configOverrides : undefined,
      });
      session.setRunResult({
        runId: res.run_id,
        message: t('editor.runStarted')
          .replace('{{kind}}', dryRun ? t('editor.dryRunBtn') : t('editor.run'))
          .replace('{{id}}', res.run_id.slice(0, 8))
          .replace('{{rules}}', String(res.execution_plan.total_rules))
          .replace('{{secs}}', String(res.estimated_resources.estimated_duration_secs)),
        type: 'success',
      });
      if (!dryRun && res.run_id) {
        session.setActiveRunId(res.run_id);
        navigate(`/runs/${res.run_id}`);
      }
    } catch (err: unknown) {
      // describeApiError surfaces the backend's detail/suggestion hints
      // (the structured-error contract used to die in the UI, audit #653).
      const msg = describeApiError(err, t('editor.runStartFailed'));
      session.setRunResult({ message: t('editor.errorPrefix').replace('{{message}}', msg), type: 'error' });
    }
    setRunning(false);
  }, [toml, validation, searchParams, t, navigate, session, setShowRunDialog]);

  // Every canvas/inspector/palette edit runs through the backend command API;
  // the returned canonical TOML replaces the local state (single source of
  // truth). Returns that TOML, or null when the edit was superseded/failed,
  // so callers can chain edits against the latest content.
  const runEdit = useCallback(async (
    operation: string,
    payload: Record<string, unknown>,
    baseToml = toml,
  ): Promise<string | null> => {
    const seq = ++editSeq.current;
    try {
      const res = await api.dagCommand(pipelineId, baseToml, operation, payload);
      if (seq !== editSeq.current) return null; // superseded by a newer edit
      setToml(res.toml_content);
      const errors = res.validation_errors ?? [];
      if (!res.success && errors.length > 0) {
        session.setRunResult({ message: t('editor.validationFailed').replace('{{errors}}', errors.join('; ')), type: 'error' });
      }
      return res.toml_content;
    } catch (err: unknown) {
      const msg = describeApiError(err, t('common.unknownError'));
      session.setRunResult({ message: t('editor.editFailed').replace('{{error}}', msg), type: 'error' });
      return null;
    }
  }, [pipelineId, t, session, toml]);

  // Resolve to whether the edit actually applied (`runEdit` returns null for
  // a rejected or superseded edit) so the Metro keyboard flow can announce
  // the settled outcome instead of guessing success.
  const connect = useCallback(async (from: string, to: string): Promise<boolean> =>
    (await runEdit('connect', { from, to })) !== null, [runEdit]);

  // Same chaining rule as removeRules: every edit posts the whole TOML, so
  // parallel disconnects would race and only the last one would survive.
  const disconnect = useCallback(async (edges: Array<{ from: string; to: string }>) => {
    let current = toml;
    for (const { from, to } of edges) {
      const next = await runEdit('disconnect', { from, to }, current);
      if (next === null) return; // superseded or failed — stop the chain
      current = next;
    }
  }, [toml, runEdit]);

  // Each edit posts the whole TOML, so firing remove_rule per name in
  // parallel raced: every request carried the same original content and only
  // the last removal survived. Chain them, threading each response's TOML
  // into the next request.
  const removeRules = useCallback(async (names: string[]): Promise<boolean> => {
    let current = toml;
    for (const name of names) {
      const next = await runEdit('remove_rule', { name }, current);
      if (next === null) return false; // superseded or failed — stop the chain
      current = next;
    }
    return true;
  }, [toml, runEdit]);

  const addTool = useCallback((tool: KnowledgeTool) => {
    const safeName = tool.name.replace(/[^a-zA-Z0-9_-]/g, '_');
    void runEdit('add_rule', {
      rule: {
        name: safeName,
        description: `${tool.name} ${tool.version} — ${tool.summary}`,
        input: [],
        output: [],
        shell: `${tool.name} {input} -o {output}`,
      },
    });
  }, [runEdit]);

  const undo = useCallback(async () => {
    // #547: undo/redo take the editSeq ticket like runEdit/updateDag — a
    // slow undo resolving after a newer edit used to revert the canvas
    // while the server recorded the newer edit (local/server divergence).
    const seq = ++editSeq.current;
    try {
      const res = await api.dagUndo(pipelineId, toml);
      if (seq !== editSeq.current) return; // superseded by a newer edit
      setToml(res.toml_content);
    } catch (err: unknown) {
      const msg = err instanceof Error && err.message ? err.message : t('editor.noUndo');
      session.setRunResult({ message: msg, type: 'error' });
    }
  }, [pipelineId, toml, t, session]);

  const redo = useCallback(async () => {
    const seq = ++editSeq.current;
    try {
      const res = await api.dagRedo(pipelineId, toml);
      if (seq !== editSeq.current) return; // superseded by a newer edit
      setToml(res.toml_content);
    } catch (err: unknown) {
      const msg = err instanceof Error && err.message ? err.message : t('editor.noRedo');
      session.setRunResult({ message: msg, type: 'error' });
    }
  }, [pipelineId, toml, t, session]);

  // Status-message composition for a conflict (issue #1824): the server's
  // suggestion is already folded in by describeApiError; the headline names
  // the conflict so the reload action makes sense.
  const saveConflictMessage = useCallback(
    (err: unknown) => `${t('editor.saveConflict')}: ${describeApiError(err, t('editor.saveFailed'))}`,
    [t],
  );

  const save = useCallback(async () => {
    // Issue #1143: a guided save on a document the guided form does not
    // model is refused outright — never write a lossy document. The TOML
    // editor path (canvas mode) is untouched and stores the full text.
    if (viewMode === 'guided' && guidedUnsupported.length > 0) {
      session.setRunResult({
        message: t('editor.guidedSaveRefused').replace('{{features}}', guidedUnsupported.join(', ')),
        type: 'error',
      });
      return;
    }
    // Issue #1823: a second click while the validate+save round trip is in
    // flight would POST a second row (or a concurrent PUT). The synchronous
    // ref blocks the same-tick double click before the disabled state paints.
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    try {
      // Issue #79 P1-09: Save reported success even for TOML with 23 errors
      // or cycles. Invalid content is refused with the error list instead.
      // Validate the exact content being saved: the debounced result can be
      // stale by up to 300ms (and was never populated at all in guided mode).
      let current: ValidateResponse;
      try {
        current = await api.validate(toml);
        setValidation(current);
      } catch (err: unknown) {
        // UX-03 (issue #1145): the validation request itself failed, so the
        // content was never judged. Fail closed: invalidate the prior result,
        // refuse to report a save of unvalidated content, and leave the Run
        // affordances disabled until a validation actually succeeds.
        const msg = describeApiError(err, t('editor.validationUnavailable'));
        markValidationUnavailable(msg);
        setShowErrors(true);
        session.setRunResult({
          message: t('editor.notSavedValidation').replace('{{error}}', msg),
          type: 'error',
        });
        return;
      }
      if (!current.valid) {
        setShowErrors(true);
        session.setRunResult({
          message: t('editor.notSaved').replace('{{n}}', String(current.errors.length)),
          type: 'error',
        });
        return;
      }
      // Scope the name lookup to [workflow]: a first-match regex over the
      // whole file picks up [[rule]] or [ai] names instead (fix 7).
      const sections = scanTomlTopLevelSections(toml);
      const wfSec = sections.find((s) => !s.isArrayTable && s.name === 'workflow');
      const name = (wfSec ? toml.slice(wfSec.bodyStart, wfSec.end).match(/name\s*=\s*"([^"]+)"/)?.[1] : undefined)
        || toml.match(/name\s*=\s*"([^"]+)"/)?.[1]
        || 'untitled-pipeline';
      const savedId = searchParams.get('pipeline') ?? selfManagedId.current;
      if (savedId) {
        // Editing an existing saved pipeline updates it in place (the old
        // behavior always created a duplicate row). The captured ETag goes
        // out as If-Match so a concurrent edit answers 409 instead of being
        // silently overwritten (issue #1824).
        try {
          const { etag } = await api.updatePipelineWithEtag(
            savedId,
            { name, toml_content: toml },
            pipelineEtagRef.current,
          );
          pipelineEtagRef.current = etag;
          setSaveConflict(false);
          session.setRunResult({ message: t('editor.saved').replace('{{name}}', name), type: 'success' });
        } catch (err: unknown) {
          if (err instanceof ApiError && err.code === 'PIPELINE_VERSION_CONFLICT') {
            setSaveConflict(true);
            session.setRunResult({ message: saveConflictMessage(err), type: 'error' });
            return;
          }
          throw err;
        }
        return;
      }
      const { data: res, etag } = await api.createPipelineWithEtag({ name, toml_content: toml });
      pipelineEtagRef.current = etag;
      // Switch to update mode (#1758): remember the created id and reflect
      // it in the URL so later saves PUT and the history tab loads it.
      selfManagedId.current = res.id;
      setSearchParams?.((prev) => {
        const next = new URLSearchParams(prev);
        next.set('pipeline', res.id);
        return next;
      }, { replace: true });
      session.setRunResult({
        message: t('editor.created')
          .replace('{{name}}', name)
          .replace('{{id}}', res.id.slice(0, 8)),
        type: 'success',
      });
    } catch (err: unknown) {
      const msg = describeApiError(err, t('editor.saveFailed'));
      session.setRunResult({ message: t('editor.saveError').replace('{{message}}', msg), type: 'error' });
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }, [viewMode, guidedUnsupported, searchParams, setSearchParams, toml, t, session, markValidationUnavailable, saveConflictMessage]);

  // Conflict recovery (issue #1824): fetch the server's current content and
  // replace the editor draft (the explicit user action behind "Reload
  // latest"), updating the stored ETag so the next save is conditional on the
  // fresh revision. Runs through the guarded writer so an edit that lands
  // while the fetch is in flight is not clobbered silently.
  const reloadLatest = useCallback(async () => {
    const id = searchParams.get('pipeline') ?? selfManagedId.current;
    if (!id) return;
    const seq = ++editSeq.current;
    try {
      const { data: pl, etag } = await api.getPipelineWithEtag(id);
      if (seq !== editSeq.current) return;
      pipelineEtagRef.current = etag;
      setSaveConflict(false);
      setToml(pl.toml_content);
      session.setRunResult({ message: t('editor.reloaded'), type: 'success' });
    } catch (err: unknown) {
      session.setRunResult({
        message: `${t('editor.reloadFailed')}: ${describeApiError(err, t('editor.reloadFailed'))}`,
        type: 'error',
      });
    }
  }, [searchParams, t, session]);

  const format = useCallback(async () => {
    // Review follow-up (issue #1147): the guarded-writer ticket. A format
    // response can land after a newer edit — notably an accepted AI proposal
    // — and must not overwrite it with the stale formatted text.
    const seq = ++editSeq.current;
    try {
      const res = await api.format(toml);
      if (seq !== editSeq.current) return; // superseded by a newer edit
      setToml(res.formatted);
      session.setRunResult({ message: t('editor.formatted'), type: 'success' });
    } catch (err: unknown) {
      const msg = describeApiError(err, t('editor.formatFailed'));
      session.setRunResult({ message: msg, type: 'error' });
    }
  }, [toml, t, session]);

  const lint = useCallback(async () => {
    // Issue #1823: lint takes the editSeq ticket like updateDag/runEdit — a
    // slow lint response from old text must not overwrite the newer verdict
    // (or flip showErrors) once an edit has superseded it.
    const seq = ++editSeq.current;
    try {
      const res = await api.lint(toml);
      if (seq !== editSeq.current) return; // superseded by a newer edit
      const issues = [...(res.errors ?? []), ...(res.warnings ?? [])];
      if (issues.length === 0) {
        session.setRunResult({ message: t('editor.lintClean'), type: 'success' });
      } else {
        setValidation({ valid: res.errors.length === 0, errors: issues });
        setShowErrors(true);
        session.setRunResult({
          message: t('editor.lintFound').replace('{{count}}', String(issues.length)),
          type: 'info',
        });
      }
    } catch (err: unknown) {
      if (seq !== editSeq.current) return;
      const msg = describeApiError(err, t('editor.lintFailed'));
      session.setRunResult({ message: msg, type: 'error' });
    }
  }, [toml, t, session]);

  const beginEdit = useCallback(() => ++editSeq.current, []);

  const applyIfCurrent = useCallback((seq: number, nextToml: string): boolean => {
    if (seq !== editSeq.current) return false;
    setToml(nextToml);
    return true;
  }, []);

  const applyToml = useCallback((nextToml: string) => {
    // A canvas edit may still be in flight; accepting supersedes it so a late
    // response cannot overwrite the content the user just approved.
    editSeq.current += 1;
    setToml(nextToml);
  }, []);

  return {
    toml,
    setToml,
    dagJson,
    validation,
    showErrors,
    setShowErrors,
    running,
    saving,
    saveConflict,
    reloadLatest,
    pipelineId,
    guidedUnsupported,
    runEdit,
    connect,
    disconnect,
    removeRules,
    addTool,
    undo,
    redo,
    format,
    lint,
    save,
    run,
    beginEdit,
    applyIfCurrent,
    applyToml,
  };
}
