import { useId, useState } from 'react';
import { BoxedGroup, CheckRow, EntryRow, RadioRows } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { SectionChangeDialog } from './SectionChangeDialog';
import type { WriteAnswer } from './settingWrite';
import {
  CACHE_FIELDS,
  cacheErrors,
  cacheForm,
  cachePatch,
  LISTEN_DEFAULT,
  limitEffect,
  limitError,
  limitPatch,
  listenError,
  listenPatch,
  LOG_OPTIONS,
  logError,
  logPatch,
  logRadio,
  RESTART_NOTE,
  syncEffect,
  syncError,
  syncPatch,
  tlsEffect,
  tlsError,
  tlsPatch,
  type AdvancedBody,
  type CacheField,
  type TlsForm,
} from './systemView';
import { CUSTOM_LOG_LEVEL } from '../components/admin/logLevelPresets';

interface Base {
  onClose: () => void;
  onDone: (answer: WriteAnswer) => void;
  onSessionExpired: () => void;
}

/** The largest file as ONE field: empty is Automatic, a number is GiB. */
export function LargestFileDialog({ initial, autoBytes, ...base }: Base & { initial: string; autoBytes?: number }) {
  const note = useId();
  const [text, setText] = useState(initial);
  const { touch, shown } = useTouched<'size'>();
  const error = limitError(text);
  return (
    <SectionChangeDialog
      {...base}
      section="advanced"
      title="Change Largest File"
      target={{ kind: 'Setting', name: 'Largest file' }}
      verb="Save Limit"
      patch={error || text.trim() === initial.trim() ? null : limitPatch(text)}
      effect={limitEffect(text, autoBytes)}
    >
      <BoxedGroup
        captionId={note}
        caption={shown('size', error) ? <StatusText tone="bad">{shown('size', error)}</StatusText> : 'Leave the field empty for Automatic, or enter a size in GiB'}
      >
        <EntryRow
          label="Largest File (GiB)"
          autoFocus
          value={text}
          placeholder="Automatic"
          onChange={(t) => {
            setText(t);
            touch('size');
          }}
          onBlur={() => touch('size')}
          describedBy={note}
          isInvalid={Boolean(shown('size', error))}
        />
      </BoxedGroup>
    </SectionChangeDialog>
  );
}

/** The listen address (restart). Empty is the default. */
export function ListenDialog({ initial, ...base }: Base & { initial: string }) {
  const note = useId();
  const [text, setText] = useState(initial);
  const { touch, shown } = useTouched<'addr'>();
  const error = listenError(text);
  return (
    <SectionChangeDialog
      {...base}
      section="advanced"
      title="Change Listen Address"
      target={{ kind: 'Setting', name: 'Listen address' }}
      verb="Save Address"
      patch={error || text.trim() === initial.trim() ? null : listenPatch(text)}
      effect={`${RESTART_NOTE}. The proxy binds ${text.trim() || LISTEN_DEFAULT} then`}
    >
      <BoxedGroup captionId={note} caption={shown('addr', error) ? <StatusText tone="bad">{error}</StatusText> : `host:port. The default is ${LISTEN_DEFAULT}`}>
        <EntryRow
          label="Listen Address"
          mono
          autoFocus
          value={text}
          placeholder={LISTEN_DEFAULT}
          onChange={(t) => {
            setText(t);
            touch('addr');
          }}
          onBlur={() => touch('addr')}
          describedBy={note}
          isInvalid={Boolean(shown('addr', error))}
        />
      </BoxedGroup>
    </SectionChangeDialog>
  );
}

/** TLS on or off, with the certificate and the key (restart). */
export function TlsDialog({ initial, ...base }: Base & { initial: TlsForm }) {
  const note = useId();
  const [f, setF] = useState<TlsForm>(initial);
  const { touch, shown } = useTouched<'cert' | 'key'>();
  const error = tlsError(f);
  const unchanged = f.enabled === initial.enabled && (!f.enabled || (f.cert.trim() === initial.cert.trim() && f.key.trim() === initial.key.trim()));
  const set = (k: 'cert' | 'key') => (value: string) => {
    setF((x) => ({ ...x, [k]: value }));
    touch(k);
  };
  return (
    <SectionChangeDialog
      {...base}
      section="advanced"
      title="Change TLS"
      target={{ kind: 'Setting', name: 'TLS' }}
      verb="Save TLS"
      patch={error || unchanged ? null : tlsPatch(f)}
      effect={`${RESTART_NOTE}. ${tlsEffect(f)}`}
    >
      <BoxedGroup>
        <CheckRow title="Serve HTTPS" subtitle="Off: plain HTTP, for a reverse proxy that ends TLS" isSelected={f.enabled} onChange={(enabled) => setF((x) => ({ ...x, enabled }))} />
      </BoxedGroup>
      {f.enabled && (
        <BoxedGroup
          captionId={note}
          caption={shown('cert', error) ?? shown('key', error) ? <StatusText tone="bad">{error}</StatusText> : 'Both paths, or none: with none the proxy makes a self-signed certificate at start'}
        >
          <EntryRow label="Certificate Path (PEM)" mono value={f.cert} onChange={set('cert')} onBlur={() => touch('cert')} describedBy={note} placeholder="/etc/ssl/certs/deltaglider.pem" isInvalid={Boolean(shown('cert', error))} />
          <EntryRow label="Private Key Path (PEM)" mono value={f.key} onChange={set('key')} onBlur={() => touch('key')} describedBy={note} placeholder="/etc/ssl/private/deltaglider.key" isInvalid={Boolean(shown('key', error))} />
        </BoxedGroup>
      )}
    </SectionChangeDialog>
  );
}

/** The four cache and thread fields; a field that an environment variable sets stays read-only. */
export function CachesDialog({ body, locked, ...base }: Base & { body: AdvancedBody | null | undefined; locked: Partial<Record<CacheField, string>> }) {
  const note = useId();
  const stored = cacheForm(body);
  const [f, setF] = useState(stored);
  const { touch, shown } = useTouched<CacheField>();
  const errors = cacheErrors(f);
  const owned = new Set(Object.keys(locked) as CacheField[]);
  const patch = cachePatch(f, stored, owned);
  const first = CACHE_FIELDS.find((c) => shown(c.id, errors[c.id]));
  const restart = Object.keys(patch).some((k) => CACHE_FIELDS.find((c) => c.id === k)?.restart);
  return (
    <SectionChangeDialog
      {...base}
      section="advanced"
      title="Change Caches"
      target={{ kind: 'Setting', name: 'Caches' }}
      verb="Save Caches"
      patch={Object.keys(errors).length > 0 || Object.keys(patch).length === 0 ? null : patch}
      effect={restart ? `${RESTART_NOTE} for the thread count; the other values apply at once` : 'The new sizes apply at once'}
    >
      <BoxedGroup captionId={note} caption={first ? <StatusText tone="bad">{shown(first.id, errors[first.id])}</StatusText> : 'An empty field uses the default'}>
        {CACHE_FIELDS.map((c, i) => (
          <EntryRow
            key={c.id}
            label={`${c.label}${c.unit ? ` (${c.unit})` : ''}`}
            autoFocus={i === 0 && !locked[c.id]}
            value={f[c.id]}
            placeholder={c.fallback}
            isDisabled={Boolean(locked[c.id])}
            onChange={(t) => {
              setF((x) => ({ ...x, [c.id]: t }));
              touch(c.id);
            }}
            onBlur={() => touch(c.id)}
            describedBy={note}
            isInvalid={Boolean(shown(c.id, errors[c.id]))}
          />
        ))}
      </BoxedGroup>
      {Object.values(locked).map((l) => (
        <p key={l} className="next-dialog-note">{l}</p>
      ))}
    </SectionChangeDialog>
  );
}

/** The log level: a preset, or a filter text. Applies with no restart. */
export function LogLevelDialog({ stored, ...base }: Base & { stored: string | undefined }) {
  const note = useId();
  const [level, setLevel] = useState(stored ?? '');
  const [customPicked, setCustomPicked] = useState(false);
  const { touch, shown } = useTouched<'filter'>();
  const radio = logRadio(level, customPicked);
  const picked = radio.value ?? CUSTOM_LOG_LEVEL;
  const error = logError(picked, level);
  const patch = logPatch(picked, level);
  const changed = patch.log_level !== (radio.custom ? (stored ?? '').trim() : logRadio(stored, false).value);
  return (
    <SectionChangeDialog
      {...base}
      section="advanced"
      title="Change Log Level"
      target={{ kind: 'Setting', name: 'Log level' }}
      verb="Save Level"
      patch={error || !changed ? null : patch}
      effect="The new level takes effect on the next request, with no restart"
    >
      <BoxedGroup>
        <RadioRows
          label="Log Level"
          value={picked}
          options={LOG_OPTIONS}
          autoFocus
          onChange={(value) => {
            if (value === CUSTOM_LOG_LEVEL) setCustomPicked(true);
            else {
              setCustomPicked(false);
              setLevel(value);
            }
          }}
        />
      </BoxedGroup>
      {radio.custom && (
        <BoxedGroup
          captionId={note}
          caption={shown('filter', error) ? <StatusText tone="bad">{error}</StatusText> : 'Comma-separated tracing directives, such as deltaglider_proxy=debug,tower_http=info'}
        >
          <EntryRow label="Filter" mono placeholder="deltaglider_proxy=debug,tower_http=info" value={level} onChange={(t) => { setLevel(t); touch('filter'); }} onBlur={() => touch('filter')} describedBy={note} isInvalid={Boolean(shown('filter', error))} />
        </BoxedGroup>
      )}
    </SectionChangeDialog>
  );
}

/** The config sync bucket (restart). Empty turns sync off. */
export function SyncBucketDialog({ initial, ...base }: Base & { initial: string }) {
  const note = useId();
  const [text, setText] = useState(initial);
  const { touch, shown } = useTouched<'bucket'>();
  const error = syncError(text);
  return (
    <SectionChangeDialog
      {...base}
      section="advanced"
      title="Change Sync Bucket"
      target={{ kind: 'Setting', name: 'Sync bucket' }}
      verb="Save Bucket"
      patch={error || text.trim() === initial.trim() ? null : syncPatch(text)}
      effect={`${RESTART_NOTE}. ${syncEffect(text)}`}
    >
      <BoxedGroup
        captionId={note}
        caption={shown('bucket', error) ? <StatusText tone="bad">{error}</StatusText> : 'A bucket on the default backend. Every instance uses the same one. Leave it empty to turn sync off'}
      >
        <EntryRow
          label="Sync Bucket"
          mono
          autoFocus
          value={text}
          placeholder="Off"
          onChange={(t) => {
            setText(t);
            touch('bucket');
          }}
          onBlur={() => touch('bucket')}
          describedBy={note}
          isInvalid={Boolean(shown('bucket', error))}
        />
      </BoxedGroup>
    </SectionChangeDialog>
  );
}
