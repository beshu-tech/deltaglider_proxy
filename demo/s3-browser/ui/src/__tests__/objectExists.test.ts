import { beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';

const { firstKeyFrom, headObject } = vi.hoisted(() => ({ firstKeyFrom: vi.fn<(bucket: string, prefix: string) => Promise<string | null>>(), headObject: vi.fn() }));
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), firstKeyFrom, headObject }));
import { objectExists } from '../next/objectExists';

beforeEach(() => {
  firstKeyFrom.mockReset();
  headObject.mockReset();
});

test('an object exists only when the listing from its exact name starts with it', async () => {
  firstKeyFrom.mockResolvedValue('v1/app.zip');
  expect(await objectExists('v1/app.zip', 'releases', true)).toBe(true);
  expect(firstKeyFrom).toHaveBeenCalledWith('releases', 'v1/app.zip');
});

test('a longer name or an empty listing is a missing object, without a HEAD (its 404 is a console error)', async () => {
  firstKeyFrom.mockResolvedValueOnce('v1/app.zip.sig').mockResolvedValueOnce(null);
  expect(await objectExists('v1/app.zip', 'releases', true)).toBe(false);
  expect(await objectExists('v1/app.zip', 'releases', true)).toBe(false);
  expect(headObject).not.toHaveBeenCalled();
});

test('a user who may not list falls back to HEAD: 200 is there, 404 is missing', async () => {
  firstKeyFrom.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  headObject.mockResolvedValueOnce({ headers: {} });
  expect(await objectExists('a.zip', 'releases', true)).toBe(true);
  headObject.mockRejectedValueOnce(new ApiError('Not Found', 404, 'NotFound'));
  expect(await objectExists('a.zip', 'releases', true)).toBe(false);
  expect(headObject).toHaveBeenCalledWith('a.zip', 'releases');
});

test('when the listing and the HEAD are both refused, the HEAD refusal throws, as before', async () => {
  firstKeyFrom.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  headObject.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  await expect(objectExists('a.zip', 'releases', true)).rejects.toMatchObject({ status: 403 });
});

test('a failure of the listing other than a refusal throws without a HEAD', async () => {
  firstKeyFrom.mockRejectedValue(new ApiError('Boom', 500, 'InternalError'));
  await expect(objectExists('a.zip', 'releases', true)).rejects.toMatchObject({ status: 500 });
  expect(headObject).not.toHaveBeenCalled();
});

test('an account that may not list asks the object itself: its listing is empty for a name that exists', async () => {
  firstKeyFrom.mockResolvedValue(null);
  headObject.mockResolvedValueOnce({ headers: {} });
  expect(await objectExists('a.zip', 'releases', false)).toBe(true);
  expect(firstKeyFrom).not.toHaveBeenCalled();
  headObject.mockRejectedValueOnce(new ApiError('Not Found', 404, 'NotFound'));
  expect(await objectExists('b.zip', 'releases', false)).toBe(false);
  headObject.mockRejectedValueOnce(new ApiError('Forbidden', 403, 'AccessDenied'));
  await expect(objectExists('c.zip', 'releases', false)).rejects.toMatchObject({ status: 403 });
});
