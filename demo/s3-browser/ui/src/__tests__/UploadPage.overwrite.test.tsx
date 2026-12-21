/**
 * S11-1: the classic Upload page asks before an upload replaces an object, the same as the new interface:
 * an existing name asks Skip or Replace, a free name goes out with If-None-Match, and a name that the
 * account cannot look up is written with If-None-Match, where a 412 offers Replace on its row.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import { mockLayout } from '../test/layout';
import { renderWithQuery } from '../test/render';

const { uploadObject, firstKeyFrom, headObject } = vi.hoisted(() => ({
  uploadObject: vi.fn(async (..._args: unknown[]): Promise<Record<string, string>> => ({})),
  firstKeyFrom: vi.fn(async (_bucket: string, _prefix: string): Promise<string | null> => null),
  headObject: vi.fn(async (key: string): Promise<{ headers: Record<string, string> }> => {
    throw new ApiError(`Not Found ${key}`, 404, 'NotFound');
  }),
}));
vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  listCommonPrefixes: async () => [],
  uploadObject,
  firstKeyFrom,
  headObject,
}));

import UploadPage from '../components/UploadPage';

const file = (name: string) => new File(['x'], name);
const optionsOf = (key: string) => (uploadObject.mock.calls.find((c) => c[0] === key)?.[2] ?? {}) as { ifNoneMatch?: boolean };
const keys = () => uploadObject.mock.calls.map((c) => c[0]);

function show(files: File[], props: Partial<React.ComponentProps<typeof UploadPage>> = {}) {
  return renderWithQuery(
    <UploadPage prefix="docs/" initialFiles={files} canList={() => true} canRead={() => true} onBack={() => {}} onDone={() => {}} {...props} />,
  );
}
const press = async (name: RegExp | string) => userEvent.setup().click(await screen.findByRole('button', { name }));

beforeEach(() => {
  mockLayout();
  uploadObject.mockClear();
  firstKeyFrom.mockReset();
  firstKeyFrom.mockImplementation(async (_b, prefix) => (prefix === 'docs/taken.txt' ? 'docs/taken.txt' : null));
});

test('an existing name asks first; Skip Existing leaves it and sends the rest with If-None-Match', async () => {
  show([file('taken.txt'), file('new.txt')]);
  await press(/Upload 2 files to/);
  const ask = await screen.findByRole('dialog', { name: /“taken.txt” already exists here/ });
  expect(uploadObject).not.toHaveBeenCalled();
  await userEvent.setup().click(within(ask).getByRole('button', { name: 'Skip Existing' }));
  await waitFor(() => expect(keys()).toEqual(['docs/new.txt']));
  expect(optionsOf('docs/new.txt').ifNoneMatch).toBe(true);
  // The skipped file stays in the list with its reason and is never sent.
  expect(await screen.findByRole('listitem', { name: /taken.txt/ })).toHaveTextContent('Not uploaded: an object with this name already exists');
});

test('Replace Existing sends the existing name without If-None-Match', async () => {
  show([file('taken.txt'), file('new.txt')]);
  await press(/Upload 2 files to/);
  const ask = await screen.findByRole('dialog', { name: /already exists here/ });
  await userEvent.setup().click(within(ask).getByRole('button', { name: 'Replace Existing' }));
  await waitFor(() => expect(keys().sort()).toEqual(['docs/new.txt', 'docs/taken.txt']));
  expect(optionsOf('docs/taken.txt').ifNoneMatch).toBe(false);
  expect(optionsOf('docs/new.txt').ifNoneMatch).toBe(true);
});

test('Cancel sends nothing and keeps the files staged', async () => {
  show([file('taken.txt')]);
  await press(/Upload 1 file to/);
  const ask = await screen.findByRole('dialog', { name: /already exists here/ });
  await userEvent.setup().click(within(ask).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(uploadObject).not.toHaveBeenCalled();
  expect(screen.getByRole('button', { name: /Upload 1 file to/ })).toBeEnabled();
});

test('an account that may neither list nor read sends with If-None-Match and no lookup; a 412 offers Replace on the row', async () => {
  uploadObject.mockRejectedValueOnce(new ApiError('Precondition Failed', 412, 'PreconditionFailed'));
  show([file('taken.txt')], { canList: () => false, canRead: () => false });
  await press(/Upload 1 file to/);
  await waitFor(() => expect(uploadObject).toHaveBeenCalledTimes(1));
  expect(firstKeyFrom).not.toHaveBeenCalled();
  expect(headObject).not.toHaveBeenCalled();
  expect(optionsOf('docs/taken.txt').ifNoneMatch).toBe(true);
  const row = await screen.findByRole('listitem', { name: /taken.txt/ });
  expect(await within(row).findByText(/An object with this name appeared during the upload/)).toBeInTheDocument();
  expect(within(row).queryByRole('button', { name: /^Retry/ })).toBeNull();
  await userEvent.setup().click(within(row).getByRole('button', { name: /^Replace Existing/ }));
  await waitFor(() => expect(uploadObject).toHaveBeenCalledTimes(2));
  expect((uploadObject.mock.calls[1][2] as { ifNoneMatch?: boolean }).ifNoneMatch).toBe(false);
});
