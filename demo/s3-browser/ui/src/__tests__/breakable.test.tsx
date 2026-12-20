// An identifier in row text breaks only after an underscore, never inside a word.
import { render } from '@testing-library/react';
import { expect, test } from 'vitest';
import { breakable } from '../kit/Breakable';
import { PropertyRow } from '../kit/BoxedList';

test('a break point follows each underscore of an identifier, and the text is unchanged', () => {
  const { container } = render(<p>{breakable('one principal can hold 19.9 GiB of it (DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT) as a limit')}</p>);
  expect(container.textContent).toBe('one principal can hold 19.9 GiB of it (DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT) as a limit');
  expect(container.querySelectorAll('wbr')).toHaveLength(4);
  expect(container.innerHTML).toContain('DGP_<wbr>MULTIPART_<wbr>PRINCIPAL_<wbr>SHARE_<wbr>PERCENT');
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
