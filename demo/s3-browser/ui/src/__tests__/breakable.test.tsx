// An identifier in row text breaks only after an underscore, never inside a word.
import { render } from '@testing-library/react';
import { expect, test } from 'vitest';
import { breakable, breakableTree } from '../kit/Breakable';
import { Paragraphs } from '../kit/Paragraphs';
import { PropertyRow } from '../kit/BoxedList';

test('a break point follows each underscore of an identifier, and the text is unchanged', () => {
  const { container } = render(<p>{breakable('one principal can hold 19.9 GiB of it (DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT) as a limit')}</p>);
  expect(container.textContent).toBe('one principal can hold 19.9 GiB of it (DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT) as a limit');
  expect(container.querySelectorAll('wbr')).toHaveLength(4);
  expect(container.innerHTML).toContain('DGP_<wbr>MULTIPART_<wbr>PRINCIPAL_<wbr>SHARE_<wbr>PERCENT');
});

test('rows and captions keep their plain text: only a dialog body wraps hyphenated words', () => {
  const { container } = render(<p>{breakable('A one-off run')}</p>);
  expect(container.querySelectorAll('.kit-nobreak')).toHaveLength(0);
});

test('plain words, numbers and other nodes get no break point', () => {
  const { container } = render(<p>{breakable('Half of the spool budget, 26.5 GiB')}</p>);
  expect(container.querySelectorAll('wbr')).toHaveLength(0);
  expect(breakable(42)).toBe(42);
});

test('the text under a property name breaks at the underscores of an identifier', () => {
  const { container } = render(<PropertyRow label="All open uploads" below="Half of the budget (DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT)" />);
  expect(container.querySelector('.kit-row__below wbr')).not.toBeNull();
});

// R8 / R7-18: a hyphenated name stays whole on a line; the text is unchanged.
test('in a dialog body a hyphenated word is one unbreakable unit, and the text is unchanged', () => {
  const { container } = render(<p>{breakableTree('It copies the objects in releases/builds/ to bucket releases-mirror.')}</p>);
  expect(container.textContent).toBe('It copies the objects in releases/builds/ to bucket releases-mirror.');
  const whole = container.querySelectorAll('.kit-nobreak');
  expect([...whole].map((e) => e.textContent)).toEqual(['releases-mirror']);
});

test('an identifier with both separators breaks at the underscores only', () => {
  const { container } = render(<p>{breakableTree('Set DGP_ring-size_max now')}</p>);
  expect(container.textContent).toBe('Set DGP_ring-size_max now');
  expect([...container.querySelectorAll('.kit-nobreak')].map((e) => e.textContent)).toEqual(['ring-size']);
  expect(container.querySelectorAll('wbr')).toHaveLength(2);
});

test('a dialog body keeps the names of its plain text elements whole; a code element and a component stay as they are', () => {
  const Own = () => <span>own-name</span>;
  const { container } = render(<div>{breakableTree(<><p>Bucket releases-mirror <strong>db-archive</strong></p><code>a-b</code><Own /></>)}</div>);
  expect([...container.querySelectorAll('.kit-nobreak')].map((e) => e.textContent)).toEqual(['releases-mirror', 'db-archive']);
  expect(container.textContent).toBe('Bucket releases-mirror db-archivea-bown-name');
});

test('a text with a blank line is several paragraphs; the id sits on the wrapper', () => {
  const { container } = render(<Paragraphs id="why" className="note" text={'One.\n\nTwo.'} />);
  expect(container.querySelectorAll('p.note')).toHaveLength(2);
  expect(container.querySelector('#why')?.textContent).toBe('One.Two.');
  const one = render(<Paragraphs id="solo" className="note" text="Only one." />);
  expect(one.container.querySelector('p#solo')).not.toBeNull();
});
