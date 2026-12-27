import { test, expect } from '@playwright/test';

// Acceptance scenario for graphical programming (§6.2 of the design spec):
// build a workflow on the canvas — palette, inspector, connect, delete —
// and see the TOML stay in sync with the engine's canonical formatting.

// Simulate a handle-to-handle drag between two nodes (or the same node for
// the self-connect case).
async function dragHandle(
  page: import('@playwright/test').Page,
  fromNode: ReturnType<import('@playwright/test').Locator>,
  toNode: ReturnType<import('@playwright/test').Locator>,
) {
  await waitForCanvasStable(page);
  const from = await fromNode.locator('.react-flow__handle.source').boundingBox();
  const to = await toNode.locator('.react-flow__handle.target').boundingBox();
  if (!from || !to) throw new Error('handle not rendered');
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 10 });
  await page.mouse.up();
}

// Click exactly on an edge's geometry: a bezier edge's bounding-box center
// can sit off the line, so compute the path's midpoint in screen coords.
async function clickEdgeMidpoint(page: import('@playwright/test').Page) {
  await waitForCanvasStable(page);
  const mid = await page
    .locator('.react-flow__edge-path')
    .first()
    .evaluate((el) => {
      const path = el as SVGPathElement;
      const p = path.getPointAtLength(path.getTotalLength() / 2);
      const ctm = path.getScreenCTM();
      if (!ctm) return null;
      const sp = new DOMPoint(p.x, p.y).matrixTransform(ctm);
      return { x: sp.x, y: sp.y };
    });
  if (!mid) throw new Error('edge path geometry unavailable');
  await page.mouse.click(mid.x, mid.y);
}

// The canvas fits the graph once node dimensions settle and marks itself
// with data-fitted; coordinates are only stable to read from then on.
async function waitForCanvasStable(page: import('@playwright/test').Page) {
  await expect(page.locator('.workflow-canvas')).toHaveAttribute('data-fitted', 'true', {
    timeout: 10_000,
  });
}

test.describe('Graphical workflow editor (canvas)', () => {
  test.beforeEach(async ({ page }) => {
    // The editor defaults to Guided mode for new users (issue #82 P1-5);
    // these specs exercise the canvas view.
    await page.addInitScript(() => localStorage.setItem('oxo_editor_mode', 'canvas'));
  });
  test('canvas renders nodes and edges for the default workflow', async ({ page }) => {
    await page.goto('/editor');
    const node = page.locator('.rf-rule-node', { hasText: 'fastqc' });
    await expect(node).toBeVisible();
    // The canvas card is a terminal snippet: env label + shell preview.
    await expect(node.locator('.rf-env-label')).toHaveText('system');
    await expect(node.locator('.rf-rule-shell')).toContainText('fastqc');
    // Two nodes for the default workflow.
    await expect(page.locator('.rf-rule-node')).toHaveCount(2);
  });

  test('initial fit centers the graph on the canvas (#1040 B4)', async ({ page }) => {
    await page.goto('/editor');
    // A 3-node chain — the shape reported as initially clipped at the canvas
    // edge until Fit View was clicked by hand.
    const toml = [
      '[workflow]',
      'name = "chain"',
      '',
      '[[rules]]',
      'name = "a"',
      'output = ["a.txt"]',
      'shell = "echo a > {output[0]}"',
      '',
      '[[rules]]',
      'name = "b"',
      'input = ["a.txt"]',
      'output = ["b.txt"]',
      'shell = "cp {input[0]} {output[0]}"',
      '',
      '[[rules]]',
      'name = "c"',
      'input = ["b.txt"]',
      'output = ["c.txt"]',
      'shell = "cp {input[0]} {output[0]}"',
    ].join('\n');
    await page.locator('.cm-content').click();
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.insertText(toml);
    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });
    await expect(page.locator('.rf-rule-node')).toHaveCount(3);
    await waitForCanvasStable(page);

    const canvas = await page.locator('.workflow-canvas').boundingBox();
    expect(canvas, 'canvas must be laid out').not.toBeNull();
    const boxes = await page.locator('.rf-rule-node').evaluateAll((nodes) =>
      nodes.map((n) => {
        const r = n.getBoundingClientRect();
        return { x: r.x, y: r.y, right: r.right, bottom: r.bottom };
      }),
    );
    expect(boxes).toHaveLength(3);
    // The initial viewport used to stay at React Flow's identity transform
    // until the user clicked Fit View, parking the graph against an edge.
    // A fitted viewport centers the graph's bounds in the canvas (both axes;
    // the horizontal axis may still overflow when minZoom=0.5 clamps a long
    // chain, so centering — not containment — is the invariant). Allow 2px
    // for sub-pixel rounding.
    const minX = Math.min(...boxes.map((b) => b.x));
    const maxX = Math.max(...boxes.map((b) => b.right));
    const minY = Math.min(...boxes.map((b) => b.y));
    const maxY = Math.max(...boxes.map((b) => b.bottom));
    expect(Math.abs((minX + maxX) / 2 - (canvas!.x + canvas!.width / 2))).toBeLessThanOrEqual(2);
    expect(Math.abs((minY + maxY) / 2 - (canvas!.y + canvas!.height / 2))).toBeLessThanOrEqual(2);
    // The reported symptom was vertical clipping: no node may cross the
    // canvas top/bottom edge.
    for (const box of boxes) {
      expect(box.y).toBeGreaterThanOrEqual(canvas!.y - 1);
      expect(box.bottom).toBeLessThanOrEqual(canvas!.y + canvas!.height + 1);
    }
  });

  test('auto-layout arranges a diamond DAG across multiple columns (#548)', async ({ page }) => {
    // A → B, A → C, B → D, C → D: a diamond needs ≥3 distinct layers.
    // The old layout hardcoded parentIds: [] — every node was a root and
    // the whole graph collapsed into one column.
    await page.goto('/editor');
    const toml = [
      '[workflow]',
      'name = "diamond"',
      '',
      '[[rules]]',
      'name = "a"',
      'output = ["a.txt"]',
      'shell = "echo a > {output[0]}"',
      '',
      '[[rules]]',
      'name = "b"',
      'input = ["a.txt"]',
      'output = ["b.txt"]',
      'shell = "cp {input[0]} {output[0]}"',
      '',
      '[[rules]]',
      'name = "c"',
      'input = ["a.txt"]',
      'output = ["c.txt"]',
      'shell = "cp {input[0]} {output[0]}"',
      '',
      '[[rules]]',
      'name = "d"',
      'input = ["b.txt", "c.txt"]',
      'output = ["d.txt"]',
      'shell = "cat {input[0]} {input[1]} > {output[0]}"',
    ].join('\n');
    // Paste the workflow into the TOML pane (single source of truth).
    await page.locator('.cm-content').click();
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.insertText(toml);
    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });

    // Four nodes on the canvas, laid out in ≥3 distinct x positions.
    await expect(page.locator('.rf-rule-node')).toHaveCount(4);
    await page.locator('.rf-layout-btn').click();
    const xs = await page.locator('.rf-rule-node').evaluateAll((nodes) =>
      nodes.map((n) => Math.round(n.getBoundingClientRect().x)),
    );
    const distinct = new Set(xs).size;
    expect(
      distinct,
      `a diamond must spread over ≥3 columns, got xs=${JSON.stringify(xs)}`,
    ).toBeGreaterThanOrEqual(3);
  });

  test('palette adds a grounded tool rule; inspector edits it', async ({ page }) => {
    await page.goto('/editor');
    await page.locator('.rf-rule-node', { hasText: 'fastqc' }).waitFor();

    // Palette: search the embedded Bioconda DB and add the real tool.
    await page.locator('.tool-palette-search input').fill('fastp');
    const firstTool = page.locator('.tool-palette-item', { hasText: 'fastp' }).first();
    await expect(firstTool).toBeVisible();
    await expect(firstTool.locator('.tool-palette-name')).toContainText('fastp');
    await firstTool.locator('.tool-palette-add').click();

    // The new node appears on the canvas with a grounded command, not a stub.
    const newCard = page.locator('.rf-rule-node', { hasText: 'fastp' });
    await expect(newCard).toBeVisible();
    await expect(newCard.locator('.rf-rule-shell')).toContainText('fastp');

    // Inspector: double-click the node and edit the shell.
    await newCard.dblclick();
    await expect(page.locator('#rule-inspector-title')).toContainText('fastp');
    const shellInput = page.locator('.inspector-shell');
    await shellInput.fill('fastp -i {input} -o {output} --thread {threads}');
    await page.locator('.inspector-dialog .btn-run').click();

    // The TOML pane (single source of truth) now carries the edit.
    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });
    const tomlText = page.locator('.cm-content');
    await expect(tomlText).toContainText('fastp -i {input} -o {output} --thread {threads}');
  });

  test('inspector edits rule-level shorthand threads and memory (#1757)', async ({ page }) => {
    await page.goto('/editor');
    const fastqc = page.locator('.rf-rule-node', { hasText: 'fastqc' });
    await fastqc.waitFor();

    // The default workflow declares threads = 2 on the rule (shorthand, no
    // resources table). The inspector must show it, and saving must write
    // back through the shorthand so the edit is effective at runtime.
    await fastqc.dblclick();
    await expect(page.locator('#rule-inspector-title')).toContainText('fastqc');
    const threadsInput = page.locator('.inspector-dialog').getByLabel('Threads');
    await expect(threadsInput).toHaveValue('2');
    await threadsInput.fill('4');
    await page.locator('.inspector-dialog .btn-run').click();

    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });
    const tomlText = page.locator('.cm-content');
    await expect(tomlText).toContainText('threads = 4');
    await expect(tomlText).not.toContainText('threads = 2');

    // Reopening the inspector reads the edited value from the refreshed DAG
    // (the canvas rebuild is debounced after the save; wait for the DAG
    // response carrying the new threads value before double-clicking).
    await expect(async () => {
      const dlg = page.locator('.inspector-dialog');
      if (await dlg.count() > 0) await dlg.getByRole('button', { name: 'Cancel' }).click();
      await fastqc.dblclick();
      await expect(dlg.getByLabel('Threads')).toHaveValue('4', { timeout: 1000 });
    }).toPass({ timeout: 10_000 });
    await expect(page.locator('#rule-inspector-title')).toContainText('fastqc');
    await expect(page.locator('.inspector-dialog').getByLabel('Threads')).toHaveValue('4');
    await page.locator('.inspector-dialog button').filter({ hasText: /Cancel/ }).first().click();
    await expect(page.locator('.inspector-dialog')).toHaveCount(0);

    // Memory shorthand: the same round-trip (clear then re-enter).
    const tomlWithMemory = [
      '[workflow]',
      'name = "shorthand"',
      '',
      '[[rules]]',
      'name = "trim"',
      'output = ["trim.txt"]',
      'shell = "echo trim > {output[0]}"',
      'threads = 2',
      'memory = "8G"',
    ].join('\n');
    await page.locator('.cm-content').click();
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.insertText(tomlWithMemory);
    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });
    const trimNode = page.locator('.rf-rule-node', { hasText: 'trim' });
    await trimNode.dblclick();
    await expect(page.locator('.inspector-dialog').getByLabel('Memory')).toHaveValue('8G');
    await page.locator('.inspector-dialog').getByLabel('Memory').fill('16G');
    await page.locator('.inspector-dialog .btn-run').click();
    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });
    await expect(tomlText).toContainText('memory = "16G"');
    await expect(tomlText).not.toContainText('memory = "8G"');
  });

  test('declared and file edges both render with distinct styles', async ({ page }) => {
    await page.goto('/editor');
    await page.locator('.rf-rule-node', { hasText: 'fastqc' }).waitFor();
    // The default workflow has no file edges (inputs are raw reads), so give
    // the canvas one via the palette + inspector: a rule consuming
    // qc/{sample}_fastqc.html creates a file edge from fastqc.
    await page.locator('.tool-palette-search input').fill('multiqc');
    const multiqcTool = page.locator('.tool-palette-item', { hasText: 'multiqc' }).first();
    await expect(multiqcTool).toBeVisible();
    await multiqcTool.locator('.tool-palette-add').click();
    const multiqcCard = page.locator('.rf-rule-node', { hasText: 'multiqc' });
    await expect(multiqcCard).toBeVisible();
    await multiqcCard.dblclick();
    // Fill inputs so the engine infers a file edge from fastqc's output.
    // (Palette-added rules start with empty input/output lists.)
    await page.locator('.inspector-dialog').getByRole('button', { name: '+ Add input' }).click();
    const inputs = page.locator('.inspector-list-row input').first();
    await inputs.fill('qc/{sample}_fastqc.html');
    await page.locator('.inspector-dialog .btn-run').click();
    await expect(page.locator('.val-badge')).toContainText('Valid', { timeout: 10_000 });
    // File-inferred edge is dashed (svg path with stroke-dasharray on the
    // path element rendered by React Flow). A straight horizontal edge has a
    // zero-height bounding box, which toBeVisible() treats as hidden — assert
    // the computed dash style instead (it also implies the edge is attached).
    const dashedEdge = page.locator('.react-flow__edge-path[style*="dasharray"]');
    await expect(dashedEdge.first()).toHaveCSS('stroke-dasharray', '5px, 4px');
  });

  test('run dialog and dry-run still work from the editor', async ({ page }) => {
    await page.goto('/editor');
    await page.locator('.rf-rule-node', { hasText: 'fastqc' }).waitFor();
    // Run opens the options dialog; Dry-Run (preview) executes the plan only.
    await page.getByRole('button', { name: /^Run/ }).click();
    await expect(page.locator('#run-dialog-title')).toBeVisible();
    // Options fields are present and honored.
    await page.locator('.modal-dialog input[type="number"]').fill('3');
    await page.locator('.modal-dialog').getByRole('button', { name: /Dry-Run/ }).click();
    await expect(page.locator('.result-bar')).toContainText('Dry-Run started', { timeout: 15_000 });
  });

  test('drag-connect adds a declared edge; self-connect is blocked', async ({ page }) => {
    await page.goto('/editor');
    const fastqc = page.locator('.rf-rule-node', { hasText: 'fastqc' });
    const align = page.locator('.rf-rule-node', { hasText: 'align' });
    await fastqc.waitFor();

    // fastqc dragged onto itself must not touch the document.
    await dragHandle(page, fastqc, fastqc);
    await expect(page.locator('.cm-content')).not.toContainText('depends_on');

    // fastqc → align lands as an explicit depends_on in the TOML. The drag
    // retries as a whole: a first-frame font re-measure can shift the
    // handles between coordinate read and mouse-up.
    await expect(async () => {
      await dragHandle(page, fastqc, align);
      await expect(page.locator('.cm-content')).toContainText('depends_on = ["fastqc"]');
    }).toPass({ timeout: 15_000 });
  });

  test('selecting an edge and pressing Delete disconnects it', async ({ page }) => {
    await page.goto('/editor');
    const fastqc = page.locator('.rf-rule-node', { hasText: 'fastqc' });
    const align = page.locator('.rf-rule-node', { hasText: 'align' });
    await fastqc.waitFor();
    await expect(async () => {
      await dragHandle(page, fastqc, align);
      await expect(page.locator('.cm-content')).toContainText('depends_on = ["fastqc"]');
    }).toPass({ timeout: 15_000 });

    // Wait for the debounced canvas rebuild so the drawn edge exists.
    await expect(page.locator('.react-flow__edge')).toHaveCount(1);
    await clickEdgeMidpoint(page);
    await expect(page.locator('.react-flow__edge.selected')).toHaveCount(1);
    await page.keyboard.press('Delete');
    await expect(page.locator('.cm-content')).not.toContainText('depends_on', {
      timeout: 10_000,
    });
  });
});
