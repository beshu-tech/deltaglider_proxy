/** R3-08 and UX hunt r5 #12: a link to an object that is not there says so, offers no Download, Share or Delete, and sends no HEAD that the console logs as a 404. */
import { render, screen } from '@testing-library/react';
import { beforeEach, expect, test, vi } from 'vitest';
import DetailsPane from '../next/DetailsPane';
import InspectorPanel from '../components/InspectorPanel';
import { ApiError } from '../errorHandling';
import { mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import type { S3Object } from '../types';

const { headObject, firstKeyFrom } = vi.hoisted(() => ({
  headObject: vi.fn(),
  firstKeyFrom: vi.fn<(bucket: string, prefix: string) => Promise<string | null>>(),
}));
vi.mock('../s3client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../s3client')>()),
  getBucket: () => 'debug',
  headObject,
  firstKeyFrom,
}));

beforeEach(() => {
  headObject.mockReset();
  firstKeyFrom.mockReset();
  headObject.mockRejectedValue(new ApiError('Not found', 404, 'NotFound'));
  firstKeyFrom.mockResolvedValue(null);
  mockFetch();
});

/** What a deep link makes: no listing row, so no modified time. */
const STUB = { key: 'docs/gone.log', size: 0, lastModified: '', headers: {} } as S3Object;
/** A row of the listing. */
const LISTED = { ...STUB, size: 3, lastModified: '2026-12-01T10:00:00.000Z' } as S3Object;

const pane = (object: S3Object, canList = true) => render(<DetailsPane bucket="releases" object={object} mode="beside" onClose={vi.fn()} canRead canList={canList} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
const classicPanel = (object: S3Object, canList: boolean | null) => <InspectorPanel object={object} bucket="debug" onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} canDelete canList={canList} />;
const classic = (object: S3Object, canList: boolean | null = true) => renderWithQuery(classicPanel(object, canList));

test('the new pane says "Object Not Found" and has no Download, Share or Delete', async () => {
  pane(STUB);
  expect(await screen.findByRole('heading', { name: 'Object Not Found' })).toBeInTheDocument();
  expect(screen.getByRole('status')).toHaveTextContent('This object does not exist');
  expect(screen.queryByRole('button', { name: /Download/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Share/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Delete/ })).toBeNull();
});

test('the classic panel says "Object not found" and has no Download, Share or Delete', async () => {
  classic(STUB);
  expect(await screen.findByText('Object not found')).toBeInTheDocument();
  expect(screen.getByRole('status')).toHaveTextContent('This object does not exist');
  expect(screen.queryByRole('button', { name: /Download/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Share/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Delete object/ })).toBeNull();
});

test.each([
  ['the new pane', pane],
  ['the classic panel', classic],
])('%s: a linked name that the listing does not hold is missing with no HEAD (its 404 is a console error)', async (_name, show) => {
  show(STUB);
  await screen.findByText(/This object does not exist/);
  expect(firstKeyFrom).toHaveBeenCalledWith(expect.any(String), 'docs/gone.log');
  expect(headObject).not.toHaveBeenCalled();
});

test.each([
  ['the new pane', pane],
  ['the classic panel', classic],
])('%s: an account that may not list asks the object itself, because its listing proves nothing', async (_name, show) => {
  show(STUB, false);
  await screen.findByText(/This object does not exist/);
  expect(firstKeyFrom).not.toHaveBeenCalled();
  expect(headObject).toHaveBeenCalledTimes(1);
});

test.each([
  ['the new pane', pane],
  ['the classic panel', classic],
])('%s: a linked name that the listing holds is read with one HEAD', async (_name, show) => {
  firstKeyFrom.mockResolvedValue('docs/gone.log');
  headObject.mockResolvedValue({ headers: { 'content-type': 'text/plain' } });
  show(STUB);
  await vi.waitFor(() => expect(headObject).toHaveBeenCalledTimes(1));
  expect(screen.queryByText(/This object does not exist/)).toBeNull();
});

test.each([
  ['the new pane', pane],
  ['the classic panel', classic],
])('%s: a row of the listing is read with one HEAD and no extra listing', async (_name, show) => {
  headObject.mockResolvedValue({ headers: {} });
  show(LISTED);
  await vi.waitFor(() => expect(headObject).toHaveBeenCalledTimes(1));
  expect(firstKeyFrom).not.toHaveBeenCalled();
});

test('a row that is gone by the time of the HEAD still says so (a delete from another tab)', async () => {
  pane(LISTED);
  expect(await screen.findByRole('heading', { name: 'Object Not Found' })).toBeInTheDocument();
});

test('the classic panel waits until it knows whether the account may list, then looks once without a HEAD', async () => {
  const view = classic(STUB, null);
  await new Promise((r) => setTimeout(r, 50));
  expect(firstKeyFrom).not.toHaveBeenCalled();
  expect(headObject).not.toHaveBeenCalled();
  view.rerender(classicPanel(STUB, true));
  await screen.findByText(/This object does not exist/);
  expect(firstKeyFrom).toHaveBeenCalledTimes(1);
  expect(headObject).not.toHaveBeenCalled();
});
