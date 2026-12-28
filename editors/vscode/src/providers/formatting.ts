import * as vscode from "vscode";
import { DEFAULT_EXECUTABLE } from "../core/exec";
import { runFormat } from "../core/formatRunner";

/**
 * Formatting via the engine's canonical TOML formatter (`oxo-flow format`).
 * The buffer (not the disk file) is formatted: content goes to a temp copy so
 * unsaved documents work and the original file is never touched directly.
 * The process work lives in `core/formatRunner.ts`; this class is the thin
 * VS Code adapter (error reporting goes through `onError`, which the
 * extension wires to the Report Issue toast).
 */
export class OxoflowFormattingProvider implements vscode.DocumentFormattingEditProvider {
  constructor(private readonly onError: (message: string) => void = defaultErrorReporter) {}

  async provideDocumentFormattingEdits(
    document: vscode.TextDocument,
    _options: vscode.FormattingOptions,
    token: vscode.CancellationToken
  ): Promise<vscode.TextEdit[] | undefined> {
    const cfg = vscode.workspace.getConfiguration("oxo-flow", document.uri);
    const executable = cfg.get<string>("executablePath", DEFAULT_EXECUTABLE);
    const text = document.getText();
    const result = await runFormat(executable, text, { isCancelled: () => token.isCancellationRequested });
    if (!result.ok) {
      if ("cancelled" in result) return undefined;
      this.onError(`oxo-flow format: ${result.error}`);
      return undefined;
    }
    if (result.text === text) return [];
    const fullRange = new vscode.Range(document.positionAt(0), document.positionAt(text.length));
    return [vscode.TextEdit.replace(fullRange, result.text)];
  }
}

function defaultErrorReporter(message: string): void {
  void vscode.window.showErrorMessage(message);
}
