import { useMemo, useState } from 'react';
import { Button } from 'antd';
import { CloseOutlined, FileZipOutlined } from '@ant-design/icons';
import { COMPRESSED_NOTICE_MIN_FILES, FILE_FORMATS_DOC_URL, type ListedObject, summarizeCompressed } from '../fileFormats';
import { registerIdentityCache } from '../identityCaches';
import { docsUrlToInAppHref } from '../linkifyDocUrl';
import { useNavigation } from '../NavigationContext';
import { cssVar, noticeBand } from '../themeVars';
import { SPACE, TYPE } from './shared-styles';

interface Props {
  /** The listed objects of the folder on screen, with their storage type when listed. */
  objects: readonly ListedObject[];
  /** Bucket + prefix: a dismissal holds for this folder until the page reloads. */
  location: string;
}

// Folders whose notice the user closed in this page load; another user of the tab starts empty.
const dismissedFolders = new Set<string>();
registerIdentityCache(() => dismissedFolders.clear());

/**
 * A quiet band over a folder whose compressed archives or packages the proxy
 * stored whole: plain gzip, xz, zstd and the like, whose deltas are too large.
 */
export default function CompressedFilesNotice({ objects, location }: Props) {
  const { navigate } = useNavigation();
  const [, setClosed] = useState(0);
  const { count, extensions } = useMemo(() => summarizeCompressed(objects), [objects]);
  if (count < COMPRESSED_NOTICE_MIN_FILES || dismissedFolders.has(location)) return null;
  const href = docsUrlToInAppHref(FILE_FORMATS_DOC_URL) ?? FILE_FORMATS_DOC_URL;
  const shown = extensions.slice(0, 3).map((e) => `.${e}`).join(', ') + (extensions.length > 3 ? ', …' : '');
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
          {count} compressed files here are stored whole ({shown}).
        </strong>{' '}
        A small change inside a plain gzip, xz or zstd file changes every byte after it, so its delta is as large as
        the file. Compress with <code>gzip --rsyncable</code> or use ZIP to store only what changes.{' '}
        <a
          href={href}
          onClick={(e) => {
            if (href.startsWith('/')) {
              e.preventDefault();
              navigate(href);
            }
          }}
        >
          Which formats work well
        </a>
      </span>
      <Button
        type="text"
        size="small"
        icon={<CloseOutlined />}
        aria-label="Dismiss the compressed files notice"
        onClick={() => {
          dismissedFolders.add(location);
          setClosed((n) => n + 1);
        }}
      />
    </div>
  );
}
