// AntD draws these controls with an aria-label and no title: the Clear button, the pager arrows (and the "5 pages" jumps), the expand arrow of a table row.
const CONTROLS = [
  'button.ant-input-clear-icon',
  '.ant-pagination-prev > button',
  '.ant-pagination-next > button',
  '.ant-pagination-jump-prev > a',
  '.ant-pagination-jump-next > a',
  'button.ant-table-row-expand-icon',
].join(', ');

function nameControls(): void {
  for (const c of document.querySelectorAll<HTMLElement>(CONTROLS)) {
    const name = c.getAttribute('aria-label') ?? 'Clear';
    if (c.title !== name) c.title = name;
  }
}

/** The tooltip of each such control is its name, and follows it (Expand row, Collapse row). Call once at start-up. */
export function installControlTitles(): () => void {
  nameControls();
  const watcher = new MutationObserver(nameControls);
  watcher.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['aria-label'] });
  return () => watcher.disconnect();
}
