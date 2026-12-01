import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { api, describeApiError } from '../api/client';
import type { SamplesheetParseResponse, UploadedFileEntry, VerifyDataResponse } from '../api/types';
import type { RunResult } from '../context/PipelineSession';
import {
  escapeTomlBasicString,
  hasControlOrNewline,
  insertBeforeFirstRuleSection,
  mergeEngineSettingsIntoToml,
  readEngineFormFromToml,
  type EngineFormState,
} from '../utils/editorToml';

const DEFAULT_SAMPLESHEET = 'sample,fastq_r1,fastq_r2\nS1,data/S1_R1.fq.gz,data/S1_R2.fq.gz\nS2,data/S2_R1.fq.gz,data/S2_R2.fq.gz';

interface UseEditorPanelsOptions {
  toml: string;
  setToml: (toml: string) => void;
  searchParams: URLSearchParams;
  t: (key: string) => string;
  notify: (result: RunResult) => void;
}

export interface EditorPanelsResult {
  showDataModal: boolean;
  openDataModal: () => void;
  closeDataModal: () => void;
  dataTab: 'sheet' | 'upload' | 'verify';
  setDataTab: (tab: 'sheet' | 'upload' | 'verify') => void;
  sheetText: string;
  setSheetText: (text: string) => void;
  sheetParsed: SamplesheetParseResponse | null;
  parseSheet: () => Promise<void>;
  insertSampleGroup: () => void;
  uploadedFiles: UploadedFileEntry[];
  verifyTree: string;
  setVerifyTree: (tree: string) => void;
  verifyMd5: string;
  setVerifyMd5: (md5: string) => void;
  verifyRes: VerifyDataResponse | null;
  verifyData: () => Promise<void>;
  showEngineModal: boolean;
  openEngineModal: () => void;
  closeEngineModal: () => void;
  engineForm: EngineFormState;
  setEngineForm: (form: EngineFormState) => void;
  applyEngineSettings: () => void;
  enginePreviewBlock: string;
  fileUploadRef: RefObject<HTMLInputElement | null>;
  uploadFiles: (files: FileList | null | undefined) => Promise<void>;
}

/**
 * The editor's data and `[engine]` modal panels: samplesheet paste/insert,
 * file upload, integrity verification, and the engine-guard form with its
 * live TOML preview. Extracted from PipelineEditor.tsx (issue #1490 P3).
 */
export function useEditorPanels(options: UseEditorPanelsOptions): EditorPanelsResult {
  const { toml, setToml, searchParams, t, notify } = options;
  const [showDataModal, setShowDataModal] = useState(() => searchParams.get('modal') === 'data');
  const [showEngineModal, setShowEngineModal] = useState(() => searchParams.get('modal') === 'engine');
  const [dataTab, setDataTab] = useState<'sheet' | 'upload' | 'verify'>('sheet');
  const [sheetText, setSheetText] = useState(DEFAULT_SAMPLESHEET);
  const [sheetParsed, setSheetParsed] = useState<SamplesheetParseResponse | null>(null);
  const [uploadedFiles, setUploadedFiles] = useState<UploadedFileEntry[]>([]);
  const [verifyTree, setVerifyTree] = useState('inputs');
  const [verifyMd5, setVerifyMd5] = useState('');
  const [verifyRes, setVerifyRes] = useState<VerifyDataResponse | null>(null);
  const [engineForm, setEngineForm] = useState<EngineFormState>(() => readEngineFormFromToml(toml));
  const fileUploadRef = useRef<HTMLInputElement>(null);

  // React to `?modal=data|engine` changes even when PipelineEditor is already mounted.
  const modalParam = searchParams.get('modal');
  const [lastModalParam, setLastModalParam] = useState(modalParam);
  if (lastModalParam !== modalParam) {
    setLastModalParam(modalParam);
    if (modalParam === 'data') {
      setShowDataModal(true);
      setShowEngineModal(false);
    } else if (modalParam === 'engine') {
      setEngineForm(readEngineFormFromToml(toml));
      setShowEngineModal(true);
      setShowDataModal(false);
    }
  }

  useEffect(() => {
    if (showDataModal && dataTab === 'upload') {
      api.listUploadedFiles().then(setUploadedFiles).catch(() => setUploadedFiles([]));
    }
  }, [showDataModal, dataTab]);

  // The original computed the live preview only while the modal was open
  // (the JSX was not rendered otherwise). Keep that property: skip the pure
  // merge entirely when closed instead of recomputing it on every keystroke.
  const enginePreviewBlock = useMemo(
    () => (showEngineModal ? mergeEngineSettingsIntoToml(toml, engineForm).engineBlock : ''),
    [showEngineModal, toml, engineForm],
  );

  const openDataModal = useCallback(() => setShowDataModal(true), []);
  const closeDataModal = useCallback(() => setShowDataModal(false), []);
  const openEngineModal = useCallback(() => {
    setEngineForm(readEngineFormFromToml(toml));
    setShowEngineModal(true);
  }, [toml]);
  const closeEngineModal = useCallback(() => setShowEngineModal(false), []);

  const parseSheet = useCallback(async () => {
    try {
      const res = await api.parseSamplesheet(sheetText);
      setSheetParsed(res);
    } catch (err: unknown) {
      notify({ message: describeApiError(err, t('editor.data.sheetParseFailed')), type: 'error' });
    }
  }, [sheetText, t, notify]);

  const insertSampleGroup = useCallback(() => {
    if (!sheetParsed || sheetParsed.samples.length === 0) return;
    if (sheetParsed.samples.some((s) => hasControlOrNewline(s.sample ?? ''))) {
      notify({ message: t('editor.data.invalidSampleName'), type: 'error' });
      return;
    }
    const sampleList = sheetParsed.samples.map((s) => `"${escapeTomlBasicString(s.sample ?? '')}"`).join(', ');
    const groupSnippet = `[[sample_groups]]\nname = "cohort"\nsamples = [${sampleList}]`;
    const next = insertBeforeFirstRuleSection(toml, groupSnippet);
    setToml(next);
    setShowDataModal(false);
    notify({
      message: t('editor.data.injected').replace('{{count}}', String(sheetParsed.samples.length)),
      type: 'success',
    });
  }, [sheetParsed, toml, setToml, t, notify]);

  const uploadFiles = useCallback(async (files: FileList | null | undefined) => {
    if (!files?.length) return;
    try {
      await api.uploadFiles(files);
      const list = await api.listUploadedFiles();
      setUploadedFiles(list);
      notify({ message: t('editor.data.uploaded'), type: 'success' });
    } catch (err: unknown) {
      notify({ message: describeApiError(err, t('editor.data.uploadFailed')), type: 'error' });
    }
  }, [t, notify]);

  const verifyData = useCallback(async () => {
    try {
      const res = await api.verifyData(verifyTree.trim(), verifyMd5);
      setVerifyRes(res);
    } catch (err: unknown) {
      notify({ message: describeApiError(err, t('editor.data.verifyFailed')), type: 'error' });
    }
  }, [verifyTree, verifyMd5, t, notify]);

  const applyEngineSettings = useCallback(() => {
    const rawFields = [engineForm.minFreeDisk, engineForm.reclaimFreeDisk, engineForm.tmpDir, engineForm.protectedTrees];
    if (rawFields.some(hasControlOrNewline)) {
      notify({ message: t('editor.engineGuard.invalidChars'), type: 'error' });
      return;
    }
    const { nextToml } = mergeEngineSettingsIntoToml(toml, engineForm);
    setToml(nextToml);
    setShowEngineModal(false);
    notify({ message: t('editor.engineGuard.updated'), type: 'success' });
  }, [engineForm, toml, setToml, t, notify]);

  return {
    showDataModal,
    openDataModal,
    closeDataModal,
    dataTab,
    setDataTab,
    sheetText,
    setSheetText,
    sheetParsed,
    parseSheet,
    insertSampleGroup,
    uploadedFiles,
    verifyTree,
    setVerifyTree,
    verifyMd5,
    setVerifyMd5,
    verifyRes,
    verifyData,
    showEngineModal,
    openEngineModal,
    closeEngineModal,
    engineForm,
    setEngineForm,
    applyEngineSettings,
    enginePreviewBlock,
    fileUploadRef,
    uploadFiles,
  };
}
