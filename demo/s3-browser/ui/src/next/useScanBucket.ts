import { useMutation } from '@tanstack/react-query';
import { startBucketScan } from '../adminApi/bucketScan';
import { isSessionExpired } from '../errorHandling';
import { useToast } from '../kit/toastContext';
import { useInvalidateUsage } from '../queries/bucketScans';
import { failureToast, failureText } from './errorText';

/** Start (or join) the scan of a whole bucket; the usage read then shows it running. */
export function useScanBucket(onSessionExpired: () => void) {
  const toast = useToast();
  const invalidate = useInvalidateUsage();
  return useMutation({
    mutationFn: (bucket: string) => startBucketScan(bucket),
    onError: (e) => {
      if (isSessionExpired(e)) onSessionExpired();
      else toast(failureToast(failureText(e, 'The scan did not start')));
    },
    onSettled: invalidate,
  });
}
