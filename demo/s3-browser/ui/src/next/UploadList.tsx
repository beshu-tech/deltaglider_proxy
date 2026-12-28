import { BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { uploadDisplayPath } from '../uploadTelemetry';
import type { UploadQueueItem } from '../useUploadQueue';
import { awaitsAnswer, RUNNING_STATUSES, uploadCanRetry, uploadRowStatus, uploadsSummary } from './uploadsView';
import type { NextUploads } from './useNextUploads';

function UploadRow({ item, uploads, onRetry }: { item: UploadQueueItem; uploads: NextUploads; onRetry: (id: string) => void }) {
  const path = uploadDisplayPath(item.key, item.destination);
  const waiting = awaitsAnswer(item, uploads.awaiting);
  const running = RUNNING_STATUSES.has(item.status);
  return (
    <PropertyRow
      label={path}
      below={uploadRowStatus(item, uploads.awaiting)}
      value={item.status === 'uploading' ? <progress className="next-upload-bar" value={item.percent} max={100} aria-label={`${path} progress`} /> : undefined}
      action={
        <span className="next-upload-actions">
          {running && <Button aria-label={`Cancel ${path}`} onPress={() => uploads.cancelUpload(item.id)}>Cancel</Button>}
          {!running && !waiting && uploadCanRetry(item) && <Button aria-label={`Retry ${path}`} onPress={() => onRetry(item.id)}>Retry</Button>}
          {!running && !waiting && <Button aria-label={`Remove ${path}`} onPress={() => uploads.removeUpload(item.id)}>Remove</Button>}
        </span>
      }
    />
  );
}

/** The uploads of this visit: a row per file with its state, Cancel, Retry and Remove. */
export function UploadList({ uploads, onRetry }: { uploads: NextUploads; onRetry: (id: string) => void }) {
  const { queue, refused, skipped, awaiting } = uploads;
  if (queue.length === 0 && refused.length === 0 && skipped.length === 0) return null;
  const settled = refused.length > 0 || skipped.length > 0 || queue.some((i) => !RUNNING_STATUSES.has(i.status) && !awaitsAnswer(i, awaiting));
  return (
    <div className="next-uploads">
      <BoxedGroup title="Uploads" level={2} caption={<span role="status">{uploadsSummary(queue, refused.filter((r) => !r.emptyFolder).length, skipped.length, uploads.awaiting, refused.filter((r) => r.emptyFolder).length)}</span>}>
        {refused.map((r) => (
          <PropertyRow
            key={r.id}
            label={r.path}
            below={r.reason}
            action={<Button aria-label={`Remove ${r.path}`} onPress={() => uploads.removeRefused(r.id)}>Remove</Button>}
          />
        ))}
        {skipped.map((r) => (
          <PropertyRow
            key={r.id}
            label={r.path}
            below={r.reason}
            action={<Button aria-label={`Remove ${r.path}`} onPress={() => uploads.removeSkipped(r.id)}>Remove</Button>}
          />
        ))}
        {queue.map((item) => <UploadRow key={item.id} item={item} uploads={uploads} onRetry={onRetry} />)}
      </BoxedGroup>
      {settled && (
        <div className="next-uploads__end">
          <Button onPress={uploads.clearFinished}>Clear Finished</Button>
        </div>
      )}
    </div>
  );
}
