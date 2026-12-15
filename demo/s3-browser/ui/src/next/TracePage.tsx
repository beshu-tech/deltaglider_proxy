import { useRef, useState, type FormEvent } from 'react';
import { useQuery } from '@tanstack/react-query';
import { traceAdmission, whoami } from '../adminApi';
import { ApiError } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { WHOAMI_KEY } from '../queries/config';
import { useUsers } from '../queries/users';
import { writeClipboard } from '../useCopyToClipboard';
import { BoxedGroup, EmptyRow, EntryRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { useTouched } from '../kit/useTouched';
import { ruleSourceText } from './accessView';
import { failureText } from './errorText';
import { leafCaption } from './settingsNav';
import {
  answerWords,
  EMPTY_FORM,
  ipHint,
  NOT_CHECKED,
  REQUEST_CAPTION,
  resolvedLine,
  senderOptions,
  traceBody,
  traceErrors,
  TRACE_METHODS,
  type FieldName,
  type TraceAnswer,
  type TraceForm,
} from './traceView';
import { fieldSentence, ruleSentence } from './usersView';

/** Settings › Request Rule Tester: one sample request through the proxy's own trace; every verdict on the page is the server's. */
export function TraceView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const toast = useToast();
  const who = useQuery({ queryKey: WHOAMI_KEY, queryFn: ({ signal }) => whoami(signal) });
  const mode = who.data?.mode ?? null;
  const users = useUsers({ enabled: mode === 'iam' });
  const [form, setForm] = useState<TraceForm>(EMPTY_FORM);
  const { touch, shown } = useTouched<FieldName>();
  const [answer, setAnswer] = useState<{ data: TraceAnswer; query: string } | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  useSessionExpiredOn(error, onSessionExpired);
  // A change of the form makes an answer in flight stale.
  const seq = useRef(0);

  const errors = traceErrors(form);
  const body = traceBody(form);
  const set = (patch: Partial<TraceForm>, field?: FieldName) => {
    seq.current += 1;
    setForm((f) => ({ ...f, ...patch }));
    setAnswer(null);
    setError(null);
    setBusy(false);
    if (field) touch(field);
  };
  const submit = async (e?: FormEvent) => {
    e?.preventDefault();
    for (const f of ['bucket', 'key', 'ip', 'formKey'] as const) touch(f);
    if (!body) return;
    const mine = ++seq.current;
    setBusy(true);
    setError(null);
    setAnswer(null);
    try {
      const data = await traceAdmission<TraceAnswer>(body);
      if (mine === seq.current) setAnswer({ data, query: body.query ?? '' });
    } catch (err) {
      if (mine === seq.current) setError(err);
    } finally {
      if (mine === seq.current) setBusy(false);
    }
  };
  const copy = async () => {
    if (!answer) return;
    await writeClipboard(JSON.stringify(answer.data, null, 2));
    toast({ title: 'Answer copied as JSON' });
  };

  // The server judges the form key (a `${filename}` token); its 400 text, which names `form_key`, stays at the field.
  const formKeyRefusal = error instanceof ApiError && error.status === 400 && Boolean(body?.form_key) && Boolean(error.detail?.startsWith('form_key')) ? fieldSentence(failureText(error, 'The proxy refused the form key')) : null;
  const requestError = shown('bucket', errors.bucket) ?? shown('key', errors.key) ?? shown('formKey', errors.formKey) ?? formKeyRefusal;
  const ipError = shown('ip', errors.ip);
  const senders = senderOptions(mode ?? undefined, users.data ?? []);
  const words = answer ? answerWords(answer.data) : null;
  const iamRules = answer?.data.iam;

  return (
    <>
      <header className="next-pagehead">
        <div className="next-viewhead">
          <h1 className="next-title" tabIndex={-1}>Request Rule Tester</h1>
        </div>
        <p className="next-caption">{leafCaption('diagnostics/trace')}</p>
      </header>
      <form className="next-stack" onSubmit={(e) => void submit(e)} aria-label="Sample request">
        <BoxedGroup
          level={2}
          title="Request"
          captionId="trace-request-note"
          caption={requestError ? <StatusText tone="bad">{requestError}</StatusText> : REQUEST_CAPTION}
        >
          <SelectRow title="Method" value={form.method} onChange={(method) => set({ method })} options={TRACE_METHODS} />
          <EntryRow label="Bucket" mono value={form.bucket} onChange={(bucket) => set({ bucket }, 'bucket')} onBlur={() => touch('bucket')} isInvalid={Boolean(shown('bucket', errors.bucket))} describedBy="trace-request-note" placeholder="Empty: the service root" />
          <EntryRow label="Key" mono value={form.key} onChange={(key) => set({ key }, 'key')} onBlur={() => touch('key')} isInvalid={Boolean(shown('key', errors.key))} describedBy="trace-request-note" placeholder="Empty: a request on the bucket, such as a listing" />
          <EntryRow label="Query String" mono value={form.query} onChange={(query) => set({ query }, 'query')} onBlur={() => touch('query')} isInvalid={Boolean(shown('query', errors.query))} describedBy="trace-request-note" placeholder="Optional, for example prefix=logs/" />
          {form.method === 'POST' && (
            <EntryRow label="Form Key" mono value={form.formKey} onChange={(formKey) => set({ formKey }, 'formKey')} onBlur={() => touch('formKey')} isInvalid={Boolean(shown('formKey', errors.formKey) ?? formKeyRefusal)} describedBy="trace-request-note" placeholder="Optional: the key field of a browser form upload" />
          )}
        </BoxedGroup>
        <BoxedGroup level={2} title="Sender" captionId="trace-sender-note" caption={ipError ? <StatusText tone="bad">{ipError}</StatusText> : ipHint()}>
          <SelectRow title="Sent as" value={form.sender} onChange={(sender) => set({ sender })} options={senders} />
          <EntryRow label="Client IP Address" mono value={form.ip} onChange={(ip) => set({ ip }, 'ip')} onBlur={() => touch('ip')} isInvalid={Boolean(ipError)} describedBy="trace-sender-note" placeholder="Empty: your own address" />
        </BoxedGroup>
        <div className="next-test-line">
          <Button variant="suggested" type="submit" isPending={busy} isDisabled={!body}>
            {busy ? 'Testing…' : 'Test Request'}
          </Button>
          {answer && <Button onPress={() => void copy()}>Copy Answer</Button>}
          {answer && <Button onPress={() => set({})}>Clear</Button>}
        </div>
      </form>
      <div className="next-stack" role="status" aria-label="Test answer">
        {error != null && !formKeyRefusal && (
          <BoxedGroup level={2} title="No Answer">
            <EmptyRow>{fieldSentence(failureText(error, 'The proxy did not test the request'))}</EmptyRow>
          </BoxedGroup>
        )}
        {answer && words && (
          <BoxedGroup level={2} title="Answer" caption={`For ${resolvedLine(answer.data, answer.query)}. The proxy answered with the rules it runs now`}>
            <PropertyRow label={words.rules.label} below={words.rules.text} value={<StatusText tone={words.rules.tone}>{words.rules.title}</StatusText>} />
            <PropertyRow label={words.outcome.label} below={words.outcome.text} value={<StatusText tone={words.outcome.tone}>{words.outcome.title}</StatusText>} />
            {words.iam && <PropertyRow label={words.iam.label} below={words.iam.text} value={<StatusText tone={words.iam.tone}>{words.iam.title}</StatusText>} />}
            {iamRules?.rules.map((r, i) => <PropertyRow key={i} label={ruleSourceText(r.source)} below={ruleSentence(iamRules.user, r)} />)}
            {words.notes.map((n) => (
              <PropertyRow key={n.label} label={n.label} below={n.text} />
            ))}
          </BoxedGroup>
        )}
      </div>
      <BoxedGroup level={2} title="Not Checked by This Test" caption="A real request meets these checks too">
        {NOT_CHECKED.map((c) => (
          <PropertyRow key={c.title} label={c.title} below={c.text} />
        ))}
      </BoxedGroup>
    </>
  );
}
