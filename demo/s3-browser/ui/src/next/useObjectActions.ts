import { getDownloadUrl } from '../s3client';
import { downloadFromUrl, getFileName } from '../utils';
import { failureToast, failureText } from './errorText';
import { downloadText, writeClipboard } from '../useCopyToClipboard';
import { useToast } from '../kit/toastContext';

/** Copy a text and say so in a toast; true when the copy worked. */
export function useCopy() {
  const toast = useToast();
  return async (text: string, done: string): Promise<boolean> => {
    try {
      await writeClipboard(text);
      toast({ title: done });
      return true;
    } catch (e) {
      toast(failureToast(failureText(e, 'The text cannot be copied')));
      return false;
    }
  };
}

/** Save a text as a file and say so with a toast. */
export function useSaveText() {
  const toast = useToast();
  return (text: string, filename: string, mimeType?: string) => downloadText(text, filename, () => toast({ title: `“${filename}” downloaded` }), mimeType);
}

/** Download an object through the browser's own downloader. */
export function useDownload() {
  const toast = useToast();
  return async (key: string, bucket: string) => {
    try {
      downloadFromUrl(await getDownloadUrl(key, bucket, getFileName(key)), getFileName(key), () => toast({ title: `The download of “${getFileName(key)}” started` }));
    } catch (e) {
      toast(failureToast(failureText(e, 'The download cannot start')));
    }
  };
}
