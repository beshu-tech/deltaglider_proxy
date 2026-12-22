// AntD draws the Clear button of every allowClear input with an aria-label and no title: one watcher gives it its tooltip.
import { Input } from 'antd';
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { installClearButtonTitles } from '../kit/clearTitles';

const later = () => new Promise<void>((r) => setTimeout(r));

test('the Clear button of an allowClear input shows "Clear" as its tooltip, also when it renders after the watcher starts', async () => {
  const stop = installClearButtonTitles();
  render(<Input allowClear value="x" onChange={() => undefined} />);
  await later();
  expect(screen.getByRole('button', { name: 'Clear' })).toHaveAttribute('title', 'Clear');
  stop();
});

test('a Clear button that is in the page when the watcher starts gets its tooltip', () => {
  render(<Input allowClear value="x" onChange={() => undefined} />);
  expect(screen.getByRole('button', { name: 'Clear' })).not.toHaveAttribute('title');
  const stop = installClearButtonTitles();
  expect(screen.getByRole('button', { name: 'Clear' })).toHaveAttribute('title', 'Clear');
  stop();
});
