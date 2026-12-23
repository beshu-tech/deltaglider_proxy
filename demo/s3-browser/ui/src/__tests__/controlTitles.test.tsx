// AntD draws the Clear button of every allowClear input with an aria-label and no title: one watcher gives it its tooltip.
import { Input, Pagination } from 'antd';
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { installControlTitles } from '../kit/controlTitles';

const later = () => new Promise<void>((r) => setTimeout(r));

test('the Clear button of an allowClear input shows "Clear" as its tooltip, also when it renders after the watcher starts', async () => {
  const stop = installControlTitles();
  render(<Input allowClear value="x" onChange={() => undefined} />);
  await later();
  expect(screen.getByRole('button', { name: 'Clear' })).toHaveAttribute('title', 'Clear');
  stop();
});

test('a Clear button that is in the page when the watcher starts gets its tooltip', () => {
  render(<Input allowClear value="x" onChange={() => undefined} />);
  expect(screen.getByRole('button', { name: 'Clear' })).not.toHaveAttribute('title');
  const stop = installControlTitles();
  expect(screen.getByRole('button', { name: 'Clear' })).toHaveAttribute('title', 'Clear');
  stop();
});

test('the pager arrows and the jump links show their name as a tooltip (R16-7)', async () => {
  const stop = installControlTitles();
  const { container } = render(<Pagination total={500} pageSize={10} current={7} showSizeChanger={false} />);
  await later();
  const named = (css: string) => container.querySelector(css)?.getAttribute('title');
  expect(named('.ant-pagination-prev button')).toBe('Previous Page');
  expect(named('.ant-pagination-next button')).toBe('Next Page');
  expect(named('.ant-pagination-jump-prev a')).toBe('Previous 5 Pages');
  expect(named('.ant-pagination-jump-next a')).toBe('Next 5 Pages');
  stop();
});
