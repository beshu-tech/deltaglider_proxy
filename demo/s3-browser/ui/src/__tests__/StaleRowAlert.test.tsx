/** R19-7: the banner of a refused stale save tells what is true: the typed text stays until the values load. */
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import StaleRowAlert from '../components/StaleRowAlert';

test('the stale-save banner does not say the edits are lost while they are on screen', () => {
  render(<StaleRowAlert what="group" onReload={() => {}} />);
  expect(screen.getByText(/What you typed is still in the form/)).toBeInTheDocument();
  expect(screen.queryByText(/are lost/)).toBeNull();
  expect(screen.getByRole('button', { name: 'Load current values' })).toBeInTheDocument();
});
