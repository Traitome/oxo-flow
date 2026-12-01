import { useMemo, useState } from 'react';
import type { RunResult } from '../context/PipelineSession';
import { diffLines, summarizeDiff } from '../utils/tomlDiff';

// UX-05 (issue #1147): AI-generated workflow output is staged here as a
// PROPOSAL. Nothing from the AI is written into editor state until the user
// accepts the shown diff — a chat round used to overwrite unsaved work.
export interface AiProposal {
  id: string;
  toml: string;
  /** Stable 1-based staging ordinal within the current queue batch; the
   *  panel label keeps it when earlier proposals are applied/discarded. */
  seq: number;
  validation?: unknown;
  pipelineId?: string;
  receivedAt: number;
}

interface UseAiProposalsOptions {
  t: (key: string) => string;
  /** The editor's current content — the diff is always against this. */
  currentToml: string;
  /** Apply accepted content, superseding every in-flight canvas edit. */
  applyToml: (toml: string) => void;
  notify: (result: RunResult) => void;
}

export interface AiProposalsResult {
  proposals: AiProposal[];
  activeProposal: AiProposal | null;
  proposalBatchTotal: number;
  stagePipelineProposal: (data: { toml_content?: string; validation?: unknown; pipeline_id?: string }) => void;
  acceptActiveProposal: () => void;
  discardActiveProposal: () => void;
  reviewNextProposal: () => void;
  proposalDiff: ReturnType<typeof diffLines>;
  proposalSummary: ReturnType<typeof summarizeDiff>;
}

/**
 * The AI proposal queue for the editor (UX-05, issue #1147): staging,
 * review, accept and discard. Extracted verbatim from PipelineEditor.tsx
 * (issue #1490 P3); the editor content (including unsaved edits) is untouched
 * until the user accepts the shown diff.
 */
export function useAiProposals(options: UseAiProposalsOptions): AiProposalsResult {
  const { t, currentToml, applyToml, notify } = options;
  // Pending proposals, oldest first. The displayed proposal is
  // `activeProposalId` when set, else the FIRST pending one — so a second
  // proposal arriving while one is pending is appended, never silently
  // swapped in. Accept/discard are the only ways state leaves here.
  const [proposals, setProposals] = useState<AiProposal[]>([]);
  const [activeProposalId, setActiveProposalId] = useState<string | null>(null);
  const activeProposal = proposals.find((p) => p.id === activeProposalId) ?? proposals[0] ?? null;
  // Highest staging ordinal still pending: the label of a queued proposal
  // does not shift when an earlier one is applied/discarded.
  const proposalBatchTotal = proposals.reduce((max, p) => Math.max(max, p.seq), 0);

  const stagePipelineProposal = (data: { toml_content?: string; validation?: unknown; pipeline_id?: string }) => {
    const proposed = data.toml_content;
    if (!proposed) return;
    // Chat's own Accept/Edit buttons re-deliver the payload the stream
    // already staged; point at the existing proposal instead of duplicating.
    const existing = proposals.find((p) => p.toml === proposed);
    if (existing) {
      setActiveProposalId((current) => current ?? existing.id);
      return;
    }
    setProposals((prev) => {
      // Batch-safe dedupe: two `pipeline_ready` payloads delivered in one
      // React batch both see this updater, so the duplicate is filtered
      // against the accumulated state — the closure check above alone
      // would queue it twice.
      if (prev.some((p) => p.toml === proposed)) return prev;
      return [
        ...prev,
        {
          id: `proposal-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
          toml: proposed,
          // Ordinal within the current queue batch; an emptied queue restarts
          // at 1 so a fresh proposal is still "Proposal 1".
          seq: prev.reduce((max, p) => Math.max(max, p.seq), 0) + 1,
          validation: data.validation,
          pipelineId: data.pipeline_id,
          receivedAt: Date.now(),
        },
      ];
    });
    // Leave the displayed proposal alone; a new arrival only queues.
    notify({
      message: proposals.length > 0 ? t('editor.aiProposal.stagedMore') : t('editor.aiProposal.staged'),
      type: 'info',
    });
  };

  const acceptActiveProposal = () => {
    if (!activeProposal) return;
    // Review follow-up: Apply consumes ONLY the accepted proposal — queued
    // proposals stay reviewable (an earlier version cleared the whole queue,
    // silently dropping the others). The next one becomes active.
    const remaining = proposals.filter((p) => p.id !== activeProposal.id);
    // A canvas edit may still be in flight; accepting supersedes it so a late
    // response cannot overwrite the content the user just approved.
    applyToml(activeProposal.toml);
    setProposals(remaining);
    setActiveProposalId(remaining[0]?.id ?? null);
    notify({
      message: remaining.length > 0
        ? t('editor.aiProposal.acceptedMore').replace('{{count}}', String(remaining.length))
        : t('editor.aiProposal.accepted'),
      type: 'success',
    });
  };

  const discardActiveProposal = () => {
    if (!activeProposal) return;
    const remaining = proposals.filter((p) => p.id !== activeProposal.id);
    setProposals(remaining);
    setActiveProposalId(remaining[0]?.id ?? null);
    notify({ message: t('editor.aiProposal.discarded'), type: 'info' });
  };

  const reviewNextProposal = () => {
    if (proposals.length < 2 || !activeProposal) return;
    const index = proposals.findIndex((p) => p.id === activeProposal.id);
    setActiveProposalId(proposals[(index + 1) % proposals.length].id);
  };

  // Diff against the CURRENT editor content: it is recomputed if the user
  // keeps editing while a proposal is pending, so Accept always states
  // exactly what changes.
  const activeProposalToml = activeProposal?.toml ?? null;
  const proposalDiff = useMemo(
    () => (activeProposalToml === null ? [] : diffLines(currentToml, activeProposalToml)),
    [currentToml, activeProposalToml],
  );
  const proposalSummary = useMemo(() => summarizeDiff(proposalDiff), [proposalDiff]);

  return {
    proposals,
    activeProposal,
    proposalBatchTotal,
    stagePipelineProposal,
    acceptActiveProposal,
    discardActiveProposal,
    reviewNextProposal,
    proposalDiff,
    proposalSummary,
  };
}
