import { getDownloadUrl } from '../s3client';
import { downloadFromUrl, getFileName } from '../utils';
import { plainError } from '../plainError';
import { writeClipboard } from '../useCopyToClipboard';
import { useToast } from '../kit/toastContext';

/** Copy a text and say so in a toast. */
export function useCopy() {
  const toast = useToast();
  return async (text: string, done: string) => {
    try {
      await writeClipboard(text);
      toast({ title: done });
    } catch (e) {
      toast({ title: plainError(e, 'The text cannot be copied').text });
    }
  };
}

/** Download an object through the browser's own downloader. */
export function useDownload() {
  const toast = useToast();
  return async (key: string) => {
    try {
      downloadFromUrl(await getDownloadUrl(key, getFileName(key)), getFileName(key));
    } catch (e) {
      toast({ title: plainError(e, 'The download cannot start').text });
    }
  };
}
