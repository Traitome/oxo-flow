import { scanTomlTopLevelSections, splitSectionStatements } from './tomlSections';

/**
 * TOML string / `[engine]` form helpers moved verbatim out of
 * PipelineEditor.tsx (issue #1490 P3) so the editor hooks and the page share
 * one implementation.
 */

export interface EngineFormState {
  minFreeDisk: string;
  reclaimFreeDisk: string;
  tmpDir: string;
  protectedTrees: string;
}

// Escape a value for safe interpolation into a TOML basic string ("...").
export function escapeTomlBasicString(value: string): string {
  let out = '';
  for (let i = 0; i < value.length; i++) {
    const ch = value[i];
    const code = value.charCodeAt(i);
    if (ch === '\\') out += '\\\\';
    else if (ch === '"') out += '\\"';
    else if (code === 0x08) out += '\\b';
    else if (ch === '\t') out += '\\t';
    else if (ch === '\n') out += '\\n';
    else if (code === 0x0c) out += '\\f';
    else if (ch === '\r') out += '\\r';
    else if (code < 0x20 || code === 0x7f) out += `\\u${code.toString(16).padStart(4, '0')}`;
    else out += ch;
  }
  return out;
}

export function hasControlOrNewline(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code === 0x0a || code === 0x0d || (code < 0x20 && code !== 0x09) || code === 0x7f) {
      return true;
    }
  }
  return false;
}

// scanTomlTopLevelSections / splitSectionStatements live in
// ./tomlSections so the guided rule builder can reuse the exact same
// section scanning when it splices card edits back into the document.

export function insertBeforeFirstRuleSection(toml: string, snippet: string): string {
  const sections = scanTomlTopLevelSections(toml);
  const firstRule = sections.find((s) => s.isArrayTable && s.name === 'rules');
  if (!firstRule) {
    return `${toml.trimEnd()}\n\n${snippet}\n`;
  }
  const before = toml.slice(0, firstRule.headerLineStart).trimEnd();
  const after = toml.slice(firstRule.headerLineStart);
  return before ? `${before}\n\n${snippet}\n\n${after}` : `${snippet}\n\n${after}`;
}

export function unescapeTomlBasicString(raw: string): string {
  return raw.replace(/\\(["\\btnfr])/g, (_, ch: string) => {
    switch (ch) {
      case '"': return '"';
      case '\\': return '\\';
      case 'b': return '\b';
      case 't': return '\t';
      case 'n': return '\n';
      case 'f': return '\f';
      case 'r': return '\r';
      default: return ch;
    }
  });
}

export function readEngineFormFromToml(toml: string): EngineFormState {
  const sections = scanTomlTopLevelSections(toml);
  const engineSec = sections.find((s) => !s.isArrayTable && s.name === 'engine');
  if (!engineSec) {
    return { minFreeDisk: '20G', reclaimFreeDisk: '50G', tmpDir: '', protectedTrees: '' };
  }
  const body = toml.slice(engineSec.bodyStart, engineSec.end);
  const stmts = splitSectionStatements(body);
  let minFreeDisk = '';
  let reclaimFreeDisk = '';
  let tmpDir = '';
  let protectedTrees = '';
  for (const stmt of stmts) {
    const m = stmt.match(/^[ \t]*(min_free_disk|reclaim_free_disk|tmp_dir|protected_data_trees)[ \t]*=[ \t]*([\s\S]*)$/);
    if (!m) continue;
    const key = m[1];
    const rhs = m[2].trim();
    if (key === 'protected_data_trees') {
      const items: string[] = [];
      const strRe = /"((?:\\.|[^"\\])*)"/g;
      let sm: RegExpExecArray | null;
      while ((sm = strRe.exec(rhs)) !== null) {
        items.push(unescapeTomlBasicString(sm[1]));
      }
      protectedTrees = items.join(', ');
    } else {
      const sm = rhs.match(/^"((?:\\.|[^"\\])*)"/);
      const val = sm ? unescapeTomlBasicString(sm[1]) : '';
      if (key === 'min_free_disk') minFreeDisk = val;
      else if (key === 'reclaim_free_disk') reclaimFreeDisk = val;
      else if (key === 'tmp_dir') tmpDir = val;
    }
  }
  return { minFreeDisk, reclaimFreeDisk, tmpDir, protectedTrees };
}

export function mergeEngineSettingsIntoToml(
  toml: string,
  form: EngineFormState,
): { nextToml: string; engineBlock: string } {
  const trees = form.protectedTrees.split(',').map((s) => s.trim()).filter(Boolean);
  const managedOrder = ['min_free_disk', 'reclaim_free_disk', 'tmp_dir', 'protected_data_trees'] as const;
  const managedValues: Record<(typeof managedOrder)[number], string | null> = {
    min_free_disk: form.minFreeDisk.trim() ? `"${escapeTomlBasicString(form.minFreeDisk.trim())}"` : null,
    reclaim_free_disk: form.reclaimFreeDisk.trim() ? `"${escapeTomlBasicString(form.reclaimFreeDisk.trim())}"` : null,
    tmp_dir: form.tmpDir.trim() ? `"${escapeTomlBasicString(form.tmpDir.trim())}"` : null,
    protected_data_trees: trees.length > 0 ? `[${trees.map((p) => `"${escapeTomlBasicString(p)}"`).join(', ')}]` : null,
  };

  const sections = scanTomlTopLevelSections(toml);
  const engineSec = sections.find((s) => !s.isArrayTable && s.name === 'engine');
  if (!engineSec) {
    const lines: string[] = ['[engine]'];
    for (const key of managedOrder) {
      if (managedValues[key] !== null) {
        lines.push(`${key} = ${managedValues[key]}`);
      }
    }
    const engineBlock = lines.join('\n');
    return {
      nextToml: insertBeforeFirstRuleSection(toml, engineBlock),
      engineBlock,
    };
  }

  const body = toml.slice(engineSec.bodyStart, engineSec.end);
  const stmts = splitSectionStatements(body);
  const handled = new Set<string>();
  const outStmts: string[] = [];

  for (const stmt of stmts) {
    const m = stmt.match(/^[ \t]*(min_free_disk|reclaim_free_disk|tmp_dir|protected_data_trees)[ \t]*=/);
    if (m) {
      const key = m[1] as (typeof managedOrder)[number];
      if (!handled.has(key) && managedValues[key] !== null) {
        outStmts.push(`${key} = ${managedValues[key]}`);
      }
      handled.add(key);
    } else {
      outStmts.push(stmt);
    }
  }

  while (outStmts.length > 0 && outStmts[outStmts.length - 1].trim() === '') {
    outStmts.pop();
  }

  for (const key of managedOrder) {
    if (!handled.has(key) && managedValues[key] !== null) {
      outStmts.push(`${key} = ${managedValues[key]}`);
    }
  }

  const headerLine = toml.slice(engineSec.headerLineStart, engineSec.bodyStart).trimEnd();
  const engineBlock = [headerLine, ...outStmts].join('\n');
  const hasFollowingSection = engineSec.end < toml.length;
  const newBody = outStmts.length > 0
    ? `${outStmts.join('\n')}${hasFollowingSection ? '\n\n' : '\n'}`
    : hasFollowingSection ? '\n' : '';
  const nextToml = `${toml.slice(0, engineSec.bodyStart)}${newBody}${toml.slice(engineSec.end)}`;
  return { nextToml, engineBlock };
}
