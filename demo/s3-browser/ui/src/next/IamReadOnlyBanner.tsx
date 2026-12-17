import { Link } from 'react-aria-components';
import { Banner } from '../kit/Shell';
import { iamSourceNote } from '../iamSourceView';
import { fieldSentence } from './usersView';
import { settingsHref } from './settingsNav';

const SYSTEM = settingsHref({ page: 'system' });

/** Read-only strip while the YAML owns the data or the IAM mode did not load; a quiet note on where the data lives otherwise. */
export function IamReadOnlyBanner({
  subject,
  iamMode,
  loadError,
}: {
  subject: string;
  iamMode: 'gui' | 'declarative' | undefined;
  loadError: string;
}) {
  if (iamMode === 'declarative') return <Banner>{`Read-only: the YAML configuration owns ${subject}`}</Banner>;
  if (loadError) return <Banner>{`Read-only: the IAM mode did not load. ${fieldSentence(loadError)}`}</Banner>;
  return null;
}

/** A quiet note under the page title on where the data lives (GUI mode only). */
export function IamSourceNote({ iamMode, loadError, resource }: { iamMode: 'gui' | 'declarative' | undefined; loadError: string; resource: string }) {
  if (loadError) return null;
  const note = iamSourceNote(iamMode, undefined, resource);
  if (note?.kind !== 'gui') return null;
  return (
    <p className="next-caption next-iamsource" data-testid="iam-source-note">
      {note.text} <Link href={SYSTEM} className="next-iamsource__link">{note.linkLabel}</Link>.
    </p>
  );
}
