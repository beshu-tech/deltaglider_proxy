/** R1-34: the "Add demo data" button is full-strength text; opacity 0.7 on it read 3.4:1 in the light theme. */
import { screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import DemoDataGenerator from '../components/DemoDataGenerator';
import { renderWithQuery } from '../test/render';

test('the inline button is not dimmed while idle', () => {
  renderWithQuery(<DemoDataGenerator bucket="releases" onDone={() => {}} label="Add demo data to empty-bucket" />);
  expect(screen.getByRole('button', { name: 'Add demo data to empty-bucket' }).style.opacity).toBe('1');
});
