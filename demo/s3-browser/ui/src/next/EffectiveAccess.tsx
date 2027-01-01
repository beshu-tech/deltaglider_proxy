import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { traceAdmission, type IamGroup, type IamUser } from '../adminApi';
import { useDebounced } from '../hooks/useDebounced';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useBucketOrigins } from '../queries/backends';
import { qk } from '../queries/keys';
import { BoxedGroup, EmptyRow, EntryRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { ACCESS_ACTIONS, accessRequest, accessVerdict, ruleSourceText, type AccessAction, type IamTrace } from './accessView';
import { failureText } from './errorText';
import { ruleSentence } from './usersView';

/** Settings › Users › one user › Effective Access: the proxy's own answer for one request of this user. */
export function EffectiveAccess({ user, groups, onSessionExpired }: { user: IamUser; groups: IamGroup[]; onSessionExpired: () => void }) {
  const origins = useBucketOrigins();
  const buckets = (origins.data?.buckets ?? []).map((b) => b.name);
  const [action, setAction] = useState<AccessAction>('read');
  const [bucket, setBucket] = useState('');
  const [key, setKey] = useState('');
  const [ip, setIp] = useState('');
  const shownBucket = bucket || buckets[0] || '';
  const request = useDebounced(JSON.stringify(accessRequest(user.id, { action, bucket: shownBucket, key, ip })), 300);
  // The user's rules are part of the key: an edit asks the proxy again.
  const stamp = JSON.stringify([user.enabled, user.permissions, groups.filter((g) => [...(user.group_ids ?? []), ...(user.mapped_group_ids ?? [])].includes(g.id)).map((g) => g.permissions)]);
  const answer = useQuery({
    queryKey: qk.effectiveAccess(request, stamp),
    queryFn: () => traceAdmission<TraceAnswer>(JSON.parse(request)),
    enabled: request !== 'null',
    retry: false,
  });
  useSessionExpiredOn(answer.error, onSessionExpired);
  const list = action === 'list';

  return (
    <>
      <BoxedGroup level={2} title="Effective Access" intro="The proxy answers with the same check as for a real request of this user">
        <SelectRow title="Action" value={action} onChange={setAction} options={ACCESS_ACTIONS} />
        {origins.isPending ? (
          <SelectRow title="Bucket" value="" onChange={setBucket} options={[{ value: '', label: 'Loading…' }]} isDisabled />
        ) : buckets.length > 0 ? (
          <SelectRow title="Bucket" value={shownBucket} onChange={setBucket} options={buckets.map((b) => ({ value: b, label: b }))} />
        ) : (
          <EntryRow label="Bucket" mono value={bucket} onChange={setBucket} />
        )}
        <EntryRow label={list ? 'Prefix' : 'Key'} mono value={key} onChange={setKey} placeholder={list ? 'Empty: the whole bucket' : 'builds/releases/app-1.0.zip'} />
        <EntryRow label="Client IP Address" mono value={ip} onChange={setIp} placeholder="Empty: your own address" />
      </BoxedGroup>
      <div role="status" aria-label="Effective access answer">
        <BoxedGroup level={2}>
          <AccessAnswer pending={request === 'null' ? (list ? 'Choose a bucket' : 'Enter a key to see the answer') : null} answer={answer} />
        </BoxedGroup>
      </div>
    </>
  );
}

type TraceAnswer = { iam: IamTrace; resolved: { source_ip?: string | null } };

function AccessAnswer({ pending, answer }: { pending: string | null; answer: { data?: TraceAnswer; error: unknown; isFetching: boolean } }) {
  if (pending) return <EmptyRow>{pending}</EmptyRow>;
  if (answer.error) return <EmptyRow>{failureText(answer.error, 'The effective access did not load')}</EmptyRow>;
  const iam = answer.data?.iam;
  if (!iam) return <EmptyRow>Checking…</EmptyRow>;
  const verdict = accessVerdict(iam);
  return (
    <>
      <PropertyRow
        label={verdict.text}
        below={answer.data?.resolved.source_ip ? `Checked as a request from ${answer.data.resolved.source_ip}` : undefined}
        value={<StatusText tone={verdict.allowed ? 'ok' : 'bad'}>{verdict.title}</StatusText>}
      />
      {iam.rules.map((r, i) => (
        <PropertyRow key={i} label={ruleSourceText(r.source)} below={ruleSentence(iam.user, r)} />
      ))}
    </>
  );
}
