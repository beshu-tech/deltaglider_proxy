import { describe, expect, it } from 'vitest';
import { render, screen } from '@testing-library/react';
import { RelativeSeconds, RelativeTime } from '../components/RelativeTime';
import { formatDateTime } from '../dateTime';

const WHEN = Date.UTC(2026, 11, 24, 8, 51, 22);

describe('RelativeTime', () => {
  it('shows the relative time and the absolute time of the shared format as the title', () => {
    render(<RelativeTime at={WHEN} now={WHEN + 300_000} />);
    const el = screen.getByText('5m ago');
    expect(el.getAttribute('title')).toBe(formatDateTime(WHEN));
    expect(el.getAttribute('title')).toMatch(/^Dec 24, 2026, .+ [AP]M .+$/);
  });
  it('takes seconds from a job record and shows a dash for none', () => {
    render(<><RelativeSeconds ts={WHEN / 1000} /><span data-testid="none"><RelativeSeconds ts={null} /></span></>);
    expect(screen.getByTitle(formatDateTime(WHEN))).toBeTruthy();
    expect(screen.getByTestId('none').textContent).toBe('—');
  });
});
