import { afterEach, describe, expect, test, vi } from 'vitest';
import { cleanup, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { TickDialog } from '../next/RuleDialogs';
import { renderWithQuery } from '../test/render';

afterEach(cleanup);

const BASE = { save: vi.fn(), onClose: vi.fn(), onSessionExpired: vi.fn() };

/** What a value shows in the interval dialog: the message under the field and whether Save can run. */
async function shown(kind: 'replication' | 'lifecycle', value: string) {
  const user = userEvent.setup();
  renderWithQuery(<TickDialog kind={kind} value="3h" {...BASE} />);
  const field = screen.getByRole('textbox', { name: 'Interval' });
  await user.clear(field);
  if (value) await user.type(field, value);
  const save = screen.getByRole('button', { name: 'Save' });
  const caption = document.body.textContent ?? '';
  return { save, caption, invalid: field.getAttribute('aria-invalid') === 'true' };
}

describe('the interval dialog: the message and Save agree', () => {
  test.each([
    ['replication', '0', 'Enter 5s or more.'],
    ['replication', '1s', 'Enter 5s or more.'],
    ['replication', 'banana', '"banana" is not a duration. Write a number and a unit, for example 30s, 5m or 1h.'],
    ['lifecycle', '0', 'Enter 1m or more.'],
    ['lifecycle', '30s', 'Enter 1m or more.'],
    ['replication', '99999999999y', 'Enter 1d or less.'],
    ['lifecycle', '8d', 'Enter 7d or less.'],
  ] as const)('%s tick %j is refused and says why', async (kind, value, said) => {
    const { save, caption, invalid } = await shown(kind, value);
    expect(save).toBeDisabled();
    expect(invalid).toBe(true);
    expect(caption).toContain(said);
    expect(caption).not.toMatch(/would use/);
  });

  test.each([
    ['replication', '5s'],
    ['replication', '30s'],
    ['lifecycle', '1m'],
    ['lifecycle', '1h'],
    ['replication', '1d'],
    ['lifecycle', '7d'],
  ] as const)('%s tick %j is saved without a message', async (kind, value) => {
    const { save, invalid } = await shown(kind, value);
    expect(save).toBeEnabled();
    expect(invalid).toBe(false);
  });
});
