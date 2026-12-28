import { lazy, Suspense, useCallback, useEffect, useState } from 'react';
import { Play, CheckCircle, AlertCircle, Undo2, Redo2, Save, Wand2, Blocks, History, Maximize2, Minimize2, PanelLeftOpen, PanelLeftClose, Sparkles, Shield, FileSpreadsheet, AlignLeft, X, Upload } from 'lucide-react';
import { useNavigate, useSearchParams } from 'react-router-dom';
import { api, describeApiError } from '../api/client';
import ChatUI from '../components/ChatUI';
import ErrorBoundary from '../components/ErrorBoundary';
import Modal from '../components/Modal';
import Tabs from '../components/Tabs';
import { tabPanelProps } from '../components/tabIds';
import ToolPalette from '../components/ToolPalette';
import RuleInspector from '../components/RuleInspector';
import RunDialog from '../components/RunDialog';
import GuidedRuleBuilder from '../components/GuidedRuleBuilder';
import { usePipelineSession } from '../context/PipelineSession';
import { useI18n, getLocale } from '../context/I18n';
import { useEditorView } from '../hooks/useEditorView';
import { useEditorSession } from '../hooks/useEditorSession';
import { useAiProposals } from '../hooks/useAiProposals';
import { useEditorPanels } from '../hooks/useEditorPanels';

// Lazy: guided mode (the default) never mounts these, so @xyflow/react,
// d3-dag and CodeMirror stay out of the initial editor load (issue #79).
const WorkflowCanvas = lazy(() => import('../components/WorkflowCanvas'));
const TomlEditor = lazy(() => import('../components/TomlEditor'));

export default function PipelineEditor() {
  const session = usePipelineSession();
  const { lang, t } = useI18n();
  const locale = getLocale(lang);
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();

  const view = useEditorView();
  const editor = useEditorSession({
    session,
    t,
    navigate,
    searchParams,
    setSearchParams,
    viewMode: view.viewMode,
    setShowRunDialog: view.setShowRunDialog,
  });
  const aiProposalQueue = useAiProposals({
    t,
    currentToml: editor.toml,
    applyToml: editor.applyToml,
    notify: session.setRunResult,
  });
  const panels = useEditorPanels({
    toml: editor.toml,
    setToml: editor.setToml,
    searchParams,
    t,
    notify: session.setRunResult,
  });

  const {
    toml, setToml, dagJson, validation, showErrors, setShowErrors, running, saving, saveConflict,
    reloadLatest, pipelineId, guidedUnsupported, runEdit, connect, disconnect, removeRules, addTool,
    undo, redo, format, lint, save, run, beginEdit, applyIfCurrent,
  } = editor;
  const {
    proposals, activeProposal, proposalBatchTotal, stagePipelineProposal,
    acceptActiveProposal, discardActiveProposal, reviewNextProposal, proposalDiff, proposalSummary,
  } = aiProposalQueue;
  const {
    viewMode, switchViewMode, leftTab, setLeftTab, leftCollapsed, toggleLeftCollapsed,
    fullscreen, toggleFullscreen, showRunDialog, setShowRunDialog, openRunDialogFromGuided,
    inspector, setInspector, highlightLine, setHighlightLine,
  } = view;
  const {
    showDataModal, openDataModal, closeDataModal, dataTab, setDataTab,
    sheetText, setSheetText, sheetParsed, parseSheet, insertSampleGroup,
    uploadedFiles, verifyTree, setVerifyTree, verifyMd5, setVerifyMd5, verifyRes, verifyData,
    showEngineModal, openEngineModal, closeEngineModal, engineForm, setEngineForm,
    applyEngineSettings, enginePreviewBlock, fileUploadRef, uploadFiles,
  } = panels;

  // ── Version history (issue #82 P1-14): snapshots of every save/update,
  // loadable into the editor and restorable via rollback. ──
  const savedPipelineId = searchParams.get('pipeline');
  const [revisions, setRevisions] = useState<Array<{ id: string; version: string; actor: string; created_at: string }> | null>(null);
  useEffect(() => {
    if (leftTab === 'history' && savedPipelineId) {
      api
        .listRevisions(savedPipelineId)
        .then(setRevisions)
        .catch(() => setRevisions([]));
    }
  }, [leftTab, savedPipelineId]);

  const renderHistory = () => {
    if (!savedPipelineId) {
      return (
        <div className="empty-state" style={{ padding: '1rem 0' }}>
          {t('editor.history.empty')}
        </div>
      );
    }
    if (revisions === null) return <div className="empty-state">{t('editor.history.loading')}</div>;
    if (revisions.length === 0) {
      return <div className="empty-state">{t('editor.history.noSnapshots')}</div>;
    }
    return (
      <div>
        <div style={{ fontSize: '0.8rem', color: 'var(--color-text-secondary)', marginBottom: '8px' }}>
          {t('editor.history.snapshots').replace('{{count}}', String(revisions.length))}
        </div>
        {revisions.map((r) => (
          <div key={r.id} className="dash-card" style={{ marginBottom: '8px', padding: '8px' }}>
            <div style={{ fontSize: '0.82rem', fontWeight: 600 }}>
              v{r.version} <span className="mono" style={{ fontWeight: 400, fontSize: '0.72rem' }}>{r.id.slice(0, 8)}</span>
            </div>
            <div style={{ fontSize: '0.72rem', color: 'var(--color-text-tertiary)' }}>
              {new Date(r.created_at).toLocaleString(locale)} · {r.actor}
            </div>
            <div style={{ display: 'flex', gap: '6px', marginTop: '6px' }}>
              <button className="btn-sm" onClick={async () => {
                try {
                  // Review follow-up (issue #1147): same guarded writer as
                  // runEdit — a snapshot load that resolves after a newer
                  // edit (e.g. an accepted AI proposal) must not clobber it.
                  const seq = beginEdit();
                  const snap = await api.getRevision(savedPipelineId, r.id);
                  if (!applyIfCurrent(seq, snap.toml_content)) return;
                  session.setRunResult({ message: t('editor.history.snapshotLoaded').replace('{{id}}', r.id.slice(0, 8)), type: 'success' });
                } catch (err: unknown) {
                  session.setRunResult({ message: describeApiError(err, t('editor.history.loadFailed')), type: 'error' });
                }
              }}>{t('editor.history.load')}</button>
              <button className="btn-sm" onClick={async () => {
                if (!window.confirm(t('editor.history.rollbackConfirm').replace('{{time}}', new Date(r.created_at).toLocaleString(locale)))) return;
                try {
                  // Review follow-up (issue #1147): guarded writer — the
                  // rollback's re-read must not overwrite a newer edit that
                  // landed while the requests were in flight.
                  const seq = beginEdit();
                  await api.rollbackPipeline(savedPipelineId, r.id);
                  const next = await api.getPipeline(savedPipelineId);
                  if (!applyIfCurrent(seq, next.toml_content)) return;
                  // The rollback created a new revision: refresh the stored
                  // ETag through the same re-read path as conflict recovery
                  // so the next save's If-Match matches the new head.
                  await reloadLatest();
                  api.listRevisions(savedPipelineId).then(setRevisions);
                  session.setRunResult({ message: t('editor.history.rolledBack'), type: 'success' });
                } catch (err: unknown) {
                  session.setRunResult({ message: describeApiError(err, t('editor.history.rollbackFailed')), type: 'error' });
                }
              }}>{t('editor.history.rollback')}</button>
            </div>
          </div>
        ))}
      </div>
    );
  };

  const handleEditRule = useCallback((name: string) => {
    const node = dagJson?.nodes.find((n) => n.id === name);
    setInspector({ ruleName: name, rule: node ? node.rule : null });
  }, [dagJson, setInspector]);

  const handleInspectorSave = async (patch: Record<string, unknown>, newName?: string) => {
    if (!inspector) return;
    // The patch targets the old name, so it must be applied before the
    // rename. A failed edit keeps the dialog open (the result bar carries
    // the backend's validation message) instead of silently discarding work.
    // The rename must run against the PATCHED document, not the stale
    // closure `toml` — thread the update's result into the rename call.
    let current = toml;
    if (Object.keys(patch).length > 0) {
      const patched = await runEdit('update_rule', { name: inspector.ruleName, patch }, current);
      if (patched === null) return;
      current = patched;
    }
    if (newName && newName !== inspector.ruleName) {
      const renamed = await runEdit(
        'rename_rule',
        {
          name: inspector.ruleName,
          new_name: newName,
        },
        current,
      );
      if (renamed === null) return;
    }
    setInspector(null);
  };

  return (
    <div className="page">
      <div style={{ display: 'flex', alignItems: 'center', gap: '0.75rem', flexWrap: 'wrap', marginBottom: '1rem' }}>
        <h1 className="page-title" style={{ margin: 0 }}>{t('editor.title')}</h1>
        <div className="row" style={{ gap: '4px' }}>
          <button
            className={viewMode === 'guided' ? 'btn-run' : 'btn-sm'}
            onClick={() => switchViewMode('guided')}
            title={t('editor.guidedTooltip')}
          >
            {t('editor.guided')}
          </button>
          <button
            className={viewMode === 'canvas' ? 'btn-run' : 'btn-sm'}
            onClick={() => switchViewMode('canvas')}
            title={t('editor.canvasTooltip')}
          >
            {t('editor.canvas')}
          </button>
        </div>
        <div className="row" style={{ marginLeft: 'auto', gap: '6px' }}>
          <button className="btn-sm" onClick={openDataModal} title={t('editor.data.title')}>
            <FileSpreadsheet size={14} /> {t('editor.dataWorkbench')}
          </button>
          <button
            className="btn-sm"
            onClick={openEngineModal}
            title={t('editor.engineGuard.title')}
          >
            <Shield size={14} /> {t('editor.engineGuard')}
          </button>
          <button className="btn-sm" onClick={() => void format()} title={t('editor.format')}>
            <AlignLeft size={14} /> {t('editor.format')}
          </button>
          <button className="btn-sm" onClick={() => void lint()} title={t('editor.lint')}>
            <Sparkles size={14} /> {t('editor.lint')}
          </button>
        </div>
      </div>

      {/* Issue #1720: run-start failures (e.g. 429 QUOTA_EXCEEDED with the
          charged threads/memory and a suggestion) used to appear only in the
          bottom result bar, below the fold — a user clicking Run saw nothing
          happen. Surface the error as a dismissible alert directly under the
          header, in both guided and canvas views. The bottom `.result-bar`
          stays as the single status element (e2e tests rely on one). */}
      {session.state.lastRunResult?.type === 'error' && (
        <div
          className="editor-error-alert"
          role="alert"
          data-testid="editor-error-alert"
        >
          <div className="editor-error-alert-message">
            {session.state.lastRunResult.message}
          </div>
          <button
            type="button"
            className="btn-sm editor-error-alert-dismiss"
            aria-label={t('result.dismiss')}
            onClick={() => session.setRunResult(null)}
          >
            {t('result.dismiss')}
          </button>
        </div>
      )}

      {/* UX-05 (issue #1147): a pending AI proposal is reviewed here, above
          both view modes. The proposal's TOML is applied only via Apply —
          other editor edits keep their own paths. */}
      {activeProposal && (
        <section
          className="ai-proposal"
          data-testid="ai-proposal"
          aria-label={t('editor.aiProposal.title')}
        >
          <div className="ai-proposal-header">
            <Sparkles size={14} />
            <span className="ai-proposal-title">{t('editor.aiProposal.title')}</span>
            {(proposals.length > 1 || proposalBatchTotal > 1) && (
              <span className="ai-proposal-count" data-testid="ai-proposal-count">
                {t('editor.aiProposal.count')
                  .replace('{{index}}', String(activeProposal.seq))
                  .replace('{{total}}', String(proposalBatchTotal))}
              </span>
            )}
            <div className="row" style={{ marginLeft: 'auto', gap: '6px' }}>
              {proposals.length > 1 && (
                <button
                  type="button"
                  className="btn-sm"
                  data-testid="ai-proposal-next"
                  onClick={reviewNextProposal}
                >
                  {t('editor.aiProposal.next')}
                </button>
              )}
              <button
                type="button"
                className="btn-sm"
                data-testid="ai-proposal-discard"
                onClick={discardActiveProposal}
              >
                {t('editor.aiProposal.discard')}
              </button>
              <button
                type="button"
                className="btn-run"
                data-testid="ai-proposal-accept"
                onClick={acceptActiveProposal}
              >
                <CheckCircle size={14} /> {t('editor.aiProposal.accept')}
              </button>
            </div>
          </div>
          <div className="ai-proposal-summary">
            {proposalSummary.added === 0 && proposalSummary.removed === 0
              ? t('editor.aiProposal.identical')
              : t('editor.aiProposal.summary')
                  .replace('{{added}}', String(proposalSummary.added))
                  .replace('{{removed}}', String(proposalSummary.removed))}
          </div>
          <div className="ai-proposal-diff" data-testid="ai-proposal-diff">
            {proposalDiff.map((line, i) => (
              <div
                key={i}
                className={`ai-proposal-line ai-proposal-line--${line.kind}`}
                data-kind={line.kind}
              >
                <span className="ai-proposal-sign">
                  {line.kind === 'added' ? '+' : line.kind === 'removed' ? '-' : ' '}
                </span>
                {line.text || ' '}
              </div>
            ))}
          </div>
        </section>
      )}

      {viewMode === 'guided' && (
        <div style={{ marginTop: '1rem' }}>
          <div className="action-row">
            <button
              className="btn-sm"
              data-testid="guided-save"
              disabled={saving}
              onClick={() => void save()}
              title={guidedUnsupported.length > 0
                ? t('editor.guidedSaveRefused').replace('{{features}}', guidedUnsupported.join(', '))
                : t('editor.save')}
            >
              <Save size={14} /> {t('editor.save')}
            </button>
            <button
              className="btn-sm"
              onClick={openRunDialogFromGuided}
              disabled={running || !validation?.valid}
              title={t('editor.dryRunHint')}
            >
              <CheckCircle size={14} /> {t('editor.dryRunBtn')}
            </button>
            <button
              className="btn-run"
              onClick={openRunDialogFromGuided}
              disabled={running || !validation?.valid}
              title={t('editor.runHint')}
            >
              <Play size={16} /> {t('editor.run')}
            </button>
          </div>
          <GuidedRuleBuilder
            toml={toml}
            onChange={(v) => setToml(v)}
            onSwitchToToml={() => switchViewMode('canvas')}
          />
        </div>
      )}

      {/* Canvas/TOML/chat panels mount only in canvas mode — guided mode
          must not pay for xyflow/CodeMirror mounting. Editor state lives in
          this parent (toml/dagJson/validation), so switching back loses
          nothing. */}
      {viewMode === 'canvas' && (
      <Suspense fallback={<div className="empty-state">{t('common.loading')}</div>}>
      <div className={`editor-layout ${leftCollapsed ? 'editor-layout--left-collapsed' : ''} ${fullscreen ? 'editor-layout--fullscreen' : ''}`}>
        <div className={`left-rail ${leftCollapsed ? 'left-rail--collapsed' : ''}`}>
          <Tabs
            tabs={[
              { key: 'palette', label: <><Blocks size={14} /> <span>{t('editor.tools')}</span></> },
              { key: 'assistant', label: <><Wand2 size={14} /> <span>{t('editor.assistant')}</span></> },
              { key: 'history', label: <><History size={14} /> <span>{t('editor.history')}</span></> },
            ]}
            active={leftTab}
            onChange={(key) => {
              setLeftTab(key as typeof leftTab);
              if (key === 'history') setRevisions(null);
            }}
            ariaLabel={t('editor.leftTabs.label')}
            idPrefix="editor-left"
            className="left-rail-tabs"
            tabClassName={(isActive) => `left-rail-tab ${isActive ? 'active' : ''}`}
          />
          <div className="left-rail-body" {...tabPanelProps('editor-left', leftTab)}>
            {leftTab === 'palette' ? (
              <ToolPalette onAddTool={addTool} />
            ) : leftTab === 'history' ? (
              <div style={{ padding: '0 12px' }}>
                {renderHistory()}
              </div>
            ) : (
              <ChatUI context="editor" onPipelineReady={stagePipelineProposal} />
            )}
          </div>
        </div>

        <div className="dag-panel">
          <div className="panel-header">
            <span>{t('editor.panel.dag')}</span>
            <div className="panel-actions">
              <button
                className="btn-sm"
                title={leftCollapsed ? t('editor.expandLeft') : t('editor.collapseLeft')}
                aria-label={leftCollapsed ? t('editor.expandLeft') : t('editor.collapseLeft')}
                onClick={toggleLeftCollapsed}
              >
                {leftCollapsed ? <PanelLeftOpen size={14} /> : <PanelLeftClose size={14} />}
              </button>
              <button className="btn-sm" onClick={undo} title={t('editor.undo')} aria-label={t('editor.undo')}>
                <Undo2 size={14} />
              </button>
              <button className="btn-sm" onClick={redo} title={t('editor.redo')} aria-label={t('editor.redo')}>
                <Redo2 size={14} />
              </button>
              {dagJson && (
                <span className="dag-counts">
                  {t('editor.nodesCount').replace('{{nodes}}', String(dagJson.nodes.length)).replace('{{edges}}', String(dagJson.edges.length))}
                </span>
              )}
            </div>
          </div>
          <WorkflowCanvas
            dag={dagJson}
            editable
            scopeKey={pipelineId}
            onEditRule={handleEditRule}
            onConnectRules={connect}
            onDisconnectRules={disconnect}
            onRemoveRules={removeRules}
          />
          <div className="canvas-legend">
            <span className="legend-item">
              <span className="legend-line legend-declared" /> {t('editor.legend.depends')}
            </span>
            <span className="legend-item">
              <span className="legend-line legend-file" /> {t('editor.legend.file')}
            </span>
            <span className="legend-hint">{t('editor.legend.hint')}</span>
          </div>
        </div>

        <div className="editor-panel">
          <div className="panel-header">
            <span>{t('editor.panel.toml')}</span>
            <div className="panel-actions">
              <button
                className="btn-sm"
                title={fullscreen ? t('editor.exitFullscreen') : t('editor.enterFullscreen')}
                aria-label={fullscreen ? t('editor.exitFullscreen') : t('editor.enterFullscreen')}
                onClick={toggleFullscreen}
              >
                {fullscreen ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
              </button>
              {validation && (
                <button
                  className={`val-badge ${validation.unavailable ? 'unavailable' : validation.valid ? 'valid' : 'invalid'}`}
                  style={{ background: 'transparent', border: 'none', cursor: validation.valid ? 'default' : 'pointer' }}
                  onClick={() => setShowErrors((v) => !v)}
                  title={validation.unavailable
                    ? t('editor.validation.tooltip.unavailable')
                    : validation.valid
                      ? t('editor.validation.tooltip.valid')
                      : t('editor.validation.tooltip.invalid')}
                >
                  {validation.valid ? <CheckCircle size={14} /> : <AlertCircle size={14} />}
                  {validation.unavailable
                    ? ` ${t('editor.validation.unavailable')}`
                    : validation.valid
                      ? ` ${t('editor.validation.valid')}`
                      : ` ${t('editor.validation.errors').replace('{{count}}', String(validation.errors.length))}`}
                </button>
              )}
              <button onClick={() => void save()} disabled={saving} className="btn-sm" style={{ background: 'transparent', border: '1px solid var(--color-border)' }}>
                <Save size={14} /> {t('editor.save')}
              </button>
              <button onClick={() => setShowRunDialog(true)} disabled={running || !validation?.valid} className="btn-run">
                <Play size={16} /> {running ? t('editor.starting') : t('editor.run')}
              </button>
            </div>
          </div>
          {showErrors && validation && !validation.valid && (
            <div className="validation-errors">
              {validation.errors.map((e, i) => (
                <div key={i} className="validation-error-row">
                  <span className="validation-error-code">{e.code}</span>
                  {e.line != null && (
                    <button className="btn-sm" style={{ fontSize: '0.7rem' }}
                      title={t('editor.errors.jump')}
                      onClick={() => setHighlightLine(e.line!)}>
                      {t('editor.errors.line').replace('{{line}}', String(e.line))}
                    </button>
                  )}
                  <div className="validation-error-body">
                    <div>
                      {e.rule ? <strong>{e.rule}: </strong> : null}
                      {e.message}
                    </div>
                    {e.suggestion && <div className="validation-error-suggestion">{t('editor.errors.suggestion').replace('{{suggestion}}', e.suggestion)}</div>}
                  </div>
                </div>
              ))}
            </div>
          )}
          {/* #580: a CodeMirror plugin crash is caught by CodeMirror itself
              (logException), so React never sees it — the editor goes blank
              instead. This boundary keeps the rest of the panel usable and
              offers a remount. */}
          <ErrorBoundary
            fallback={
              <div className="empty-state">
                <p>{t('editor.tomlCrashed')}</p>
              </div>
            }
          >
            <TomlEditor value={toml} onChange={(v) => setToml(v)} highlightLine={highlightLine} />
          </ErrorBoundary>
        </div>
      </div>
      </Suspense>
      )}

      {session.state.lastRunResult && (
        <div className={`result-bar ${session.state.lastRunResult.type}`}>
          <span style={{ whiteSpace: 'pre-line', flex: 1 }}>{session.state.lastRunResult.message}</span>
          {saveConflict && (
            <button
              type="button"
              className="btn-sm"
              data-testid="editor-reload-latest"
              onClick={() => void reloadLatest()}
            >
              {t('editor.reloadLatest')}
            </button>
          )}
          <button
            type="button"
            className="result-bar-dismiss"
            onClick={() => session.setRunResult(null)}
            aria-label={t('common.dismiss')}
            title={t('common.dismiss')}
          >
            {t('common.dismiss')}
          </button>
        </div>
      )}

      {showRunDialog && (
        <RunDialog
          onClose={() => setShowRunDialog(false)}
          onSubmit={(dryRun, options) => {
            setShowRunDialog(false);
            void run(dryRun, options);
          }}
        />
      )}

      {inspector && (
        <RuleInspector
          key={inspector.ruleName}
          ruleName={inspector.ruleName}
          rule={inspector.rule}
          onSave={handleInspectorSave}
          onClose={() => setInspector(null)}
        />
      )}

      {showDataModal && (
        <Modal onClose={closeDataModal} labelledBy="data-modal-title" maxWidth={640}>
            <div className="inspector-header" style={{ padding: '0 0 10px 0', marginBottom: 10 }}>
              <h3 id="data-modal-title" style={{ margin: 0 }}>{t('editor.data.title')}</h3>
              <button className="btn-sm" onClick={closeDataModal} aria-label={t('common.close')}><X size={14} /></button>
            </div>
            <div className="pill-bar">
              <button type="button" className={`pill-chip ${dataTab === 'sheet' ? 'active' : ''}`} onClick={() => setDataTab('sheet')}>{t('editor.data.tabSheet')}</button>
              <button type="button" className={`pill-chip ${dataTab === 'upload' ? 'active' : ''}`} onClick={() => setDataTab('upload')}>{t('editor.data.tabUpload')}</button>
              <button type="button" className={`pill-chip ${dataTab === 'verify' ? 'active' : ''}`} onClick={() => setDataTab('verify')}>{t('editor.data.tabVerify')}</button>
            </div>
            {dataTab === 'sheet' && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
                <p className="muted">{t('editor.data.sheetHint')}</p>
                <textarea
                  className="search-input mono"
                  rows={5}
                  value={sheetText}
                  onChange={(e) => setSheetText(e.target.value)}
                />
                <div className="row">
                  <button
                    type="button"
                    className="btn-run"
                    onClick={() => void parseSheet()}
                  >
                    <FileSpreadsheet size={14} /> {t('editor.data.parseBtn')}
                  </button>
                  {sheetParsed && sheetParsed.samples.length > 0 && (
                    <button
                      type="button"
                      className="btn-sm"
                      onClick={insertSampleGroup}
                    >
                      {t('editor.data.insertConfig')} ({sheetParsed.samples.length})
                    </button>
                  )}
                </div>
                {sheetParsed && (
                  <div className="overflow-x" style={{ maxHeight: 180 }}>
                    <table className="data-table">
                      <thead>
                        <tr><th>{t('editor.data.colSample')}</th><th>{t('editor.data.colR1')}</th><th>{t('editor.data.colR2')}</th></tr>
                      </thead>
                      <tbody>
                        {sheetParsed.samples.map((s, idx) => (
                          <tr key={idx}>
                            <td className="mono">{s.sample}</td>
                            <td className="mono">{s.fastq_r1 ?? '-'}</td>
                            <td className="mono">{s.fastq_r2 ?? '-'}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            )}
            {dataTab === 'upload' && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
                <div className="row">
                  <button type="button" className="btn-run" onClick={() => fileUploadRef.current?.click()}>
                    <Upload size={14} /> {t('editor.data.uploadBtn')}
                  </button>
                  <input
                    ref={fileUploadRef}
                    type="file"
                    multiple
                    style={{ display: 'none' }}
                    onChange={(e) => void uploadFiles(e.target.files)}
                  />
                </div>
                {uploadedFiles.length === 0 ? (
                  <div className="empty-state" style={{ padding: '1.5rem 0' }}>{t('editor.data.noUploads')}</div>
                ) : (
                  <div className="overflow-x" style={{ maxHeight: 200 }}>
                    <table className="data-table">
                      <thead><tr><th>{t('editor.data.colPath')}</th><th>{t('editor.data.colSize')}</th></tr></thead>
                      <tbody>
                        {uploadedFiles.map((f) => (
                          <tr key={f.path}>
                            <td className="mono">{f.path}</td>
                            <td>{(f.size_bytes / 1024).toFixed(1)} KB</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            )}
            {dataTab === 'verify' && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
                <label className="inspector-field">
                  <span>{t('editor.data.verifyTree')}</span>
                  <input className="mono" value={verifyTree} onChange={(e) => setVerifyTree(e.target.value)} placeholder="inputs" />
                </label>
                <label className="inspector-field">
                  <span>{t('editor.data.verifyMd5')}</span>
                  <textarea className="search-input mono" rows={4} value={verifyMd5} onChange={(e) => setVerifyMd5(e.target.value)} placeholder="d41d8cd98f00b204e9800998ecf8427e  sample_R1.fastq.gz" />
                </label>
                <div>
                  <button
                    type="button"
                    className="btn-run"
                    disabled={!verifyTree.trim() || !verifyMd5.trim()}
                    onClick={() => void verifyData()}
                  >
                    <CheckCircle size={14} /> {t('editor.data.verifyBtn')}
                  </button>
                </div>
                {verifyRes && (
                  <div className="dash-card" style={{ padding: '0.75rem' }}>
                    <div className="row" style={{ gap: '0.75rem' }}>
                      <span className="status-badge success">{t('editor.data.matched')}: {verifyRes.matched}</span>
                      <span className={`status-badge ${verifyRes.mismatched > 0 ? 'failed' : 'skipped'}`}>{t('editor.data.mismatched')}: {verifyRes.mismatched}</span>
                      <span className={`status-badge ${verifyRes.missing > 0 ? 'failed' : 'skipped'}`}>{t('editor.data.missing')}: {verifyRes.missing}</span>
                      <span className="status-badge">{t('editor.data.extra')}: {verifyRes.extra}</span>
                    </div>
                  </div>
                )}
              </div>
            )}
        </Modal>
      )}

      {showEngineModal && (
        <Modal onClose={closeEngineModal} labelledBy="engine-modal-title">
            <div className="inspector-header" style={{ padding: '0 0 10px 0', marginBottom: 10 }}>
              <h3 id="engine-modal-title" style={{ margin: 0 }}>{t('editor.engineGuard.title')}</h3>
              <button className="btn-sm" onClick={closeEngineModal} aria-label={t('common.close')}><X size={14} /></button>
            </div>
            <div className="inspector-body" style={{ padding: 0 }}>
              <label className="inspector-field">
                <span>{t('editor.engineGuard.minFreeDisk')}</span>
                <input className="mono" value={engineForm.minFreeDisk} onChange={(e) => setEngineForm({ ...engineForm, minFreeDisk: e.target.value })} placeholder="20G" />
              </label>
              <label className="inspector-field">
                <span>{t('editor.engineGuard.reclaimFreeDisk')}</span>
                <input className="mono" value={engineForm.reclaimFreeDisk} onChange={(e) => setEngineForm({ ...engineForm, reclaimFreeDisk: e.target.value })} placeholder="50G" />
              </label>
              <label className="inspector-field">
                <span>{t('editor.engineGuard.tmpDir')}</span>
                <input className="mono" value={engineForm.tmpDir} onChange={(e) => setEngineForm({ ...engineForm, tmpDir: e.target.value })} placeholder="/scratch/tmp" />
              </label>
              <label className="inspector-field">
                <span>{t('editor.engineGuard.protectedTrees')}</span>
                <input className="mono" value={engineForm.protectedTrees} onChange={(e) => setEngineForm({ ...engineForm, protectedTrees: e.target.value })} placeholder="raw_data, references" />
              </label>
              <div className="inspector-field" style={{ marginTop: 6 }}>
                <span>{t('editor.engineGuard.preview')}</span>
                <pre className="code-block mono" style={{ margin: 0, maxHeight: 140, overflow: 'auto' }}>
                  {enginePreviewBlock}
                </pre>
              </div>
            </div>
            <div className="modal-actions" style={{ marginTop: 14 }}>
              <button type="button" className="btn-sm" onClick={closeEngineModal}>{t('run.cancel')}</button>
              <button type="button" className="btn-run" onClick={applyEngineSettings}>
                <Shield size={14} /> {t('editor.engineGuard.apply')}
              </button>
            </div>
        </Modal>
      )}
    </div>
  );
}
