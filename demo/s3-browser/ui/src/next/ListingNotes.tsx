import { useMemo, useState } from 'react';
import { Link } from 'react-aria-components';
import type { ListedObject } from '../fileFormats';
import { Button } from '../kit/Button';
import { Banner } from '../kit/Shell';
import { FILES_ONLY_TIP, compressedNotice, compressedNoticeDismissed, dismissCompressedNotice, dismissFilesOnlyTip, filesOnlyTipDismissed } from '../listingNotes';
import { withNextFlag } from '../nextUi';
import { SETTINGS_HOME } from './settingsNav';

/** Compressed archives the proxy stored whole: a note over the folder, closed per folder until the page reloads. */
export function CompressedNote({ objects, location }: { objects: readonly ListedObject[]; location: string }) {
  const [, setClosed] = useState(0);
  const note = useMemo(() => compressedNotice(objects), [objects]);
  if (!note || compressedNoticeDismissed(location)) return null;
  return (
    <Banner
      info
      action={
        <>
          <Link className="kit-btn kit-btn--flat" href={withNextFlag(note.href)}>
            {note.linkLabel}
          </Link>
          <Button
            variant="flat"
            onPress={() => {
              dismissCompressedNotice(location);
              setClosed((n) => n + 1);
            }}
          >
            Dismiss{' '}
            <span className="kit-sr-only">the compressed files note</span>
          </Button>
        </>
      }
    >
      {`${note.headline} ${note.advice}`}
    </Banner>
  );
}

/** An access-key session reaches files only: a tip to sign in as an administrator, closed per user. */
export function FilesOnlyTip({ userKey }: { userKey: string }) {
  const [closed, setClosed] = useState(() => filesOnlyTipDismissed(userKey));
  if (closed) return null;
  return (
    <Banner
      info
      action={
        <>
          <Link className="kit-btn kit-btn--flat" href={SETTINGS_HOME}>
            Open Settings
          </Link>
          <Button
            variant="flat"
            onPress={() => {
              dismissFilesOnlyTip(userKey);
              setClosed(true);
            }}
          >
            Dismiss{' '}
            <span className="kit-sr-only">the tip</span>
          </Button>
        </>
      }
    >
      {`${FILES_ONLY_TIP.title}. ${FILES_ONLY_TIP.text}`}
    </Banner>
  );
}
