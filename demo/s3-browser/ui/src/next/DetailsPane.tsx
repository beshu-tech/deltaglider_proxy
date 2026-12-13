import { useEffect, useState } from 'react';
import { getPresignedUrl, headObject } from '../s3client';
import { formatBytes, getFileName, relativeTime } from '../utils';
import { failureText } from './errorText';
import { storageChip } from '../deltaSummary';
import { isBaselineObject, summarizeObjectSavings } from '../savings';
import type { S3Object } from '../types';
import { Button, IconButton } from '../kit/Button';
import { MenuButton } from '../kit/Menu';
import { BoxedGroup, ExpanderRow, PropertyRow, Breakable } from '../kit/BoxedList';
import { UtilityPane } from '../kit/UtilityPane';
import { NO_VALUE, type PaneMode } from '../kit/logic';
import { bytesOnDisk } from './objectsView';
import { useToast } from '../kit/toastContext';
import { useCopy, useDownload } from './useObjectActions';
import { LoadingState } from '../kit/StatePage';

type Head = Awaited<ReturnType<typeof headObject>>;

/** Share links by how long they live (the presigned URL's expiry). */
const SHARE_LINKS = [
  { id: '1h', label: 'Copy 1-Hour Link', seconds: 3600, words: '1 hour' },
  { id: '24h', label: 'Copy 24-Hour Link', seconds: 86400, words: '24 hours' },
  { id: '7d', label: 'Copy 7-Day Link', seconds: 7 * 24 * 3600 - 1, words: '7 days' },
];

function metaPairs(headers: Record<string, string>, own: boolean): [string, string][] {
  return Object.entries(headers)
    .filter(([k]) => k.startsWith('x-amz-meta-') && k.startsWith('x-amz-meta-dg-') === own)
    .map(([k, v]) => [k.replace(own ? 'x-amz-meta-dg-' : 'x-amz-meta-', ''), v]);
}


/**
 * The details of one object (`?object=`): what the proxy stored, the key and
 * the metadata. One HEAD per opened object; the listing's facts show first.
 */
export default function DetailsPane({ object, mode, onClose, canRead }: {
  object: S3Object;
  mode: PaneMode;
  onClose: () => void;
  canRead: boolean;
}) {
  const [head, setHead] = useState<Head | null>(null);
  const [headError, setHeadError] = useState<string | null>(null);
  const copy = useCopy();
  const download = useDownload();
  const key = object.key;

  useEffect(() => {
    const ctl = new AbortController();
    setHead(null);
    setHeadError(null);
    headObject(key, undefined, ctl.signal)
      .then((h) => setHead(h))
      .catch((e: unknown) => {
        if (!ctl.signal.aborted) setHeadError(failureText(e, 'The details cannot be read.'));
      });
    return () => ctl.abort();
  }, [key]);

  const headers = head?.headers ?? {};
  const storageType = head?.storageType ?? object.storageType;
  const baseline = storageType === 'delta' && (head ? isBaselineObject(headers) : Boolean(object.isBaseline));
  const original = headers['x-amz-meta-dg-file-size'] ? Number(headers['x-amz-meta-dg-file-size']) : object.size;
  const stored = head?.storedSize ?? object.storedSize;
  const onDisk = bytesOnDisk(storageType, original, stored, baseline);
  const chip = storageChip(storageType, baseline);
  const savings = summarizeObjectSavings(original, onDisk);
  const userMeta = metaPairs(headers, false);
  const ownMeta = metaPairs(headers, true);
  const modified = object.lastModified || headers['last-modified'] || '';
  const name = getFileName(key);

  const toast = useToast();
  const share = async (seconds: number, words: string) => {
    try {
      await copy(await getPresignedUrl(key, seconds), `Link copied, it works for ${words}`);
    } catch (e) {
      toast({ title: failureText(e, 'The proxy cannot sign a link') });
    }
  };

  return (
    <UtilityPane title={<Breakable text={name} />} mode={mode} onClose={onClose} closeLabel="Close Details">
      <div className="next-pane-actions">
        <Button variant="suggested" isDisabled={!canRead} onPress={() => void download(key)}>
          Download
        </Button>
        <MenuButton
          label="Share"
          text="Share"
          icon="down"
          sections={[SHARE_LINKS.map((l) => ({ id: l.id, label: l.label, isDisabled: !canRead, onAction: () => void share(l.seconds, l.words) }))]}
        />
      </div>
      {!canRead && <p className="next-pane-note">This account cannot read the object</p>}

      <BoxedGroup
        title="Storage"
        caption={baseline ? 'Later versions in this folder are stored as deltas against this file' : undefined}
      >
        <PropertyRow label="Stored as" value={chip.label} />
        <PropertyRow label="Size" value={formatBytes(original)} />
        <PropertyRow
          label="On disk"
          value={onDisk == null ? NO_VALUE : savings.empty || baseline || savings.savedBytes === 0 ? formatBytes(onDisk) : `${formatBytes(onDisk)} · ${savings.pct.toFixed(1)}% saved`}
        />
      </BoxedGroup>

      <BoxedGroup title="Object">
        <PropertyRow
          label="Key"
          below={<Breakable text={key} />}
          mono
          action={<IconButton label="Copy Key" icon="copy" onPress={() => void copy(key, 'Key copied')} />}
        />
        <PropertyRow label="Modified" below={modified ? relativeTime(modified) : undefined} value={modified ? new Date(modified).toLocaleString() : NO_VALUE} />
        <PropertyRow label="Content type" below={headers['content-type'] ?? (head ? NO_VALUE : '…')} mono />
      </BoxedGroup>

      <BoxedGroup title="Metadata" caption={headError ?? undefined}>
        {head === null && headError === null ? (
          <LoadingState label="Reading metadata" />
        ) : (
          <>
            {userMeta.length === 0 ? (
              <PropertyRow label="Custom metadata" value="None" />
            ) : (
              userMeta.map(([k, v]) => <PropertyRow key={k} label={k} below={v} mono />)
            )}
            <ExpanderRow title="DeltaGlider metadata" value={String(ownMeta.length)}>
              {ownMeta.map(([k, v]) => (
                <PropertyRow key={k} label={`dg-${k}`} below={<Breakable text={v} />} mono />
              ))}
            </ExpanderRow>
          </>
        )}
      </BoxedGroup>
    </UtilityPane>
  );
}
