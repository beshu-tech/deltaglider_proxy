// Ratchet: a field of the new interface shows the example that the classic one showed, while it is empty.
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { EntryRow, TextAreaRow } from '../kit/BoxedList';
import { AddBackendDialog } from '../next/BackendDialogs';
import { NewBucketDialog } from '../next/BucketDialogs';
import { BootstrapCredentialsDialog } from '../next/CredentialsDialogs';
import { ProviderDialog } from '../next/ExternalAuthDialogs';
import { NewGroupDialog } from '../next/GroupDialogs';
import NewFolderDialog from '../next/NewFolderDialog';
import { LifecycleRuleDialog, ReplicationRuleDialog, TickDialog } from '../next/RuleDialogs';
import type { RuleContext } from '../next/rulesView';
import { NewUserDialog } from '../next/UserDialogs';
import { renderWithQuery } from '../test/render';

afterEach(cleanup);

const noop = vi.fn();
const ctx: RuleContext = { on: true, tick: '30s', row: null, now: 0, encrypts: () => null };
const BASE = { onClose: noop, onSessionExpired: noop };

/** The field's placeholder: its row is found by the accessible name (the title), `at` picks one of several with the same name. */
function placeholderOf(name: string, at = 0): string | null {
  const fields = screen.queryAllByRole('textbox', { name });
  // A field with suggestions is a combobox; the ones without are textboxes.
  const all = [...fields, ...screen.queryAllByRole('combobox', { name })].sort((a, b) => (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
  return all[at].getAttribute('placeholder');
}

type Example = [name: string, at: number, example: string];
interface Screen {
  page: string;
  open: () => Promise<void> | void;
  /** Field name (the title of its row), which one of the same name, the classic example. */
  fields: Example[];
}

const lifecycle = (action?: string) => async () => {
  renderWithQuery(<LifecycleRuleDialog edit={null} reread={noop} rules={[]} ctx={ctx} save={noop} {...BASE} />);
  if (action) await userEvent.click(screen.getByRole('radio', { name: new RegExp(action) }));
};

// The classic values are the `placeholder=` of src/components (LifecycleRuleFields, ReplicationRuleFields, BackendsPanel, ...).
const SCREENS: Screen[] = [
  {
    page: 'Settings > Replication > Add Rule',
    open: () => void renderWithQuery(<ReplicationRuleDialog edit={null} reread={noop} rules={[]} ctx={ctx} save={noop} {...BASE} />),
    fields: [
      ['Bucket', 0, 'prod-artifacts'],
      ['Prefix', 0, 'builds/releases/'],
      ['Bucket', 1, 'backup-artifacts'],
      ['Prefix', 1, 'mirror/releases/'],
      ['Include', 0, '*.zip'],
      ['Exclude', 0, '*.tmp'],
      ['Interval', 0, '24h'],
      ['Batch Size', 0, '100'],
    ],
  },
  {
    page: 'Settings > Lifecycle > Add Rule (delete by age)',
    open: lifecycle(),
    fields: [
      ['Bucket', 0, 'prod-artifacts'],
      ['Prefix', 0, 'builds/releases/'],
      ['Older Than', 0, '30d'],
      ['Include', 0, '*.zip'],
      ['Exclude', 0, '*.tmp'],
      ['Batch Size', 0, '100'],
    ],
  },
  {
    page: 'Settings > Lifecycle > Add Rule (copy or move)',
    open: lifecycle('Copy or move'),
    fields: [
      ['Bucket', 1, 'archive-artifacts'],
      ['Prefix', 1, 'archive/releases/'],
    ],
  },
  {
    page: 'Settings > Lifecycle > Add Rule (keep the newest)',
    open: lifecycle('Keep the newest'),
    fields: [
      ['Ignore Smaller Than (Bytes)', 0, '0'],
      ['Ignore Younger Than', 0, '1h'],
      ['Protect Younger Than', 0, '7d'],
    ],
  },
  {
    page: 'Settings > Replication > Check Every',
    open: () => void renderWithQuery(<TickDialog kind="replication" value="30s" save={noop} {...BASE} />),
    fields: [['Interval', 0, '30s']],
  },
  {
    page: 'Settings > Lifecycle > Check Every',
    open: () => void renderWithQuery(<TickDialog kind="lifecycle" value="1h" save={noop} {...BASE} />),
    fields: [['Interval', 0, '1h']],
  },
  {
    page: 'Settings > Backends > Add Backend (S3)',
    open: async () => {
      renderWithQuery(<AddBackendDialog existing={[]} currentDefault={undefined} onCancel={noop} onAdded={noop} onSessionExpired={noop} />);
      await userEvent.click(screen.getByRole('radio', { name: /S3-compatible/ }));
    },
    fields: [
      ['Name', 0, 'hetzner'],
      ['Region', 0, 'us-east-1'],
      ['Access Key ID', 0, 'AKIAIOSFODNN7EXAMPLE'],
    ],
  },
  {
    page: 'Settings > Users > New User (existing keys)',
    open: async () => {
      render(<NewUserDialog users={[]} groups={[]} presets={[]} create={vi.fn()} {...BASE} />);
      await userEvent.click(screen.getByRole('radio', { name: /Enter existing keys/ }));
    },
    fields: [
      ['Name', 0, 'ci-bot'],
      ['Access Key ID', 0, 'AKCIUPLOADER01'],
    ],
  },
  {
    page: 'Settings > Groups > New Group',
    open: () => void renderWithQuery(<NewGroupDialog groups={[]} create={vi.fn()} {...BASE} />),
    fields: [
      ['Name', 0, 'developers'],
      ['Description', 0, 'Build and release team'],
    ],
  },
  {
    page: 'Settings > External Authentication > Add Provider',
    open: () => void renderWithQuery(<ProviderDialog edit={null} callbackUrl="https://dgp.example/cb" save={vi.fn()} reread={vi.fn()} {...BASE} />),
    fields: [
      ['Issuer URL', 0, 'https://accounts.google.com'],
      ['Client ID', 0, '123456.apps.googleusercontent.com'],
    ],
  },
  {
    page: 'Settings > Credentials & Mode > Bootstrap Credentials',
    open: () => void renderWithQuery(<BootstrapCredentialsDialog s3={{ pair: null, authMode: 'iam', iamUsers: [] } as never} onDone={noop} {...BASE} />),
    fields: [['Access Key ID', 0, 'AKIAIOSFODNN7EXAMPLE']],
  },
  {
    page: 'Settings > Buckets > New Bucket',
    open: () => void renderWithQuery(<NewBucketDialog existing={[]} backends={[]} defaultBackend={null} create={vi.fn()} {...BASE} />),
    fields: [['Name', 0, 'my-bucket']],
  },
  {
    page: 'Objects > New Folder',
    open: () => void render(<NewFolderDialog bucket="b" prefix="" folders={[]} onClose={noop} onCreated={noop} onFailure={() => false} />),
    fields: [['Name', 0, 'my-folder']],
  },
];

describe.each(SCREENS)('$page', ({ open, fields }) => {
  test.each(fields)('%s (#%i) shows the example %s while it is empty', async (name, at, example) => {
    await open();
    expect(placeholderOf(name, at)).toBe(example);
  });
});

describe('the kit row', () => {
  test('an example sits in the field body, under a title that stays visible', () => {
    render(<EntryRow label="Bucket" value="" onChange={noop} placeholder="prod-artifacts" />);
    const input = screen.getByRole('textbox', { name: 'Bucket' });
    expect(input).toHaveAttribute('placeholder', 'prod-artifacts');
    const row = input.closest('.kit-erow');
    expect(within(row as HTMLElement).getByText('Bucket', { selector: 'label' })).toBeVisible();
  });

  test('a text area row takes the example too', () => {
    render(<TextAreaRow label="Include" value="" onChange={noop} placeholder="*.zip" />);
    expect(screen.getByRole('textbox', { name: 'Include' })).toHaveAttribute('placeholder', '*.zip');
  });

  test('suggestions make a native picker: a datalist the field points at', () => {
    render(<EntryRow label="Bucket" value="" onChange={noop} suggestions={['releases', 'db-archive']} />);
    const input = screen.getByRole('combobox', { name: 'Bucket' });
    const list = document.getElementById(input.getAttribute('list') ?? '');
    expect(list?.tagName).toBe('DATALIST');
    expect([...(list?.querySelectorAll('option') ?? [])].map((o) => o.getAttribute('value'))).toEqual(['releases', 'db-archive']);
  });
});

describe('the bucket picker of a rule', () => {
  const pick = (el: ReactElement) => renderWithQuery(el);
  test.each([
    ['replication', <ReplicationRuleDialog key="r" edit={null} reread={noop} rules={[]} ctx={{ ...ctx, buckets: ['releases', 'db-archive'] }} save={noop} {...BASE} />, 2],
    ['lifecycle', <LifecycleRuleDialog key="l" edit={null} reread={noop} rules={[]} ctx={{ ...ctx, buckets: ['releases', 'db-archive'] }} save={noop} {...BASE} />, 1],
  ])('%s offers the proxy buckets to every Bucket field', (_kind, dialog, count) => {
    pick(dialog);
    const fields = screen.getAllByRole('combobox', { name: 'Bucket' });
    expect(fields).toHaveLength(count);
    for (const f of fields) {
      const list = document.getElementById(f.getAttribute('list') ?? '');
      expect([...(list?.querySelectorAll('option') ?? [])].map((o) => o.getAttribute('value'))).toEqual(['releases', 'db-archive']);
    }
  });
});
