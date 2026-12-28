/**
 * Pure task-definition logic (vscode-free): the document kinds, CLI argument
 * vectors, folder resolution and the post-run auto-open-graph decision.
 * `providers/taskProvider.ts` is a thin adapter over this module.
 */
import {
  applyRepairArgs,
  cleanArgs,
  dryRunArgs,
  graphArgs,
  resumeArgs,
  runArgs,
  templateArgs,
  type GraphFormat,
} from "./cliArgs";

export const TASK_TYPE = "oxo-flow";

/** Documented task kinds — must match `contributes.taskDefinitions[0].kind.enum`. */
export const TASK_KINDS = ["run", "dry-run", "graph", "resume", "generate", "apply-repair"] as const;
export type TaskKind = (typeof TASK_KINDS)[number];

/**
 * Internal kind for the Clean Outputs tasks (`oxo-flow clean --force`,
 * optionally `--orphans`). Deliberately NOT in `TASK_KINDS` (never advertised
 * in tasks.json) and never treated as a pipeline `run` by the post-run
 * auto-open-graph hook (issue #1862).
 */
export type CleanTaskKind = "clean";

export interface OxoflowTaskDefinition {
  type: string;
  workflow: string;
  kind?: TaskKind | CleanTaskKind;
  target?: string;
  jobs?: number;
  keepGoing?: boolean;
  /** `graph` tasks only: output format (`-f`, ascii is the CLI default). */
  format?: GraphFormat;
  /**
   * `apply-repair` tasks only: the reviewed patch document (whole `.oxoflow`
   * workflow) passed to `--apply-patch` (issue #1302).
   */
  patch?: string;
  /**
   * `apply-repair` tasks only: the failed run's workdir forwarded as
   * `--workdir` when the workflow argument lives outside it.
   */
  workdir?: string;
  extraArgs?: string[];
}

/**
 * Build the CLI argument vector for a task definition. Pure so the task
 * schema contract and the trace line are unit-testable without `vscode`.
 */
export function taskArgs(
  def: OxoflowTaskDefinition,
  kind: TaskKind | CleanTaskKind,
  overrideArgs?: string[]
): string[] {
  if (overrideArgs) return overrideArgs;
  if (kind === "clean") return cleanArgs(def.workflow, { force: true });
  const runOpts = {
    file: def.workflow,
    jobs: def.jobs,
    keepGoing: def.keepGoing,
    targets: def.target ? [def.target] : [],
    extraArgs: def.extraArgs,
  };
  if (kind === "run") return runArgs(runOpts);
  // CLI dry-run takes neither `-j` nor `-k` (see dryRunArgs) — jobs and
  // keepGoing on the shared task definition are honored for `run` only.
  if (kind === "dry-run") return dryRunArgs(runOpts);
  if (kind === "resume") return resumeArgs(def.workflow, def.extraArgs);
  // Documented contract (vscode-extension.md): a tasks.json `generate` task
  // runs AI template generation with extraArgs[0] as the description —
  // without this branch it fell through to `graph` and silently produced a
  // DAG instead.
  if (kind === "generate") return templateArgs(def.extraArgs?.[0] ?? "", def.workflow);
  // Issue #1302: the reviewed patch rides `--apply-patch`; the CLI's apply
  // path validates it before any write. A definition without `patch` reaches
  // the CLI's honest "cannot read" narration rather than a silent no-op.
  if (kind === "apply-repair") return applyRepairArgs(def.workflow, def.patch ?? "", def.workdir);
  return graphArgs(def.workflow, def.format);
}

/**
 * Post-run hook decision: auto-open the DAG graph after a SUCCESSFUL pipeline
 * run only. Clean tasks carry the internal `clean` kind (issue #1862), so
 * they never trigger a graph task.
 */
export function shouldOpenGraphAfterTask(
  definition: Partial<OxoflowTaskDefinition> | undefined,
  exitCode: number
): boolean {
  if (exitCode !== 0) return false;
  if (!definition || definition.type !== TASK_TYPE) return false;
  return (definition.kind ?? "run") === "run";
}

/** Minimal folder shape (vscode.WorkspaceFolder or a test stand-in). */
export interface TaskFolderLike {
  readonly uri: { readonly fsPath: string };
}

/** `task.scope` is a WorkspaceFolder object or a `TaskScope` enum number. */
export function scopeFolder(scope: unknown): TaskFolderLike | undefined {
  if (scope && typeof scope === "object" && "uri" in scope) {
    const candidate = scope as TaskFolderLike;
    if (candidate.uri && typeof candidate.uri.fsPath === "string") return candidate;
  }
  return undefined;
}

function isAbsolutePath(p: string): boolean {
  return p.startsWith("/") || p.startsWith("\\") || /^[A-Za-z]:[\\/]/.test(p);
}

/** Join a relative path onto a folder path using the folder's separator. */
export function joinFolderPath(folderPath: string, relativePath: string): string {
  const sep = folderPath.includes("\\") && !folderPath.includes("/") ? "\\" : "/";
  const base = folderPath.replace(/[/\\]+$/, "");
  const rel = relativePath.replace(/^[/\\]+/, "");
  return `${base}${sep}${rel}`;
}

function containsPath(folderPath: string, candidatePath: string): boolean {
  const base = folderPath.replace(/[/\\]+$/, "");
  return candidatePath === base || candidatePath.startsWith(`${base}/`) || candidatePath.startsWith(`${base}\\`);
}

export interface ResolvedTaskFolder<F extends TaskFolderLike = TaskFolderLike> {
  readonly folder: F;
  /** Absolute workflow path the task will execute. */
  readonly workflowPath: string;
}

/**
 * Pick the workspace folder a task belongs to (issue #1863). In a multi-root
 * workspace a relative `workflow` used to resolve against folder 1 because
 * `Uri.file("pipeline.oxoflow")` is outside every folder and `getWorkspaceFolder`
 * then fell back to `workspaceFolders[0]`. Order:
 *
 * 1. A folder-scoped task (`tasks.json` in that folder) uses its scope folder.
 * 2. An absolute workflow resolves to the folder containing it.
 * 3. A relative workflow resolves to the first folder where the file exists.
 * 4. Otherwise the scope folder, then the first workspace folder.
 */
export function resolveTaskFolder<F extends TaskFolderLike>(
  workflowPath: string,
  scope: TaskFolderLike | undefined,
  folders: readonly F[],
  exists: (absPath: string) => boolean
): ResolvedTaskFolder<F> | undefined {
  const scopeFolderMatch =
    scope === undefined ? undefined : folders.find((f) => f.uri.fsPath === scope.uri.fsPath) ?? (scope as F);
  if (isAbsolutePath(workflowPath)) {
    const containing = folders.find((f) => containsPath(f.uri.fsPath, workflowPath));
    const folder = containing ?? scopeFolderMatch ?? folders[0];
    return folder ? { folder, workflowPath } : undefined;
  }
  if (scopeFolderMatch) {
    return { folder: scopeFolderMatch, workflowPath: joinFolderPath(scopeFolderMatch.uri.fsPath, workflowPath) };
  }
  for (const folder of folders) {
    const candidate = joinFolderPath(folder.uri.fsPath, workflowPath);
    if (exists(candidate)) return { folder, workflowPath: candidate };
  }
  return folders.length > 0
    ? { folder: folders[0], workflowPath: joinFolderPath(folders[0].uri.fsPath, workflowPath) }
    : undefined;
}
