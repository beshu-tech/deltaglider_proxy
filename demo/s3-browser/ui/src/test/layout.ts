import { vi } from 'vitest';

/** jsdom has no layout: give every element a box (520 x 800) and, with `rowHeight`, each row a rect. */
export function mockLayout(rowHeight?: number): void {
  for (const prop of ['offsetHeight', 'clientHeight'] as const) {
    vi.spyOn(HTMLElement.prototype, prop, 'get').mockReturnValue(520);
  }
  for (const prop of ['offsetWidth', 'clientWidth'] as const) {
    vi.spyOn(HTMLElement.prototype, prop, 'get').mockReturnValue(800);
  }
  if (rowHeight === undefined) return;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({
    x: 0, y: 0, top: 0, left: 0, bottom: rowHeight, right: 800, width: 800, height: rowHeight, toJSON: () => ({}),
  } as DOMRect);
}
