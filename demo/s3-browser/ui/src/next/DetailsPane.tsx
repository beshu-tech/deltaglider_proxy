import { useEffect, useId, useState } from 'react';
import { headOpened, objectExists, type ObjectHead } from '../objectExists';
import { formatBytes, getFileName, relativeTime } from '../utils';
import { failureText } from './errorText';
import { storageChip } from '../deltaSummary';
import type { AdminConfig } from '../adminApi';
import { passthroughSentence, storedWholeReason } from '../passthroughReason';
import { settingsHref } from './settingsNav';
import { isBaselineObject, summarizeObjectSavings } from '../savings';
import { learnBaseline } from '../baselineFacts';
import type { S3Object } from '../types';
import { Button, IconButton } from '../kit/Button';
import { BoxedGroup, ExpanderRow, PropertyRow, Breakable } from '../kit/BoxedList';
import { Link } from 'react-aria-components';
import { UtilityPane } from '../kit/UtilityPane';
import { NO_VALUE, type PaneMode } from '../kit/logic';
import { bytesOnDisk } from './objectsView';
import { useCopy, useDownload } from './useObjectActions';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { PreviewGroup } from './PreviewGroup';
import { formatDateTime } from '../dateTime';

function metaPairs(headers: Record<string, string>, own: boolean): [string, string][] {
  return Object.entries(headers)
    .filter(([k]) => k.startsWith('x-amz-meta-') && k.startsWith('x-amz-meta-dg-') === own)
    .map(([k, v]) => [k.replace(own ? 'x-amz-meta-dg-' : 'x-amz-meta-', ''), v]);
}


/**
 * The details of one object (`?object=`): what the proxy stored, the key and
 * the metadata. One HEAD per opened object; the listing's facts show first.
 */
export default function DetailsPane({ bucket, object, mode, onClose, canRead, canList, onShare, deleteBlock, onDelete, config }: {
  bucket: string;
  object: S3Object;
  mode: PaneMode;
  onClose: () => void;
  canRead: boolean;
  /** The account may list this name: a link to a name that is gone is then told by a listing, with no 404 in the console. */
  canList: boolean;
  /** Opens Share Link for this object. */
  onShare: () => void;
  /** Why this account may not delete this object (the row menu's rule and words); null: it may. */
  deleteBlock: string | null;
  /** The admin config, when the session has one: it says why an object is stored whole. */
  config?: Pick<AdminConfig, 'bucket_policies' | 'delta_extensions_default'>;
  /** Starts the delete with Undo (the row menu's flow). */
  onDelete: () => void;
}) {
  const [head, setHead] = useState<ObjectHead | null>(null);
  const [headError, setHeadError] = useState<string | null>(null);
  const [missing, setMissing] = useState(false);
  const copy = useCopy();
  const download = useDownload();
  const deleteWhy = useId();
  const key = object.key;

  useEffect(() => {
    const ctl = new AbortController();
    setHead(null);
    setHeadError(null);
    setMissing(false);
    // An account that cannot read the object gets only a 403 from a HEAD (a red line in the console): ask nothing.
    if (!canRead) {
      if (!object.lastModified && canList) {
        objectExists(key, bucket, true).then((there) => !ctl.signal.aborted && !there && setMissing(true), () => undefined);
      }
      return () => ctl.abort();
    }
    headOpened(object, bucket, canList, ctl.signal)
      .then((h) => {
        if (ctl.signal.aborted) return;
        if (h) setHead(h);
        else setMissing(true);
      })
      .catch((e: unknown) => {
        if (ctl.signal.aborted) return;
        setHeadError(failureText(e, 'The details cannot be read.'));
      });
    return () => ctl.abort();
    // One look per opened object: the pane is keyed by the object, so a new row of the same key is no new look.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, bucket]);

  const headers = head?.headers ?? {};
  const storageType = head?.storageType ?? object.storageType;
  const baseline = storageType === 'delta' && (head ? isBaselineObject(headers) : Boolean(object.isBaseline));
  // The list reads the same word for this object (its listing may not carry the fact).
  useEffect(() => {
    if (head && baseline) learnBaseline(bucket, key);
  }, [head, baseline, bucket, key]);
  // A name opened from the URL has no listing row (no modified time): until a HEAD answers, its size is unknown, not 0.
  const sizeKnown = head !== null || Boolean(object.lastModified);
  const headFailed = !canRead || (head === null && headError !== null);
  const original = headers['x-amz-meta-dg-file-size'] ? Number(headers['x-amz-meta-dg-file-size']) : object.size;
  const stored = head?.storedSize ?? object.storedSize;
  const onDisk = sizeKnown ? bytesOnDisk(storageType, original, stored, baseline) : null;
  const chip = storageChip(storageType, baseline);
  const savings = summarizeObjectSavings(original, onDisk);
  const userMeta = metaPairs(headers, false);
  const ownMeta = metaPairs(headers, true);
  const whole = storedWholeReason(storageType, key, config, bucket);
  const modified = object.lastModified || headers['last-modified'] || '';
  const name = getFileName(key);

  if (missing) {
    return (
      <UtilityPane title={<Breakable text={name} />} mode={mode} onClose={onClose} closeLabel="Close Details">
        <div role="status">
          <Placeholder icon="warning" title="Object Not Found" description="This object does not exist. It may have been deleted or moved." />
        </div>
      </UtilityPane>
    );
  }

  return (
    <UtilityPane title={<Breakable text={name} />} mode={mode} onClose={onClose} closeLabel="Close Details">
      <div className="next-pane-actions">
        <Button variant="suggested" isDisabled={!canRead} onPress={() => void download(key, bucket)}>
          Download
        </Button>
        <Button isDisabled={!canRead} onPress={onShare}>
          Share…
        </Button>
      </div>
      {!canRead && <p className="next-pane-note">This account cannot read the object</p>}
      {canRead && <PreviewGroup bucket={bucket} object={object} />}

      <BoxedGroup
        title="Storage"
        caption={
          baseline ? 'Later versions in this folder are stored as deltas against this file' : storageType === 'delta' ? 'Stored as a delta against this folder’s baseline' : whole ? (
            <>
              {passthroughSentence(whole)}
              {config && whole.kind !== 'unknown' && (
                <>
                  {' '}
                  <Link href={settingsHref({ page: 'bucket', name: bucket })}>Bucket settings</Link>
                </>
              )}
            </>
          ) : undefined
        }
      >
        <PropertyRow label="Stored As" value={chip.label} />
        <PropertyRow label="Size" value={sizeKnown ? formatBytes(original) : NO_VALUE} />
        <PropertyRow
          label="On Disk"
          value={onDisk == null ? NO_VALUE : savings.empty || baseline || savings.savedBytes === 0 ? formatBytes(onDisk) : `${formatBytes(onDisk)} · ${savings.pct.toFixed(1)}% saved`}
        />
      </BoxedGroup>

      <BoxedGroup title="Object">
        <PropertyRow
          label="Path"
          below={<Breakable text={key} />}
          mono
          action={<IconButton label="Copy Path" icon="copy" onPress={() => void copy(key, 'Path copied')} />}
        />
        <PropertyRow label="Modified" below={modified ? relativeTime(modified) : undefined} value={modified ? formatDateTime(modified) : NO_VALUE} />
        <PropertyRow label="Content Type" below={headers['content-type'] ?? (head || headFailed ? NO_VALUE : '…')} mono />
        <PropertyRow label="Tags" value="Not supported" />
      </BoxedGroup>

      {/* An account that cannot read the object gets its reason once, under the buttons. */}
      <BoxedGroup title="Metadata" caption={canRead ? headError ?? undefined : undefined}>
        {headFailed ? (
          <>
            <PropertyRow label="Custom Metadata" value={NO_VALUE} />
            <PropertyRow label="DeltaGlider Metadata" value={NO_VALUE} />
          </>
        ) : head === null ? (
          <LoadingState label="Reading metadata" />
        ) : (
          <>
            {userMeta.length === 0 ? (
              <PropertyRow label="Custom Metadata" value="None" />
            ) : (
              userMeta.map(([k, v]) => <PropertyRow key={k} label={k} below={v} mono />)
            )}
            <ExpanderRow title="DeltaGlider Metadata" value={String(ownMeta.length)}>
              {ownMeta.map(([k, v]) => (
                <PropertyRow key={k} label={`dg-${k}`} below={<Breakable text={v} />} mono />
              ))}
            </ExpanderRow>
          </>
        )}
      </BoxedGroup>

      <div className="next-pane-actions">
        <Button variant="destructive" isDisabled={deleteBlock !== null} aria-describedby={deleteBlock ? deleteWhy : undefined} onPress={onDelete}>
          Delete
        </Button>
      </div>
      {deleteBlock && <p id={deleteWhy} className="next-pane-note">{deleteBlock}</p>}
    </UtilityPane>
  );
}
