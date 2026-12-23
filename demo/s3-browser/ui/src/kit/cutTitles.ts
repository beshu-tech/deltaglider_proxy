const REACH = 4;

/** The cut text under the pointer that has no tooltip: the nearest ellipsis box that overflows, unless it or an ancestor has a title. */
function cutWithoutTitle(from: Element | null): HTMLElement | null {
  let el = from instanceof HTMLElement ? from : null;
  for (let i = 0; el && i < REACH; i++, el = el.parentElement) {
    if (getComputedStyle(el).textOverflow !== 'ellipsis' || el.scrollWidth <= el.clientWidth + 1) continue;
    for (let up: HTMLElement | null = el; up; up = up.parentElement) if (up.getAttribute('title')) return null;
    return el;
  }
  return null;
}

/** Every cut name has its full text as the tooltip: one listener for both interfaces. Call once at start-up. */
export function installCutTitles(): () => void {
  const onOver = (e: MouseEvent) => {
    const cut = e.target instanceof Element ? cutWithoutTitle(e.target) : null;
    const text = cut?.textContent?.trim();
    if (cut && text) cut.title = text;
  };
  document.addEventListener('mouseover', onOver, true);
  return () => document.removeEventListener('mouseover', onOver, true);
}
