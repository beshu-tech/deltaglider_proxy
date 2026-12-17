import { getDownloadUrl } from '../s3client';
import { downloadFromUrl, getFileName } from '../utils';
import { failureText } from './errorText';
import { writeClipboard } from '../useCopyToClipboard';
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
      toast({ title: failureText(e, 'The text cannot be copied') });
      return false;
    }
  };
}

/** Download an object through the browser's own downloader. */
export function useDownload() {
  const toast = useToast();
  return async (key: string, bucket: string) => {
    try {
      downloadFromUrl(await getDownloadUrl(key, bucket, getFileName(key)), getFileName(key));
    } catch (e) {
      toast({ title: failureText(e, 'The download cannot start') });
    }
  };
}
