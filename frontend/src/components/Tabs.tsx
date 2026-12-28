import { useRef } from 'react';
import type { CSSProperties, KeyboardEvent, ReactNode } from 'react';
import { tabId } from './tabIds';

export interface TabItem {
  key: string;
  label: ReactNode;
}

interface TabsProps {
  tabs: TabItem[];
  active: string;
  onChange: (key: string) => void;
  ariaLabel?: string;
  /** Unique per tab bar; keys the tab/panel ids (`${idPrefix}-tab-${key}`). */
  idPrefix: string;
  className?: string;
  style?: CSSProperties;
  tabClassName?: string | ((active: boolean) => string);
}

/**
 * WAI-ARIA tabs pattern (issue #1822): per-tab id / aria-controls /
 * aria-selected, roving tabindex (0 for the selected tab, -1 otherwise),
 * and ArrowLeft/ArrowRight/Home/End keyboard activation with wrap-around.
 * The consumer renders one panel via `tabPanelProps(...)`.
 */
export default function Tabs({
  tabs,
  active,
  onChange,
  ariaLabel,
  idPrefix,
  className,
  style,
  tabClassName,
}: TabsProps) {
  const refs = useRef<Record<string, HTMLButtonElement | null>>({});

  const selectAndFocus = (key: string) => {
    onChange(key);
    refs.current[key]?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>, index: number) => {
    let nextIndex: number | null = null;
    if (e.key === 'ArrowRight') nextIndex = (index + 1) % tabs.length;
    else if (e.key === 'ArrowLeft') nextIndex = (index - 1 + tabs.length) % tabs.length;
    else if (e.key === 'Home') nextIndex = 0;
    else if (e.key === 'End') nextIndex = tabs.length - 1;
    if (nextIndex === null) return;
    e.preventDefault();
    const next = tabs[nextIndex];
    if (next) selectAndFocus(next.key);
  };

  return (
    <div role="tablist" aria-label={ariaLabel} className={className} style={style}>
      {tabs.map((tab, index) => {
        const isActive = tab.key === active;
        const cls = typeof tabClassName === 'function'
          ? tabClassName(isActive)
          : [tabClassName, isActive ? 'active' : ''].filter(Boolean).join(' ');
        return (
          <button
            key={tab.key}
            ref={(el) => { refs.current[tab.key] = el; }}
            type="button"
            role="tab"
            id={tabId(idPrefix, tab.key)}
            aria-selected={isActive}
            aria-controls={`${idPrefix}-panel`}
            tabIndex={isActive ? 0 : -1}
            className={cls || undefined}
            onClick={() => onChange(tab.key)}
            onKeyDown={(e) => onKeyDown(e, index)}
          >
            {tab.label}
          </button>
        );
      })}
    </div>
  );
}
