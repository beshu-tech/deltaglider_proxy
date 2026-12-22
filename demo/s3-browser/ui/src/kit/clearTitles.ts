const CLEAR = 'button.ant-input-clear-icon:not([title])';

function nameClearButtons(): void {
  for (const b of document.querySelectorAll<HTMLElement>(CLEAR)) b.title = b.getAttribute('aria-label') ?? 'Clear';
}

/** AntD gives the Clear button of every allowClear input an aria-label and no title: the tooltip is its name. Call once at start-up. */
export function installClearButtonTitles(): () => void {
  nameClearButtons();
  const watcher = new MutationObserver(nameClearButtons);
  watcher.observe(document.body, { childList: true, subtree: true });
  return () => watcher.disconnect();
}
