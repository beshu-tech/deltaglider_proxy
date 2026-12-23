/** R19-11: a cut name shows its full text on hover, in every place that cuts text (one document listener). */
import { fireEvent, render } from '@testing-library/react';
import { afterEach, expect, test } from 'vitest';
import { installCutTitles } from '../kit/cutTitles';

const cutBox = (el: HTMLElement, overflow: boolean) => {
  Object.defineProperty(el, 'scrollWidth', { configurable: true, value: overflow ? 300 : 100 });
  Object.defineProperty(el, 'clientWidth', { configurable: true, value: 100 });
};
let stop = () => {};
afterEach(() => stop());

const MEMBERS: [string, (name: string) => React.ReactElement][] = [
  ['an AntD ellipsis cell', (n) => <span data-testid="cut" style={{ textOverflow: 'ellipsis', overflow: 'hidden' }}>{n}</span>],
  ['an inner span of a cut cell', (n) => <div style={{ textOverflow: 'ellipsis' }} data-testid="cut"><span data-testid="inner">{n}</span></div>],
  ['a sidebar row', (n) => <a style={{ textOverflow: 'ellipsis' }} data-testid="cut">{n}</a>],
];

test.each(MEMBERS)('%s gets its text as the title only while it overflows', (_n, make) => {
  stop = installCutTitles();
  const { getByTestId } = render(make('a-very-long-name-that-does-not-fit'));
  const cut = getByTestId('cut');
  const target = cut.querySelector('[data-testid=inner]') ?? cut;
  cutBox(cut, false);
  fireEvent.mouseOver(target);
  expect(cut).not.toHaveAttribute('title');
  cutBox(cut, true);
  fireEvent.mouseOver(target);
  expect(cut).toHaveAttribute('title', 'a-very-long-name-that-does-not-fit');
});

test('a box with its own title, or inside one, keeps it', () => {
  stop = installCutTitles();
  const { getByTestId } = render(
    <div title="the row">
      <span data-testid="cut" style={{ textOverflow: 'ellipsis' }}>long name</span>
    </div>,
  );
  const cut = getByTestId('cut');
  cutBox(cut, true);
  fireEvent.mouseOver(cut);
  expect(cut).not.toHaveAttribute('title');
});
