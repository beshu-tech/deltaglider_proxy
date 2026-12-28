// R45-1: a code chip carries its whole text as a title, for the case that the page cuts it with an ellipsis.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import CodeChip from '../components/CodeChip';

test('the chip title is its text, also for text in parts', () => {
  render(<CodeChip>#{42}</CodeChip>);
  expect(screen.getByTitle('#42')).toBeInTheDocument();
});
