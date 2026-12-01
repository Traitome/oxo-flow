import type { ReactNode } from 'react';

// P1-7 (#907): the deterministic report narrative is a tiny markdown subset
// (h1/h2, **bold**, "- " bullets, "---" hr — see report_agent.rs
// build_narrative). Render that subset instead of showing raw glyphs; lines
// outside the subset render as plain paragraphs. No markdown dependency —
// everything is string-driven and built from React elements, so no HTML
// injection surface exists.
export default function ReportMarkdown({ text }: { text: string }) {
  const lines = text.split('\n');
  const out: ReactNode[] = [];
  let listItems: string[] = [];
  const flushList = (key: string) => {
    if (listItems.length === 0) return;
    out.push(
      <ul key={key} style={{ margin: '4px 0', paddingLeft: '1.2rem' }}>
        {listItems.map((item, i) => <li key={i}>{renderBold(item, `${key}-${i}`)}</li>)}
      </ul>,
    );
    listItems = [];
  };
  const renderBold = (s: string, key: string): ReactNode => {
    // Split on **bold** spans; even indices are plain, odd are bold.
    const parts = s.split('**');
    return parts.map((part, i) => (i % 2 === 1 ? <strong key={`${key}-${i}`}>{part}</strong> : <span key={`${key}-${i}`}>{part}</span>));
  };
  lines.forEach((raw, idx) => {
    const line = raw.trimEnd();
    const key = `md-${idx}`;
    if (line.startsWith('- ')) {
      listItems.push(line.slice(2));
      return;
    }
    flushList(`${key}-list`);
    if (line === '---') {
      out.push(<hr key={key} style={{ border: 'none', borderTop: '1px solid var(--color-border-light)', margin: '10px 0' }} />);
    } else if (line.startsWith('## ')) {
      out.push(<h3 key={key} style={{ fontSize: '0.9rem', margin: '10px 0 4px' }}>{renderBold(line.slice(3), key)}</h3>);
    } else if (line.startsWith('# ')) {
      out.push(<h2 key={key} style={{ fontSize: '1rem', margin: '10px 0 4px' }}>{renderBold(line.slice(2), key)}</h2>);
    } else if (line.trim() === '') {
      out.push(<div key={key} style={{ height: 6 }} />);
    } else {
      out.push(<div key={key}>{renderBold(line, key)}</div>);
    }
  });
  flushList('md-tail');
  return <>{out}</>;
}
