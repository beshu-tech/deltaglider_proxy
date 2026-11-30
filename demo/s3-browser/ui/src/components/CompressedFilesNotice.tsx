import { useMemo, useState } from 'react';
import { Button } from 'antd';
import { CloseOutlined, FileZipOutlined } from '@ant-design/icons';
import { COMPRESSED_NOTICE_MIN_FILES, FILE_FORMATS_DOC_URL, summarizeCompressed } from '../fileFormats';
import { docsUrlToInAppHref } from '../linkifyDocUrl';
import { useNavigation } from '../NavigationContext';
import { cssVar, noticeBand } from '../themeVars';
import { SPACE, TYPE } from './shared-styles';

interface Props {
  /** The listed object keys of the folder on screen. */
  keys: readonly string[];
  /** Bucket + prefix: a dismissal holds for this folder until the page reloads. */
  location: string;
}

// Folders whose notice the user closed in this page load.
const dismissedFolders = new Set<string>();

/**
 * A quiet band over a folder that holds compressed archives or packages:
 * the proxy stores them whole, so they gain nothing from delta compression.
 */
export default function CompressedFilesNotice({ keys, location }: Props) {
  const { navigate } = useNavigation();
  const [, setClosed] = useState(0);
  const { count, extensions } = useMemo(() => summarizeCompressed(keys), [keys]);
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
          {count} files here are already compressed ({shown}).
        </strong>{' '}
        Delta compression cannot make them smaller, so the proxy stores them whole. Upload them uncompressed (for
        example <code>.tar</code> instead of <code>.tar.gz</code>) to store only what changes between versions.{' '}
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
