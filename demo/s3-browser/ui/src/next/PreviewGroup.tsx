import { useEffect, useState } from 'react';
import { showText } from '../displayText';
import { ActionRow, BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { LoadingState } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { downloadObject, getPresignedUrl } from '../s3client';
import type { S3Object } from '../types';
import { getFileName } from '../utils';
import { failureText } from './errorText';
import { PREVIEW_LINK_SECONDS, previewPlan, previewText } from './preview';

type Shown =
  | { phase: 'idle' }
  | { phase: 'loading' }
  | { phase: 'text'; text: string }
  | { phase: 'image'; url: string }
  | { phase: 'unreadable' }
  | { phase: 'error'; message: string };

/**
 * The preview of one object in the details pane, loaded on request (an image
 * through a short-lived link). User content shows only as React text or an <img>.
 */
export function PreviewGroup({ bucket, object }: { bucket: string; object: S3Object }) {
  const plan = previewPlan(object.key, object.size);
  const name = showText(getFileName(object.key));
  const [shown, setShown] = useState<Shown>({ phase: 'idle' });
  // Bumped by Show Preview and Retry: each bump loads once.
  const [attempt, setAttempt] = useState(0);
  const json = plan.kind === 'text' && plan.json;
  const image = plan.kind === 'image';

  useEffect(() => {
    if (attempt === 0) return;
    const ctl = new AbortController();
    setShown({ phase: 'loading' });
    void (async () => {
      try {
        if (image) {
          const url = await getPresignedUrl(object.key, bucket, PREVIEW_LINK_SECONDS);
          if (!ctl.signal.aborted) setShown({ phase: 'image', url });
          return;
        }
        const raw = await (await downloadObject(object.key, bucket, ctl.signal)).text();
        if (!ctl.signal.aborted) setShown({ phase: 'text', text: previewText(raw, json) });
      } catch (e) {
        if (!ctl.signal.aborted) setShown({ phase: 'error', message: failureText(e, 'The preview cannot be loaded') });
      }
    })();
    // Another object, or a closed pane: the request in flight stops.
    return () => ctl.abort();
  }, [attempt, bucket, object.key, image, json]);

  if (plan.kind === 'none')
    return plan.text ? (
      <BoxedGroup title="Preview">
        <PropertyRow label="No Preview for This File" below={plan.text} />
      </BoxedGroup>
    ) : null;
  if (plan.kind === 'too-large')
    return (
      <BoxedGroup title="Preview">
        <PropertyRow label="Too Large to Preview" below={plan.text} />
      </BoxedGroup>
    );
  const load = () => setAttempt((n) => n + 1);
  return (
    <BoxedGroup title="Preview" caption={shown.phase === 'error' ? <StatusText tone="bad">{shown.message}</StatusText> : undefined}>
      {shown.phase === 'idle' && <ActionRow label="Show Preview" icon="eye" onPress={load} />}
      {shown.phase === 'loading' && <LoadingState label="Loading the preview" />}
      {shown.phase === 'error' && <ActionRow label="Retry" onPress={load} />}
      {shown.phase === 'text' && (
        <pre className="next-preview-text kit-mono" tabIndex={0} role="region" aria-label={`Contents of ${name}`}>
          {shown.text}
        </pre>
      )}
      {shown.phase === 'image' && (
        <div className="next-preview-image">
          <img src={shown.url} alt={name} onError={() => setShown({ phase: 'unreadable' })} />
        </div>
      )}
      {shown.phase === 'unreadable' && <PropertyRow label="Cannot Show This Image" below="The browser cannot read it as an image. Download the file to see it" />}
    </BoxedGroup>
  );
}
