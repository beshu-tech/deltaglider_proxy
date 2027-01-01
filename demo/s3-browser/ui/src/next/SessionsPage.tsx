import { listCount } from '../utils';
import { useId, useMemo, useState } from 'react';
import { BREAKPOINT } from '../components/shared-styles';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { useAdminConfig } from '../queries/config';
import { useRevokeSession, useRevokeUserSessions, useSessions } from '../queries/sessions';
import { useUsers } from '../queries/users';
import { userNamesOf } from '../components/sessionGroups';
import { useIsNarrow } from '../useIsNarrow';
import { ActionRow, BoxedGroup, EntryRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { DataTable, type Column } from '../kit/DataTable';
import { Dialog } from '../kit/Dialog';
import { NO_VALUE } from '../kit/logic';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { useToast } from '../kit/toastContext';
import { isGone } from '../adminFailure';
import { failureToast, failureSentence } from './errorText';
import { FilterField, ListHead, LoadFailed } from './ListParts';
import { settingsHref } from './settingsNav';
import {
  identitySignOut,
  identitySignOutResult,
  parseSessionsQuery,
  phoneDetails,
  sessionSortValue,
  signOutText,
  visibleSessions,
  type SessionColumn,
  type SessionRow,
} from './sessionsView';
import TruncatedName from '../components/TruncatedName';

interface PageProps {
  search: string;
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'sessions' });

/** Settings › Sessions: who is signed in, and Sign Out for any session but this one. */
export function SessionsList({ search, navigate, onSessionExpired }: PageProps) {
  const toast = useToast();
  const sessions = useSessions();
  const users = useUsers();
  const names = useMemo(() => userNamesOf(users.data), [users.data]);
  const config = useAdminConfig();
  const revokeOne = useRevokeSession();
  const revokeIdentity = useRevokeUserSessions();
  useSessionExpiredOn(sessions.error, onSessionExpired);
  const phone = useIsNarrow(BREAKPOINT.phone);
  const { q, sort } = parseSessionsQuery(search);
  const all = useMemo(() => sessions.data ?? [], [sessions.data]);
  const rows = useMemo(() => visibleSessions(all, q, sort, sessions.dataUpdatedAt, names), [all, q, sort, sessions.dataUpdatedAt, names]);
  const [ending, setEnding] = useState<SessionRow | null>(null);
  const [identity, setIdentity] = useState('');
  const [asking, setAsking] = useState<ReturnType<typeof identitySignOut> | null>(null);
  const identityNote = useId();
  // Other instances exist only behind a sync bucket; while the config is not known, the remote sign-out stays offered.
  const multiInstance = config.data ? Boolean(config.data.config_sync_bucket) : true;

  const setQuery = (next: { q?: string; sort?: typeof sort }) =>
    navigate(withParams(LIST_HREF, { q: (next.q ?? q) || null, sort: sessionSortValue(next.sort ?? sort) || null }), { replace: true });

  const dialogError = (e: unknown, fallback: string) => {
    if (!isSessionExpired(e)) return failureSentence(e, fallback);
    onSessionExpired();
    return null;
  };

  const signOut = async (r: SessionRow): Promise<string | null> => {
    try {
      await revokeOne.mutateAsync(r.session.id);
      setEnding(null);
      toast({ title: `Session of ${r.who} signed out` });
      return null;
    } catch (e) {
      if (isGone(e)) {
        // Ended elsewhere: the row is read again and goes, so the dialog closes with the sentence.
        setEnding(null);
        toast(failureToast(failureSentence(e, 'The proxy did not sign out the session')));
        return null;
      }
      return dialogError(e, 'The proxy did not sign out the session');
    }
  };

  const signOutIdentity = async (): Promise<string | null> => {
    try {
      const res = await revokeIdentity.mutateAsync(identity.trim());
      setAsking(null);
      setIdentity('');
      toast({ title: identitySignOutResult(res, multiInstance).title });
      return null;
    } catch (e) {
      return dialogError(e, 'The proxy did not sign out the sessions of this identity');
    }
  };

  const columns: Column<SessionRow, SessionColumn | 'from' | 'where' | 'action'>[] = [
    {
      id: 'who',
      label: 'Who',
      sortable: true,
      grow: true,
      render: (r) => (
        <span className="next-lines">
          <TruncatedName text={r.who} />
          {phone ? (
            phoneDetails(r).map((line) => <span key={line} className="next-quiet next-wrap" title={`Signed in ${r.at}. Session ID ${r.session.id}`}>{line}</span>)
          ) : (
            <span className="next-quiet kit-truncate" data-truncate="" title={`Session ID ${r.session.id}`}>{r.method}</span>
          )}
        </span>
      ),
    },
    ...(phone
      ? []
      : [
          { id: 'age' as const, label: 'Signed In', sortable: true, render: (r: SessionRow) => <span className="next-quiet" title={r.at}>{r.since}</span> },
          { id: 'from' as const, label: 'From', render: (r: SessionRow) => <span className="next-quiet kit-mono">{r.from ?? NO_VALUE}</span> },
          { id: 'where' as const, label: 'Where', render: (r: SessionRow) => <span className="next-quiet">{r.where}</span> },
        ]),
    {
      id: 'action',
      label: 'Actions',
      labelHidden: true,
      control: true,
      render: (r) =>
        r.session.current ? (
          <span className="next-quiet" title="Sign out of your own session from the main menu">This browser</span>
        ) : (
          <Button aria-label={`Sign Out… Session ${r.shortId}`} onPress={() => setEnding(r)}>Sign Out…</Button>
        ),
    },
  ];

  let content;
  if (sessions.isLoading) content = <LoadingState label="Loading the sessions" />;
  else if (!sessions.data) content = <LoadFailed title="Sessions Cannot Be Loaded" error={sessions.error} onRetry={() => void sessions.refetch()} />;
  else if (all.length === 0) content = <Placeholder icon="empty" title="Nobody Is Signed In" description="A session starts when someone signs in to the settings or the file browser" />;
  else
    content = (
      <>
        <FilterField label="Filter sessions" value={q} onChange={(v) => setQuery({ q: v })} />
        {rows.length === 0 ? (
          <Placeholder icon="search" title="No Sessions Match" description={`No session matches “${q}”`} action={<Button onPress={() => setQuery({ q: '' })}>Clear Filter</Button>} />
        ) : (
          <>
            <DataTable label="Sessions" columns={columns} rows={rows} rowKey={(r) => r.session.id} sort={sort} onSort={(next) => setQuery({ sort: next as typeof sort })} />
            <p className="next-caption next-caption--list">{listCount(rows.length, all.length, 'live session')}</p>
          </>
        )}
      </>
    );

  const key = identity.trim();
  const confirm = asking !== null && !('none' in asking) ? asking : null;
  const nothing = asking !== null && 'none' in asking ? asking.none : null;
  return (
    <>
      <ListHead title="Sessions" path="access/sessions" refreshing={sessions.isFetching && !sessions.isLoading} onRefresh={() => void sessions.refetch()} />
      <div className="next-stack">
        {content}
        <BoxedGroup
          level={2}
          title="Sign Out an Identity"
          captionId={identityNote}
          caption={`${key ? '' : 'Type an identity first. '}The access key ID of an IAM user, or ext: and the user uid for a user of an external provider${multiInstance ? '. This also ends its sessions on the other instances' : ''}`}
        >
          <EntryRow
            label="Identity"
            mono
            placeholder="AKIA…EXAMPLE or google:alice"
            value={identity}
            onChange={setIdentity}
            describedBy={identityNote}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && key) setAsking(identitySignOut(all, key, multiInstance));
            }}
          />
          <ActionRow label="Sign Out Every Session…" isDisabled={!key} describedBy={key ? undefined : identityNote} onPress={() => setAsking(identitySignOut(all, key, multiInstance))} />
        </BoxedGroup>
      </div>
      <Dialog
        isOpen={ending !== null}
        title="Sign Out This Session?"
        actionLabel="Sign Out"
        busyLabel="Signing out…"
        onCancel={() => setEnding(null)}
        onAction={() => (ending ? signOut(ending) : undefined)}
      >
        <p>{ending ? signOutText(ending) : ''}</p>
      </Dialog>
      <Dialog isOpen={confirm !== null} title={confirm?.title ?? ''} actionLabel={confirm?.action ?? 'Sign Out'} busyLabel="Signing out…" onCancel={() => setAsking(null)} onAction={signOutIdentity}>
        <p>{confirm?.text}</p>
      </Dialog>
      <Dialog isOpen={nothing !== null} title="Nothing to Sign Out" onCancel={() => setAsking(null)}>
        <p>{nothing}</p>
      </Dialog>
    </>
  );
}
