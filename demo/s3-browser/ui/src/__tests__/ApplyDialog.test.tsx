/**
 * ApplyDialog: the plan → diff → apply confirmation. It renders what the
 * server said (diff, new vs existing warnings, restart) and gates Apply on
 * `ok`. The parent runs the real PUT.
 */
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, test, vi } from 'vitest';
import type { SectionApplyResponse } from '../adminApi';
import ApplyDialog from '../components/ApplyDialog';

function renderDialog(response: SectionApplyResponse | null, extra: { loading?: boolean; open?: boolean } = {}) {
  const onApply = vi.fn();
  const onCancel = vi.fn();
  render(
    <ApplyDialog
      open={extra.open ?? true}
      section="advanced"
      response={response}
      onApply={onApply}
      onCancel={onCancel}
      loading={extra.loading}
      summary={<p>Human summary</p>}
    />,
  );
  return { onApply, onCancel };
}

const applyButton = () => screen.getByRole('button', { name: 'Apply and persist changes' });

test('no response renders nothing', () => {
  renderDialog(null);
  expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
});

describe('ok response', () => {
  const ok: SectionApplyResponse = {
    ok: true,
    diff: {
      advanced: {
        cache_size_mb: { before: 100, after: 512 },
        log_level: { before: 'info', after: 'debug' },
      },
      // Another section's diff must not leak into this section's dialog.
      storage: { 'buckets.releases': { before: null, after: {} } },
    },
  };

  test('renders the section diff as before/after rows, and only this section', () => {
    renderDialog(ok);
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByText('advanced')).toBeInTheDocument();
    expect(within(dialog).getByText('Changes (2)')).toBeInTheDocument();
    expect(within(dialog).getByText('cache_size_mb')).toBeInTheDocument();
    expect(within(dialog).getByText(/-\s100/)).toBeInTheDocument();
    expect(within(dialog).getByText(/\+\s512/)).toBeInTheDocument();
    // Strings are JSON-quoted.
    expect(within(dialog).getByText(/\+\s"debug"/)).toBeInTheDocument();
    expect(within(dialog).queryByText('buckets.releases')).not.toBeInTheDocument();
    expect(within(dialog).getByText('Human summary')).toBeInTheDocument();
  });

  test('Apply calls onApply; Cancel calls onCancel', async () => {
    const { onApply, onCancel } = renderDialog(ok);
    const user = userEvent.setup();
    expect(applyButton()).toBeEnabled();
    await user.click(applyButton());
    expect(onApply).toHaveBeenCalledTimes(1);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  // Browser-review item 24: an Apply with nothing to apply is off.
  test('an empty diff disables Apply', () => {
    renderDialog({ ok: true, diff: {} });
    expect(screen.getByText('Changes (0)')).toBeInTheDocument();
    expect(screen.getByText(/nothing to apply/)).toBeInTheDocument();
    expect(applyButton()).toBeDisabled();
  });

  test('a response without a diff keeps Apply on', () => {
    renderDialog({ ok: true });
    expect(applyButton()).toBeEnabled();
  });

  test('loading disables both buttons (PUT in flight)', () => {
    renderDialog(ok, { loading: true });
    expect(applyButton()).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
  });
});

/**
 * UX harvest C21: a refused body showed "Validation failed", a plan, and
 * "Changes (0) — nothing to apply" at once. Now the dialog shows the
 * reason only, in plain words, and offers no Apply.
 */
test('ok:false shows only the reason: no plan, no diff, no Apply', async () => {
  const { onCancel } = renderDialog({
    ok: false,
    error: "lifecycle rule 'qa-lc-rule' expire_after is \"notaduration\". Write a number and a unit, for example 30s, 5m or 1h.",
    diff: { advanced: {} },
    warnings: ['a warning'],
  });
  const refused = screen.getByTestId('apply-dialog-refused');
  expect(refused).toHaveTextContent('This change cannot be applied');
  expect(refused).toHaveTextContent(
    "Lifecycle rule 'qa-lc-rule' expire_after is \"notaduration\". Write a number and a unit, for example 30s, 5m or 1h.",
  );
  expect(screen.queryByText(/Changes \(/)).not.toBeInTheDocument();
  expect(screen.queryByText(/nothing to apply/)).not.toBeInTheDocument();
  expect(screen.queryByText('Human summary')).not.toBeInTheDocument();
  expect(screen.queryByText('a warning')).not.toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Apply and persist changes' })).not.toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Back to the form' }));
  expect(onCancel).toHaveBeenCalledTimes(1);
});

test('ok:false with an unknown error shows it as a sentence', () => {
  renderDialog({ ok: false, error: 'cache_size_mb must be > 0' });
  expect(screen.getByTestId('apply-dialog-refused')).toHaveTextContent('cache_size_mb must be > 0.');
});

test('new warnings show open; existing warnings fold into a closed <details>', () => {
  renderDialog({
    ok: true,
    diff: { advanced: { cache_size_mb: { before: 100, after: 512 } } },
    warnings: ['bucket "releases" has no backend'],
    existing_warnings: ['old warning one', 'old warning two'],
  });
  expect(screen.getByText('1 warning from this change')).toBeInTheDocument();
  expect(screen.getByText('bucket "releases" has no backend')).toBeInTheDocument();
  const existing = screen.getByTestId('apply-dialog-existing-warnings');
  expect(existing.tagName).toBe('DETAILS');
  expect(existing).not.toHaveAttribute('open');
  expect(within(existing).getByText('2 warnings that already existed before this change')).toBeInTheDocument();
  expect(within(existing).getByText('old warning one')).toBeInTheDocument();
  // Warnings never block Apply.
  expect(applyButton()).toBeEnabled();
});

test('a doc URL inside a warning renders as a link', () => {
  renderDialog({
    ok: true,
    diff: {},
    warnings: ['see https://deltaglider.com/docs/how-to/backend-capability-validation for details'],
  });
  expect(screen.getByRole('link')).toBeInTheDocument();
});

test('requires_restart shows the restart banner; absent means no banner', () => {
  renderDialog({ ok: true, diff: {}, requires_restart: true });
  expect(screen.getByText('Restart required')).toBeInTheDocument();
});

test('no restart banner without requires_restart', () => {
  renderDialog({ ok: true, diff: {} });
  expect(screen.queryByText('Restart required')).not.toBeInTheDocument();
});

// Batch-D audit: the banner hard-coded "(listen_addr, cache_size_mb)", but TLS
// and the sync bucket also need a restart. It now lists what the server says.
test('the restart banner lists the server restart reasons, not a fixed field list', () => {
  renderDialog({
    ok: true,
    diff: {},
    requires_restart: true,
    restart_reasons: ['tls config changed — restart required to (re)bind the listener'],
  });
  expect(screen.getByText(/tls config changed — restart required/)).toBeInTheDocument();
  expect(screen.queryByText(/listen_addr, cache_size_mb/)).not.toBeInTheDocument();
});

// Regression: a change inside one rule showed the whole rules array twice,
// truncated at the same prefix; and the first of two queued dialogs did not
// say that a second one follows.
test('a rule-array change names the rule and field, and a queued dialog says its step', () => {
  const rule = (over: Record<string, unknown> = {}) => ({
    name: 'nightly-dr',
    enabled: true,
    source: { bucket: 'releases', prefix: '' },
    destination: { bucket: 'db-archive', prefix: '' },
    replicate_deletes: false,
    ...over,
  });
  render(
    <ApplyDialog
      open
      section="storage"
      response={{
        ok: true,
        diff: {
          storage: {
            'replication.rules': { before: [rule()], after: [rule({ replicate_deletes: true }), rule({ name: 'mirror-2' })] },
          },
        },
      }}
      onApply={() => {}}
      onCancel={() => {}}
      step={{ index: 1, total: 2, what: 'replication rules' }}
    />,
  );
  const dialog = screen.getByRole('dialog');
  expect(within(dialog).getByText('Step 1 of 2 · replication rules')).toBeInTheDocument();
  expect(within(dialog).getByText('Changes (2)')).toBeInTheDocument();
  expect(within(dialog).getByText('replication.rules["nightly-dr"].replicate_deletes')).toBeInTheDocument();
  expect(within(dialog).getByText(/-\sfalse/)).toBeInTheDocument();
  expect(within(dialog).getByText(/\+\strue/)).toBeInTheDocument();
  expect(within(dialog).getByText('replication.rules["mirror-2"]')).toBeInTheDocument();
  expect(within(dialog).getByText('new')).toBeInTheDocument();
});

// UX harvest D37: the first lifecycle rule showed as `lifecycle − null +
// {"enabled":false,…,"rules":[{"action":"delete",…"enable…` — raw JSON cut
// at 120 characters. Now: one line per field, the rule as a field list, and
// the whole JSON behind "Show the raw change".
test('a section created as a whole reads field by field, with the raw JSON folded away', async () => {
  const qaRule = { name: 'qa-lc-rule', action: 'delete', bucket: 'releases', prefix: 'qa-many/', expire_after: '30d', enabled: true };
  render(
    <ApplyDialog
      open
      section="storage"
      response={{ ok: true, diff: { storage: { lifecycle: { before: null, after: { enabled: false, rules: [qaRule] } } } } }}
      onApply={() => {}}
      onCancel={() => {}}
    />,
  );
  const dialog = screen.getByRole('dialog');
  expect(within(dialog).getByText('Changes (2)')).toBeInTheDocument();
  expect(within(dialog).getByText('lifecycle.enabled')).toBeInTheDocument();
  expect(within(dialog).getByText('lifecycle.rules["qa-lc-rule"]')).toBeInTheDocument();
  expect(within(dialog).getByText('"qa-many/"')).toBeInTheDocument();
  expect(within(dialog).getByText('"30d"')).toBeInTheDocument();
  expect(dialog.textContent).not.toMatch(/\.\.\.|…/);
  const raw = within(dialog).getByTestId('apply-dialog-raw');
  expect(raw.closest('details')).not.toHaveAttribute('open');
  await userEvent.setup().click(within(dialog).getByText('Show the raw change'));
  expect(raw.textContent).toContain('"expire_after": "30d"');
});

// R2-04: the classic review of a make-public change warns in plain words.
test('a change that makes a bucket public shows the warning above the diff', () => {
  const response: SectionApplyResponse = { ok: true, diff: { storage: { 'buckets.backup-hz.public': { before: null, after: true } } } };
  render(<ApplyDialog open section="storage" response={response} onApply={vi.fn()} onCancel={vi.fn()} />);
  expect(screen.getByTestId('apply-dialog-public')).toHaveTextContent('Anyone on the internet can read and list every object in the bucket backup-hz, with no credentials.');
});

test('a warning of an encryption change is in plain words, with no mode name and no key id', () => {
  renderDialog({
    ok: true,
    diff: { advanced: { log_level: { before: 'info', after: 'debug' } } },
    warnings: ["bucket 'db-archive': new writes use none instead of aes256-gcm-proxy (key id 'fp-3aa5'). Objects stored before keep their old form and stay readable. To rewrite them, start a re-encrypt job on the bucket"],
  });
  const text = document.body.textContent ?? '';
  expect(text).toContain('New writes to bucket db-archive use no encryption instead of proxy encryption.');
  expect(text).not.toMatch(/aes256|key id|use none/);
});

test('review N5: a refused body still names the list changes that "use the server values" dropped', () => {
  render(
    <ApplyDialog open section="admission" response={{ ok: false, error: 'refused' }} onApply={vi.fn()} onCancel={vi.fn()} notApplied={['Not applied: Request rule n (you added it)']} />,
  );
  expect(screen.getByTestId('apply-dialog-refused')).toBeInTheDocument();
  expect(screen.getByTestId('apply-dialog-not-applied')).toHaveTextContent('Not applied: Request rule n (you added it)');
});
