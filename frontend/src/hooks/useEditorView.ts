import { useCallback, useState } from 'react';

export type EditorViewMode = 'guided' | 'canvas';
export type EditorLeftTab = 'assistant' | 'palette' | 'history';

export interface InspectorState {
  ruleName: string;
  rule: Record<string, unknown> | null;
}

export interface EditorViewResult {
  viewMode: EditorViewMode;
  switchViewMode: (mode: EditorViewMode) => void;
  leftTab: EditorLeftTab;
  setLeftTab: (tab: EditorLeftTab) => void;
  leftCollapsed: boolean;
  toggleLeftCollapsed: () => void;
  fullscreen: boolean;
  toggleFullscreen: () => void;
  showRunDialog: boolean;
  setShowRunDialog: (show: boolean) => void;
  openRunDialogFromGuided: () => void;
  inspector: InspectorState | null;
  setInspector: (inspector: InspectorState | null) => void;
  highlightLine: number | null;
  setHighlightLine: (line: number | null) => void;
}

// Deliberately NOT identity-scoped (see utils/identityStorage.ts): the
// guided/canvas choice describes the device, not the account.
const EDITOR_MODE_STORAGE_KEY = 'oxo_editor_mode';

/**
 * Editor layout and panel-disclosure state: guided/canvas mode (persisted as
 * a device preference), the left rail tabs, the rule inspector, and the run
 * dialog. Extracted from PipelineEditor.tsx (issue #1490 P3).
 */
export function useEditorView(): EditorViewResult {
  const [leftTab, setLeftTab] = useState<EditorLeftTab>('palette');
  const [showRunDialog, setShowRunDialog] = useState(false);
  const [highlightLine, setHighlightLine] = useState<number | null>(null);
  const [viewMode, setViewMode] = useState<EditorViewMode>(() =>
    localStorage.getItem(EDITOR_MODE_STORAGE_KEY) === 'canvas' ? 'canvas' : 'guided',
  );
  const [leftCollapsed, setLeftCollapsed] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [inspector, setInspector] = useState<InspectorState | null>(null);

  const toggleFullscreen = useCallback(() => {
    const next = !fullscreen;
    setFullscreen(next);
    if (next && !document.fullscreenElement) {
      document.documentElement.requestFullscreen().catch(() => { /* ignore */ });
    } else if (!next && document.fullscreenElement) {
      document.exitFullscreen().catch(() => { /* ignore */ });
    }
  }, [fullscreen]);

  const switchViewMode = useCallback((mode: EditorViewMode) => {
    localStorage.setItem(EDITOR_MODE_STORAGE_KEY, mode);
    setViewMode(mode);
  }, []);

  const toggleLeftCollapsed = useCallback(() => setLeftCollapsed((v) => !v), []);

  // Guided mode has no canvas toolbar, so expose the same Run/Dry-Run entry
  // points and switch the user into Canvas + TOML before opening the dialog.
  const openRunDialogFromGuided = useCallback(() => {
    switchViewMode('canvas');
    setShowRunDialog(true);
  }, [switchViewMode]);

  return {
    viewMode,
    switchViewMode,
    leftTab,
    setLeftTab,
    leftCollapsed,
    toggleLeftCollapsed,
    fullscreen,
    toggleFullscreen,
    showRunDialog,
    setShowRunDialog,
    openRunDialogFromGuided,
    inspector,
    setInspector,
    highlightLine,
    setHighlightLine,
  };
}
