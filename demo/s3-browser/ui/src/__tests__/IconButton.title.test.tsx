// The tooltip of a classic icon-only control starts with its accessible name, whatever a caller adds.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import IconButton from '../components/IconButton';
import LabelledSwitch from '../components/LabelledSwitch';

test('an icon button shows its label as its tooltip', () => {
  render(<IconButton label="More actions for backend default" />);
  expect(screen.getByRole('button', { name: 'More actions for backend default' })).toHaveAttribute('title', 'More actions for backend default');
});

test('a hint follows the label and never replaces it', () => {
  render(<IconButton label="Keyboard shortcuts" hint="press ?" />);
  expect(screen.getByRole('button', { name: 'Keyboard shortcuts' })).toHaveAttribute('title', 'Keyboard shortcuts (press ?)');
});

test('a switch with no text shows its label as its tooltip', () => {
  render(<LabelledSwitch label="Delta compression default" checked onChange={() => undefined} />);
  expect(screen.getByRole('switch', { name: 'Delta compression default' })).toHaveAttribute('title', 'Delta compression default');
});
