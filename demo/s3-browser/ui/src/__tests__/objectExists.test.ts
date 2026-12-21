import { beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';

const { firstKeyFrom, headObject } = vi.hoisted(() => ({ firstKeyFrom: vi.fn<(bucket: string, prefix: string) => Promise<string | null>>(), headObject: vi.fn() }));
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), firstKeyFrom, headObject }));
import { nameState, objectExists } from '../objectExists';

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

test.each([
  ['a listing that finds it', true, 'taken'],
  ['a listing that does not', true, 'free'],
])('nameState: %s', async (_c, list, want) => {
  firstKeyFrom.mockResolvedValue(want === 'taken' ? 'a.zip' : null);
  expect(await nameState('a.zip', 'releases', list, true)).toBe(want);
});

test('nameState: a refused HEAD is unknown, not denied (an account that may only write cannot look)', async () => {
  headObject.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  expect(await nameState('a.zip', 'releases', false, true)).toBe('unknown');
  firstKeyFrom.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  expect(await nameState('a.zip', 'releases', true, true)).toBe('unknown');
});

test('nameState: any other failure still throws', async () => {
  headObject.mockRejectedValue(new ApiError('Boom', 500, 'InternalError'));
  await expect(nameState('a.zip', 'releases', false, true)).rejects.toMatchObject({ status: 500 });
});

// R7-8: an account that may neither list nor read the name asks nothing; the HEAD is a sure 403 (a red line in the console).
test('nameState: an account that may neither list nor read sends no request', async () => {
  headObject.mockClear();
  firstKeyFrom.mockClear();
  expect(await nameState('a.zip', 'releases', false, false)).toBe('unknown');
  expect(headObject).not.toHaveBeenCalled();
  expect(firstKeyFrom).not.toHaveBeenCalled();
});
