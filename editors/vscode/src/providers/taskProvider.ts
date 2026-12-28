import * as vscode from "vscode";
import { existsSync } from "node:fs";
import { traceInvocation } from "../core/exec";
import {
  resolveTaskFolder,
  scopeFolder,
  TASK_TYPE,
  taskArgs,
  type CleanTaskKind,
  type OxoflowTaskDefinition,
  type TaskKind,
} from "../core/taskDefinition";

export {
  shouldOpenGraphAfterTask,
  TASK_KINDS,
  TASK_TYPE,
  taskArgs,
  type CleanTaskKind,
  type OxoflowTaskDefinition,
  type TaskKind,
} from "../core/taskDefinition";

/**
 * Task integration: `oxo-flow` tasks show up in the task list and run in the
 * terminal panel with proper lifecycle (rerun, cancellation). The commands
 * reuse the same factory so Run/Dry-Run/Graph always behave like tasks.
 */
export class OxoflowTaskProvider implements vscode.TaskProvider {
  constructor(private readonly executable: () => string) {}

  async provideTasks(): Promise<vscode.Task[]> {
    const folders = vscode.workspace.workspaceFolders ?? [];
    const tasks: vscode.Task[] = [];
    for (const folder of folders) {
      const files = await vscode.workspace.findFiles(
        new vscode.RelativePattern(folder, "**/*.oxoflow"),
        "**/node_modules/**",
        20
      );
      for (const file of files.slice(0, 10)) {
        tasks.push(
          createTask(
            this.executable(),
            folder,
            {
              type: TASK_TYPE,
              workflow: relativeWorkflow(folder, file),
            },
            "run"
          )
        );
      }
    }
    return tasks;
  }

  resolveTask(task: vscode.Task): vscode.Task | undefined {
    const def = task.definition as OxoflowTaskDefinition;
    if (!def?.workflow) return undefined;
    // A folder-scoped task (tasks.json in that folder) runs in THAT folder;
    // a relative workflow resolves against the right folder in multi-root
    // workspaces (issue #1863).
    const resolved = resolveFolderForWorkflow(def.workflow, scopeFolder(task.scope) as vscode.WorkspaceFolder | undefined);
    if (!resolved) return undefined;
    // Tasks saved in tasks.json predate the `kind` field — fall back to the
    // legacy name-prefix sniffing ("dry-run …") for those.
    return createTask(
      this.executable(),
      resolved,
      def,
      def.kind ?? (task.name.startsWith("dry-run") ? "dry-run" : "run")
    );
  }
}

/** Resolve the folder a workflow path belongs to (scope, containment, existence). */
export function resolveFolderForWorkflow(
  workflow: string,
  scope: vscode.WorkspaceFolder | undefined
): vscode.WorkspaceFolder | undefined {
  return resolveTaskFolder(
    workflow,
    scope,
    vscode.workspace.workspaceFolders ?? [],
    (candidate) => fileExists(candidate)
  )?.folder;
}

function fileExists(path: string): boolean {
  // Synchronous existence check keeps resolveTask (sync API) simple; any
  // failure reads as "not in this folder" and falls through to the next one.
  try {
    return existsSync(path);
  } catch {
    return false;
  }
}

export function resolveFolder(uri: vscode.Uri): vscode.WorkspaceFolder | undefined {
  return vscode.workspace.getWorkspaceFolder(uri) ?? vscode.workspace.workspaceFolders?.[0];
}

export function relativeWorkflow(folder: vscode.WorkspaceFolder, file: vscode.Uri): string {
  const folderPath = folder.uri.fsPath;
  const filePath = file.fsPath;
  // A bare prefix match treats sibling folders sharing a name prefix
  // ("proj" vs "proj-archive") as inside the workspace — require a path
  // separator after the folder (a trailing separator in folderPath counts).
  const endsWithSep = folderPath.endsWith("/") || folderPath.endsWith("\\");
  const inside = endsWithSep
    ? filePath.startsWith(folderPath)
    : filePath.startsWith(`${folderPath}/`) || filePath.startsWith(`${folderPath}\\`);
  if (inside) {
    const rel = filePath.slice(folderPath.length).replace(/^[/\\]/, "");
    return rel.length > 0 ? rel : filePath;
  }
  return filePath;
}

export function createTask(
  executable: string,
  folder: vscode.WorkspaceFolder,
  def: OxoflowTaskDefinition,
  kind: TaskKind | CleanTaskKind,
  overrideArgs?: string[],
  /** Display name override (e.g. "clean …" for cleanup tasks). */
  nameOverride?: string
): vscode.Task {
  const args = taskArgs(def, kind, overrideArgs);
  // ShellQuotedString is a plain object interface, not a constructor: pass
  // {value, quoting} literals so no shell metacharacter in paths/args breaks.
  const strong = (value: string) => ({ value, quoting: vscode.ShellQuoting.Strong });
  const execution = new vscode.ShellExecution(strong(executable), args.map(strong), {
    cwd: folder.uri.fsPath,
  });
  // Every task launch reports through the same trace sink as `runCli`, so
  // `oxo-flow.trace` covers terminal tasks too (issue #1860).
  traceInvocation("task", executable, args);
  const name = nameOverride ?? `${kind} ${def.workflow}`;
  const task = new vscode.Task(def, folder, name, TASK_TYPE, execution, []);
  task.presentationOptions = { reveal: vscode.TaskRevealKind.Always, panel: vscode.TaskPanelKind.Dedicated, clear: true };
  return task;
}
