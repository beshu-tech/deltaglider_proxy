import { render } from '@testing-library/react';
import { afterEach, expect, test } from 'vitest';
import ScrollBox from '../components/ScrollBox';

const widen = () => {
  Object.defineProperty(HTMLElement.prototype, 'scrollWidth', { configurable: true, get: () => 500 });
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 100 });
};
afterEach(() => {
  delete (HTMLElement.prototype as unknown as Record<string, unknown>).scrollWidth;
  delete (HTMLElement.prototype as unknown as Record<string, unknown>).clientWidth;
});

test('scroll boxes of one page have unique names that say their section (R3-26)', () => {
  widen();
  const { container } = render(
    <div>
      <h2>Listener</h2>
      <ScrollBox label="Table" className="t"><table /></ScrollBox>
      <h2>Limits</h2>
      <ScrollBox label="Table" className="t"><table /></ScrollBox>
      <ScrollBox label="Table" className="t"><table /></ScrollBox>
    </div>,
  );
  const names = Array.from(container.querySelectorAll('[role=region]')).map((e) => e.getAttribute('aria-label'));
  expect(names).toEqual(['Table: Listener', 'Table: Limits', 'Table: Limits (2)']);
  expect(new Set(names).size).toBe(names.length);
});
