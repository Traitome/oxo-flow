import * as vscode from "vscode";
import { DEFAULT_EXECUTABLE, runCli, type CliResult } from "../core/exec";
import { collectFindings, type SettledLike } from "../core/diagnosticsFindings";
import { dedupeFindings, saveFirstFinding, type Finding } from "../core/jsonReport";
import { indexToml } from "../core/tomlIndex";
import { lintArgs, validateArgs } from "../core/cliArgs";
import { withContentSnapshot } from "../core/contentSnapshot";
import { KillRegistry } from "../core/killRegistry";

const DEBOUNCE_MS = 600;

/**
 * Background diagnostics driven by the CLI: `validate --json` always, plus
 * `lint --json` when enabled. Findings are anchored to the `name = "..."`
 * line of the failing rule when one exists, and deduplicated across the two
 * commands (lint intentionally re-runs the format checks).
 */
export class OxoflowDiagnostics implements vscode.Disposable {
  private readonly collection = vscode.languages.createDiagnosticCollection("oxo-flow");
  private readonly timers = new Map<string, NodeJS.Timeout>();
  private readonly kills = new KillRegistry();
  private readonly subscriptions: vscode.Disposable[] = [this.collection];

  constructor(private readonly output: vscode.OutputChannel) {}

  /** Wire the document/config listeners. */
  activate(context: vscode.ExtensionContext): void {
    this.subscriptions.push(
      vscode.workspace.onDidOpenTextDocument((doc) => this.maybeDiagnose(doc, "open")),
      vscode.workspace.onDidChangeTextDocument((e) => this.maybeDiagnose(e.document, "change")),
      vscode.workspace.onDidSaveTextDocument((doc) => this.maybeDiagnose(doc, "save")),
      vscode.workspace.onDidCloseTextDocument((doc) => {
        this.cancel(doc.uri);
        this.collection.delete(doc.uri);
      }),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (e.affectsConfiguration("oxo-flow")) {
          for (const doc of vscode.workspace.textDocuments) this.maybeDiagnose(doc, "config");
        }
      })
    );
    for (const doc of vscode.workspace.textDocuments) this.maybeDiagnose(doc, "open");
    context.subscriptions.push(this);
  }

  /** Entry point used by both the listeners and the Validate/Lint commands. */
  async diagnose(doc: vscode.TextDocument): Promise<void> {
    if (doc.languageId !== "oxoflow" || doc.uri.scheme !== "file") return;
    const uriKey = doc.uri.toString();
    // Supersede any in-flight run for this document: every child it spawned
    // (validate AND lint) is killed, and later registrations from it are
    // killed on arrival. The returned token identifies this run; it must be
    // the registry's own token (never a per-document counter) so that handles
    // registered after a supersession are recognised as stale.
    const generation = this.kills.begin(uriKey);

    // Only `executablePath` (machine-overridable) is read through the
    // resource-scoped view — a folder-level override wins in multi-root and
    // SSH-remote workspaces. The remaining settings are window-scoped; asking
    // for them with a resource makes VS Code warn that the configuration
    // scope is not expected, so they come from the window-scoped view.
    const resourceCfg = vscode.workspace.getConfiguration("oxo-flow", doc.uri);
    const cfg = vscode.workspace.getConfiguration("oxo-flow");
    const executable = resourceCfg.get<string>("executablePath", DEFAULT_EXECUTABLE);
    const includeLint = cfg.get<boolean>("enableLintDiagnostics", true);
    const trace = cfg.get<boolean>("trace", false);
    const cwd = dirname(doc.uri);
    const text = doc.getText();

    const log = (msg: string) => {
      if (trace) this.output.appendLine(msg);
    };

    const onSpawn = (kill: () => void) => {
      this.kills.add(uriKey, generation, kill);
    };

    /** Run both checks against ONE path (the saved file or a buffer snapshot). */
    const runChecks = async (file: string): Promise<Finding[]> => {
      // The spawned command itself is logged by the central `oxo-flow.trace`
      // invocation sink (`[cli] …`), so this context line names only the run.
      log(`[diagnostics] checking ${file}${includeLint ? " (validate + lint)" : " (validate)"}`);
      const [validateRes, lintRes] = await Promise.allSettled([
        runCli(executable, validateArgs(file), { cwd, onSpawn }),
        includeLint ? runCli(executable, lintArgs(file), { cwd, onSpawn }) : Promise.resolve(null),
      ]);
      const settled = (r: PromiseSettledResult<CliResult | null>): SettledLike =>
        r.status === "fulfilled" ? { ok: true, value: r.value } : { ok: false, reason: r.reason };
      return collectFindings(settled(validateRes), settled(lintRes), executable, log);
    };

    let findings: Finding[];
    if (doc.isDirty) {
      // The editor shows content the saved file does not have. Analyze the
      // BUFFER (staged as a sibling `.oxoflow` snapshot, so relative
      // [[include]] resolution is unchanged); never fall back to the stale
      // disk content. If staging fails, refuse loudly instead.
      try {
        findings = await withContentSnapshot(doc.uri.fsPath, text, (snapshotPath) => {
          log(`[diagnostics] unsaved buffer — analyzing snapshot ${snapshotPath}`);
          return runChecks(snapshotPath);
        });
      } catch (e) {
        const message = e instanceof Error ? e.message : String(e);
        log(`[diagnostics] cannot stage unsaved buffer: ${message}`);
        findings = [saveFirstFinding(message)];
      }
    } else {
      findings = await runChecks(doc.uri.fsPath);
    }

    // Drop the result when a newer run superseded this one (or the document
    // was closed): the registry no longer holds our token.
    if (!this.kills.isCurrent(uriKey, generation)) return;
    // Release the finished generation's handles (children already exited).
    this.kills.finish(uriKey, generation);

    this.collection.set(doc.uri, toDiagnostics(text, dedupeFindings(findings)));
  }

  dispose(): void {
    for (const t of this.timers.values()) clearTimeout(t);
    this.timers.clear();
    this.kills.dispose();
    for (const d of this.subscriptions) d.dispose();
  }

  private maybeDiagnose(doc: vscode.TextDocument, trigger: "open" | "change" | "save" | "config"): void {
    if (doc.languageId !== "oxoflow" || doc.uri.scheme !== "file") return;
    const mode = vscode.workspace.getConfiguration("oxo-flow").get<string>("diagnosticMode", "save");
    if (mode === "off") {
      this.collection.delete(doc.uri);
      return;
    }
    const uriKey = doc.uri.toString();
    if (trigger === "change" && mode !== "type") return;
    if (trigger === "save" && mode === "type") return; // already ran while typing
    if (
      trigger === "open" ||
      trigger === "config" ||
      mode === "save" ||
      (trigger === "change" && mode === "type")
    ) {
      // open/config/save run immediately; a change in "type" mode runs
      // debounced below.
      if (mode === "type" && trigger === "change") {
        const prev = this.timers.get(uriKey);
        if (prev) clearTimeout(prev);
        this.timers.set(
          uriKey,
          setTimeout(() => {
            this.timers.delete(uriKey);
            void this.diagnose(doc);
          }, DEBOUNCE_MS)
        );
        return;
      }
      void this.diagnose(doc);
    }
  }

  private cancel(uri: vscode.Uri): void {
    const key = uri.toString();
    const t = this.timers.get(key);
    if (t) clearTimeout(t);
    this.timers.delete(key);
    this.kills.cancel(key);
  }
}

function dirname(uri: vscode.Uri): string {
  return uri.with({ path: uri.path.replace(/\/[^/]*$/, "") }).fsPath;
}

function toDiagnostics(text: string, findings: Finding[]): vscode.Diagnostic[] {
  const index = indexToml(text);
  const docLines = text.split(/\r\n|\n|\r/);
  return findings.map((f) => {
    let line = 0;
    if (f.rule) {
      const ruleLine = index.lineOfRuleName(f.rule);
      if (ruleLine !== null) line = ruleLine;
    }
    const range = new vscode.Range(line, 0, line, Math.max(0, (docLines[line] ?? "").length));
    const message = f.suggestion ? `${f.code}: ${f.message}\n\n${f.suggestion}` : `${f.code}: ${f.message}`;
    const diag = new vscode.Diagnostic(range, message, toSeverity(f.severity));
    diag.source = "oxo-flow";
    diag.code = f.code;
    return diag;
  });
}

function toSeverity(s: Finding["severity"]): vscode.DiagnosticSeverity {
  switch (s) {
    case "error":
      return vscode.DiagnosticSeverity.Error;
    case "warning":
      return vscode.DiagnosticSeverity.Warning;
    default:
      return vscode.DiagnosticSeverity.Information;
  }
}
