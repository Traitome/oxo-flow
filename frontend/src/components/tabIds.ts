/**
 * Shared WAI-ARIA tabs id helpers (issue #1822), kept out of Tabs.tsx so the
 * component module only exports components (react-refresh rule).
 */

/** Id of the tab element for a tab key. */
export function tabId(idPrefix: string, key: string): string {
  return `${idPrefix}-tab-${key}`;
}

/**
 * Props for the single dynamic tabpanel a tab bar renders: the panel id is
 * stable (every tab's `aria-controls` points to it) and `aria-labelledby`
 * names the active tab. Rendering one panel avoids `aria-controls` pointing
 * at ids that are not in the DOM.
 */
export function tabPanelProps(idPrefix: string, activeKey: string) {
  return {
    role: 'tabpanel' as const,
    id: `${idPrefix}-panel`,
    'aria-labelledby': tabId(idPrefix, activeKey),
    tabIndex: 0,
  };
}
