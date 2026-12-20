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
  expect(await objectExists('v1/app.zip', 'releases')).toBe(true);
  expect(firstKeyFrom).toHaveBeenCalledWith('releases', 'v1/app.zip');
});

test('a longer name or an empty listing is a missing object, without a HEAD (its 404 is a console error)', async () => {
  firstKeyFrom.mockResolvedValueOnce('v1/app.zip.sig').mockResolvedValueOnce(null);
  expect(await objectExists('v1/app.zip', 'releases')).toBe(false);
  expect(await objectExists('v1/app.zip', 'releases')).toBe(false);
  expect(headObject).not.toHaveBeenCalled();
});

test('a refusal is not "missing": it throws', async () => {
  firstKeyFrom.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  await expect(objectExists('a.zip', 'releases')).rejects.toMatchObject({ status: 403 });
});
