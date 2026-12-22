// The tooltip of an icon-only button starts with its accessible name, whatever hint a caller adds.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import IconButton from '../components/IconButton';

test('a hint that does not start with the name never replaces the name', () => {
  render(<IconButton label="More actions for backend default" title="More actions" />);
  expect(screen.getByRole('button', { name: 'More actions for backend default' })).toHaveAttribute('title', 'More actions for backend default');
});

test('a hint that starts with the name stays', () => {
  render(<IconButton label="Keyboard shortcuts" title="Keyboard shortcuts (press ?)" />);
  expect(screen.getByRole('button', { name: 'Keyboard shortcuts' })).toHaveAttribute('title', 'Keyboard shortcuts (press ?)');
});

test('no hint: the name is the tooltip', () => {
  render(<IconButton label="Refresh now" />);
  expect(screen.getByRole('button', { name: 'Refresh now' })).toHaveAttribute('title', 'Refresh now');
});
