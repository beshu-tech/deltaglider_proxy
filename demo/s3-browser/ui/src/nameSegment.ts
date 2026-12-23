// The checks of one name (a folder, an object) that the storage refuses after the request: one place for both dialogs. Pure.

/** The most bytes of one name between two slashes: the storage refuses a longer one. */
export const MAX_NAME_BYTES = 255;

/** Why the storage would refuse `name` as one name, or null. `noun`: "A folder name" or "A name". */
export function nameSegmentError(name: string, noun: string): string | null {
  if (name.includes('\\')) return `${noun} cannot hold “\\”`;
  if (new TextEncoder().encode(name).length > MAX_NAME_BYTES) return `${noun} holds ${MAX_NAME_BYTES} bytes at most`;
  return null;
}
