// R1-68: next to a status badge the meter leaves out a label that only repeats it.
import { render } from '@testing-library/react';
import { expect, test } from 'vitest';
import OutcomeMeter from '../components/jobs/OutcomeMeter';

const input = { scanned: 0, copied: 0, errors: 0, skipped: 0, status: 'cancelled' } as const;

test('a status-only meter drops its label when the status is shown beside it', () => {
  const shown = render(<OutcomeMeter {...input} statusShown />);
  expect(shown.container.querySelector('.dg-meter-label')).toBeNull();
  const alone = render(<OutcomeMeter {...input} />);
  expect(alone.container.querySelector('.dg-meter-label')?.textContent).toBe('cancelled');
});

test('a meter with counts keeps its label', () => {
  const r = render(<OutcomeMeter {...input} scanned={40} copied={12} statusShown />);
  expect(r.container.querySelector('.dg-meter-label')?.textContent).toContain('cancelled');
});
