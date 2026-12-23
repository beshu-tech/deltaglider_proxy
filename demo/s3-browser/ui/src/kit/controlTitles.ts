const CLEAR = 'button.ant-input-clear-icon:not([title])';
// The pager arrows and the "5 pages" jumps hold only an icon and an aria-label.
const PAGER = '.ant-pagination-prev > button:not([title]), .ant-pagination-next > button:not([title]), .ant-pagination-jump-prev > a:not([title]), .ant-pagination-jump-next > a:not([title])';

function nameControls(): void {
  for (const c of document.querySelectorAll<HTMLElement>(`${CLEAR}, ${PAGER}`)) c.title = c.getAttribute('aria-label') ?? 'Clear';
}

/** AntD draws the Clear button and the pager arrows with an aria-label and no title: the tooltip is their name. Call once at start-up. */
export function installControlTitles(): () => void {
  nameControls();
  const watcher = new MutationObserver(nameControls);
  watcher.observe(document.body, { childList: true, subtree: true });
  return () => watcher.disconnect();
}
