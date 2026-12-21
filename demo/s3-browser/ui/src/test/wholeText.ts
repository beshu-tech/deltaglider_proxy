/** A `getByText` matcher for text that a dialog splits into pieces (a hyphenated name is its own element): the deepest element whose whole text matches. */
export const wholeText = (match: string | RegExp) => (_content: string, el: Element | null): boolean => {
  const ok = (t: string | null) => (typeof match === 'string' ? (t ?? '').trim() === match : match.test(t ?? ''));
  return el !== null && ok(el.textContent) && ![...el.children].some((c) => ok(c.textContent));
};
