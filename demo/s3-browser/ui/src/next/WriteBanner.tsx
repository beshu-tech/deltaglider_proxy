import { Button, IconButton } from '../kit/Button';
import { Banner } from '../kit/Shell';
import type { PageWrites } from './useSettingWrite';

/** The page's lasting write states: an edit that waits after a change elsewhere, and the server's answer (restart, file, warnings). */
export function WriteBanner({ page }: { page: Pick<PageWrites, 'notes' | 'conflict' | 'dismissNotes'> }) {
  const { conflict, notes } = page;
  return (
    <>
      {conflict && (
        <Banner
          action={
            <span className="next-banner-actions">
              <Button onPress={conflict.discard}>Discard</Button>
              <Button onPress={conflict.reapply} isPending={conflict.busy}>Reload and Apply</Button>
            </span>
          }
        >
          {conflict.text}
        </Banner>
      )}
      {notes.length > 0 && (
        <Banner action={<IconButton label="Dismiss" icon="close" onPress={page.dismissNotes} />}>
          {notes.length === 1 ? notes[0] : (
            <ul className="next-banner-list">
              {notes.map((n) => <li key={n}>{n}</li>)}
            </ul>
          )}
        </Banner>
      )}
    </>
  );
}
