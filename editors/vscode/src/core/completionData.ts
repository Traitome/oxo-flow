/**
 * Schema-derived completion/hover data (see scripts/generate-completions.mjs).
 * Pure data access, no vscode imports, so tests can assert integrity without
 * an editor host.
 */
import data from "../generated/oxoflow-completions.json";

export interface PropInfo {
  key: string;
  description?: string;
  type?: string;
  /** Sorted allowed values when the schema constrains them. */
  enums?: string[];
  ref?: string;
  /** True when the schema array's items resolve to an object (TOML `[[key]]`). */
  arrayOfTables?: boolean;
}

export interface ContextData {
  keys: PropInfo[];
}

export interface CompletionData {
  version: number;
  source: string;
  schemaSha256: string;
  contexts: Record<string, ContextData>;
}

export const completionData = data as CompletionData;

export function contextNames(): string[] {
  return Object.keys(completionData.contexts).sort();
}

export function contextKeys(name: string): PropInfo[] {
  return completionData.contexts[name]?.keys ?? [];
}

export function propInfoFor(context: string, key: string): PropInfo | undefined {
  return contextKeys(context).find((k) => k.key === key);
}

export function enumFor(context: string, key: string): string[] | null {
  const info = propInfoFor(context, key);
  return info?.enums && info.enums.length > 0 ? info.enums : null;
}

/** True when the property is a TOML array of tables (`[[key]]`). */
export function isArrayOfTables(info: PropInfo): boolean {
  return info.arrayOfTables === true || info.key === "rules";
}

/** True when the property opens a TOML table/array-of-tables header block. */
export function typeHeaderEligible(info: PropInfo): boolean {
  return isArrayOfTables(info) || info.type === "object" || typeof info.ref === "string";
}

/**
 * TOML type of a property for insertion templates: tables become `[name]`,
 * arrays of tables become `[[name]]`, values become `key = <placeholder>`.
 */
export function insertionFor(info: PropInfo): string {
  if (isArrayOfTables(info)) return `[[${info.key}]]`;
  if (info.type === "object" || info.ref) return `[${info.key}]`;
  if (info.type === "array") return `${info.key} = [\n\t"$1"\n]`;
  if (info.type === "boolean") return `${info.key} = false`;
  if (info.type === "number" || info.type === "integer") return `${info.key} = $1`;
  return `${info.key} = "$1"`;
}

/** Snippet inserted at the start of a new table/array-of-tables block. */
export function headerSnippet(info: PropInfo): string {
  return `${insertionFor(info)}\n$0`;
}
