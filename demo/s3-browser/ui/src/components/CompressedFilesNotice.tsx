import { useMemo, useState } from 'react';
import { CloseOutlined, FileZipOutlined } from '@ant-design/icons';
import type { ListedObject } from '../fileFormats';
import { compressedNotice, compressedNoticeDismissed, dismissCompressedNotice } from '../listingNotes';
import { useNavigation } from '../NavigationContext';
import { cssVar, noticeBand } from '../themeVars';
import { SPACE, TYPE } from './shared-styles';
import IconButton from './IconButton';

interface Props {
  /** The listed objects of the folder on screen, with their storage type when listed. */
  objects: readonly ListedObject[];
  /** Bucket + prefix: a dismissal holds for this folder until the page reloads. */
  location: string;
}

/**
 * A quiet band over a folder whose compressed archives or packages the proxy
 * stored whole: plain gzip, xz, zstd and the like, whose deltas are too large.
 */
export default function CompressedFilesNotice({ objects, location }: Props) {
  const { navigate } = useNavigation();
  const [, setClosed] = useState(0);
  const note = useMemo(() => compressedNotice(objects), [objects]);
  if (!note || compressedNoticeDismissed(location)) return null;
  const href = note.href;
  return (
    <div
      role="note"
      aria-label="Compressed files in this folder"
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: SPACE.xs,
        padding: `${SPACE.xxs}px ${SPACE.md}px`,
        fontSize: TYPE.sm,
        color: cssVar('TEXT_SECONDARY'),
        ...noticeBand('ACCENT_AMBER'),
      }}
    >
      <FileZipOutlined aria-hidden style={{ color: cssVar('ACCENT_AMBER') }} />
      <span style={{ flex: 1, minWidth: 0 }}>
        <strong>
          {note.headline}
        </strong>{' '}
        {note.advice}{' '}
        <a
          href={href}
          onClick={(e) => {
            if (href.startsWith('/')) {
              e.preventDefault();
              navigate(href);
            }
          }}
        >
          {note.linkLabel}
        </a>
      </span>
      <IconButton
        type="text"
        size="small"
        icon={<CloseOutlined />}
        label="Dismiss the compressed files notice"
        onClick={() => {
          dismissCompressedNotice(location);
          setClosed((n) => n + 1);
        }}
      />
    </div>
  );
}
