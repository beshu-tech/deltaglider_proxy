import { Banner } from '../kit/Shell';
import { fieldSentence } from './usersView';

/** Users and groups are read-only while the YAML owns them, or while the IAM mode did not load. */
export function IamReadOnlyBanner({ subject, declarative, loadError }: { subject: 'users' | 'groups'; declarative: boolean; loadError: string }) {
  if (declarative) return <Banner>{`Read-only: the YAML configuration owns ${subject}`}</Banner>;
  if (loadError) return <Banner>{`Read-only: the IAM mode did not load. ${fieldSentence(loadError)}`}</Banner>;
  return null;
}
