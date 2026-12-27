// R1-23: a slow listing showed a blank page for seconds; the spinner now shows at 1 s.
import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { LoadingState } from '../kit/StatePage';

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

test('the spinner is shown within one second, not before the flicker guard', () => {
  render(<LoadingState label="Listing objects" />);
  act(() => { vi.advanceTimersByTime(200); });
  expect(screen.queryByRole('progressbar')).toBeNull();
  act(() => { vi.advanceTimersByTime(800); });
  expect(screen.getByRole('progressbar', { name: 'Listing objects' })).toBeTruthy();
});

test('R36-6: a wait of about 2 s also shows a line of text, not only the spinner', () => {
  render(<LoadingState label="Checking your session" heading="DeltaGlider Proxy" />);
  act(() => { vi.advanceTimersByTime(1500); });
  expect(screen.queryByText(/Still waiting for the proxy/)).toBeNull();
  act(() => { vi.advanceTimersByTime(700); });
  expect(screen.getByRole('status')).toHaveTextContent('Still waiting for the proxy…');
});
