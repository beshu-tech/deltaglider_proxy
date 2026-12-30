// R1-16, R1-19, R1-20, R1-21: a form dialog says why it cannot save, ties an error to its field, and shows a server error.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import type { ReplicationRuleConfig } from '../adminApi';
import { ReplicationRuleDialog } from '../next/RuleDialogs';
import { DialogStatus } from '../next/DialogParts';
import type { RuleContext } from '../next/rulesView';
import { renderWithQuery } from '../test/render';

const ctx: RuleContext = { on: true, tick: '30s', row: null, now: 0, encrypts: () => null };
const dialog = (save = vi.fn().mockResolvedValue(undefined), rules: ReplicationRuleConfig[] = []) =>
  renderWithQuery(<ReplicationRuleDialog edit={null} reread={vi.fn()} rules={rules} ctx={ctx} save={save} onClose={vi.fn()} onSessionExpired={vi.fn()} />);

let scrolled: Element[];
beforeEach(() => {
  scrolled = [];
  Element.prototype.scrollIntoView = function (this: Element) {
    scrolled.push(this);
  };
});

test('a new rule says why Add Rule is off, in words that name the empty fields (R1-20)', () => {
  dialog();
  expect(screen.getByRole('button', { name: 'Add Rule' })).toBeDisabled();
  const why = screen.getByRole('status');
  expect(why).toHaveTextContent('Fill in Name, Source Bucket and Destination Bucket to continue');
});

test('R17-K: the name starts empty with a placeholder, and Enter in a field saves a valid new newer-wins rule (its button is not red)', async () => {
  const save = vi.fn().mockResolvedValue(undefined);
  const user = userEvent.setup();
  dialog(save);
  const name = screen.getByRole('textbox', { name: 'Name' });
  expect(name).toHaveValue('');
  expect(name).toHaveAttribute('placeholder', 'mirror-releases');
  await user.type(name, 'kb-rule');
  await user.type(screen.getAllByRole('textbox', { name: 'Bucket' })[0], 'releases');
  await user.type(screen.getAllByRole('textbox', { name: 'Bucket' })[1], 'releases-mirror{Enter}');
  expect(screen.getByRole('button', { name: 'Add Rule' }).className).not.toMatch(/destructive/);
  expect(save).toHaveBeenCalledTimes(1);
  expect(save.mock.calls[0][0]).toMatchObject({ name: 'kb-rule', conflict: 'newer-wins', source: { bucket: 'releases' }, destination: { bucket: 'releases-mirror' } });
});

test('a bad interval shows its reason and the field points at it (R1-19)', async () => {
  const user = userEvent.setup();
  dialog();
  const interval = screen.getByRole('textbox', { name: 'Interval' });
  await user.clear(interval);
  await user.type(interval, 'abc');
  await user.tab();
  expect(interval).toHaveAttribute('aria-invalid', 'true');
  const described = interval.getAttribute('aria-describedby');
  expect(described).toBeTruthy();
  expect(document.getElementById(described as string)).toHaveTextContent(/interval|duration|such as/i);
});

test('a refused save shows its reason in the alert colour and scrolls it into view (R1-16, R1-21)', async () => {
  const user = userEvent.setup();
  dialog(vi.fn().mockRejectedValue(new Error('the proxy refused the rule')));
  await user.type(screen.getByRole('textbox', { name: 'Name' }), 'r');
  await user.type(screen.getAllByRole('textbox', { name: 'Bucket' })[0], 'src-bucket');
  await user.type(screen.getAllByRole('textbox', { name: 'Bucket' })[1], 'dst-bucket');
  await user.click(screen.getByRole('button', { name: 'Add Rule' }));
  const alert = await screen.findByRole('alert');
  expect(alert).toHaveTextContent(/refused/i);
  expect(scrolled).toContain(alert);
});

test('the server error line wins over the quiet note colour (R1-21)', () => {
  const css = readFileSync(join(__dirname, '..', 'next', 'next.css'), 'utf8');
  expect(css).toMatch(/\.next-dialog-note\.kit-dialog__error \{[^}]*color: var\(--kit-destructive\)/);
});

test('DialogStatus scrolls a new error into view', () => {
  const { rerender } = render(<DialogStatus busy={false} busyText="" error={null} />);
  rerender(<DialogStatus busy={false} busyText="" error="Boom" />);
  expect(scrolled).toContain(within(document.body).getByRole('alert'));
});
