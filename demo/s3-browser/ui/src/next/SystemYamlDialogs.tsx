import { useEffect, useId, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import {
  applyConfigYaml,
  applyFullIamYaml,
  exportConfigYaml,
  exportFullIamYaml,
  getSectionYaml,
  importBackup,
  validateConfigYaml,
  validateFullIamYaml,
  type IamImportSummary,
  type ImportBackupMode,
  type ImportBackupResult,
  type ImportIamMode,
  type SectionName,
} from '../adminApi';
import { isZipFile } from '../components/admin/backupFile';
import { RESTORE_IAM_MODES, RESTORE_MODES, restoreSummaryLines } from '../components/admin/backupRestore';
import { YAML_SECTIONS } from '../configSections';
import { iamChangeCount, iamChangeLines } from '../iamImportSummary';
import { isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { ActionRow, BoxedGroup, PropertyRow, RadioRows, SelectRow, TextAreaRow } from '../kit/BoxedList';
import { Dialog } from '../kit/Dialog';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { useIamMode } from '../queries/config';
import { downloadText, writeClipboard } from '../useCopyToClipboard';
import { ACCESS_EMPTY_YAML_EXPLAINER, isRedactedEmptyAccessYaml } from '../yamlUtils';
import { Callout, DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import type { WriteAnswer } from './settingWrite';
import { fieldSentence } from './usersView';

interface Base {
  onClose: () => void;
  onSessionExpired: () => void;
}

/** A read-only text, scrollable and reachable by keyboard. */
function ReadText({ label, text, placeholder }: { label: string; text: string; placeholder: string }) {
  return (
    <pre className="next-preview-text kit-mono" tabIndex={0} role="region" aria-label={label}>
      {text || placeholder}
    </pre>
  );
}

/** The text that `load` returns, its error, and whether it still loads. A new `load` (a new section) starts again. */
function useLoadedText(load: () => Promise<string>, key: string, onSessionExpired: () => void, fallback: string) {
  const [state, setState] = useState<{ key: string; text: string; error: string | null } | null>(null);
  useEffect(() => {
    let live = true;
    load().then(
      (text) => live && setState({ key, text, error: null }),
      (e) => {
        if (!live) return;
        if (isSessionExpired(e)) onSessionExpired();
        else setState({ key, text: '', error: fieldSentence(failureText(e, fallback)) });
      },
    );
    return () => {
      live = false;
    };
    // `load` is a closure over `key`: the key says when it is a new request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  const current = state && state.key === key ? state : null;
  return { text: current?.text ?? '', error: current?.error ?? null, loading: current === null };
}

/** Copy a text with a toast, or say why not. */
function useCopyText() {
  const toast = useToast();
  return async (text: string, done: string) => {
    try {
      await writeClipboard(text);
      toast({ title: done });
    } catch {
      toast({ title: 'The browser blocked the copy. Select the text and copy it by hand' });
    }
  };
}

/** One section of the configuration as YAML: pick it, read it, copy it. */
export function SectionYamlDialog({ onClose, onSessionExpired }: Base) {
  const copy = useCopyText();
  const [section, setSection] = useState<SectionName>('storage');
  const loaded = useLoadedText(() => getSectionYaml(section), section, onSessionExpired, 'The proxy did not send the section');
  const empty = section === 'access' && isRedactedEmptyAccessYaml(loaded.text);
  const text = empty ? `${ACCESS_EMPTY_YAML_EXPLAINER}${loaded.text.trim()}\n` : loaded.text;
  return (
    <ActionDialog
      title="Show Section YAML"
      onEscape={onClose}
      cancel={{ label: 'Close', onPress: onClose }}
      action={{ label: 'Copy', onPress: () => void copy(text, `Copied the ${section} section`), isDisabled: !text }}
    >
      <BoxedGroup>
        <SelectRow title="Section" value={section} onChange={setSection} options={YAML_SECTIONS} autoFocus />
      </BoxedGroup>
      <ReadText label={`${section} section YAML`} text={text} placeholder={loaded.error ? '' : 'Loading…'} />
      {empty && <p className="next-dialog-note">This text is short on purpose: keys are redacted, and users and groups live in the encrypted database.</p>}
      {loaded.error && <p role="alert" className="next-dialog-note kit-dialog__error">{loaded.error}</p>}
    </ActionDialog>
  );
}

/** The settings, or the full IAM, as YAML: read, copy or save as a file. The IAM export holds live secrets. */
export function ExportYamlDialog({ kind, onClose, onSessionExpired }: Base & { kind: 'settings' | 'iam' }) {
  const copy = useCopyText();
  const iam = kind === 'iam';
  const loaded = useLoadedText(() => (iam ? exportFullIamYaml(true) : exportConfigYaml()), kind, onSessionExpired, 'The proxy did not export the YAML');
  const file = iam ? 'deltaglider-iam.yaml' : 'deltaglider_proxy.yaml';
  const warn = useId();
  return (
    <ActionDialog
      title={iam ? 'Export Full IAM' : 'Export Settings YAML'}
      onEscape={onClose}
      describedBy={iam ? warn : undefined}
      cancel={{ label: 'Close', onPress: onClose }}
      action={{ label: 'Copy', onPress: () => void copy(loaded.text, iam ? 'Copied the full IAM YAML. It holds live secrets' : 'Copied the settings YAML'), isDisabled: !loaded.text }}
    >
      {iam ? (
        <Callout id={warn}>The file holds live secret access keys and client secrets, so that an import loses nothing. Store it like a password, and delete every copy that you no longer need</Callout>
      ) : (
        <p className="next-dialog-note">Secrets (S3 keys, the admin password hash, encryption keys) are not in the text. Fill them in from your secret store on the target. Put the text in <code className="kit-mono">deltaglider_proxy.yaml</code> and start the proxy with <code className="kit-mono">--config</code></p>
      )}
      <ReadText label={iam ? 'Full IAM YAML' : 'Settings YAML'} text={loaded.text} placeholder={loaded.error ? '' : 'Loading…'} />
      <BoxedGroup>
        <ActionRow label={`Save as ${file}`} icon="download" isDisabled={!loaded.text} onPress={() => downloadText(loaded.text, file, 'application/yaml')} />
      </BoxedGroup>
      {loaded.error && <p role="alert" className="next-dialog-note kit-dialog__error">{loaded.error}</p>}
    </ActionDialog>
  );
}

/** Change the whole configuration from YAML: check it, then apply and save it. */
export function ImportSettingsDialog({ onClose, onDone, onSessionExpired }: Base & { onDone: (answer: WriteAnswer) => void }) {
  const qc = useQueryClient();
  const note = useId();
  const [yaml, setYaml] = useState('');
  const [warnings, setWarnings] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fail = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else setError(fieldSentence(failureText(e, fallback)));
  };
  const check = async () => {
    if (!yaml.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await validateConfigYaml(yaml);
      if (res.ok) setWarnings(res.warnings ?? []);
      else setError(fieldSentence(failureText(res.error ?? '', 'The proxy refused the YAML')));
    } catch (e) {
      fail(e, 'The proxy did not check the YAML');
    }
    setBusy(false);
  };
  const apply = async () => {
    if (warnings === null || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await applyConfigYaml(yaml);
      if (!res.applied) setError(fieldSentence(failureText(res.error ?? '', 'The proxy did not apply the YAML')));
      else {
        await qc.invalidateQueries();
        onDone({ ok: true, warnings: res.warnings, requires_restart: res.requires_restart, persist_error: res.persist_error });
        return;
      }
    } catch (e) {
      fail(e, 'The proxy did not apply the YAML');
    }
    setBusy(false);
  };
  const staged = warnings !== null;
  return (
    <ActionDialog
      title="Import Settings YAML"
      onEscape={staged && !busy ? () => setWarnings(null) : onClose}
      describedBy={note}
      cancel={staged ? { label: 'Back', onPress: () => setWarnings(null) } : { label: 'Cancel', onPress: onClose }}
      action={
        staged
          ? { label: 'Apply and Save', onPress: () => void apply(), isPending: busy, variant: 'destructive' }
          : { label: 'Check YAML', onPress: () => void check(), isDisabled: !yaml.trim(), isPending: busy }
      }
    >
      {staged ? (
        <>
          <Callout id={note}>The running configuration is replaced at once, and the file is written. Secrets that the YAML leaves out stay as they are</Callout>
          {warnings.length === 0 ? (
            <p className="next-dialog-note"><StatusText tone="ok">The YAML is valid</StatusText></p>
          ) : (
            <BoxedGroup title={`${warnings.length} ${warnings.length === 1 ? 'Warning' : 'Warnings'}`}>
              {warnings.map((w) => <PropertyRow key={w} label={fieldSentence(w)} />)}
            </BoxedGroup>
          )}
        </>
      ) : (
        <BoxedGroup captionId={note} caption="A full document with the sections admission, access, storage and advanced. The proxy checks it first, with the rules of config lint">
          <TextAreaRow label="Settings YAML" mono rows={12} value={yaml} onChange={setYaml} describedBy={note} placeholder={'storage:\n  filesystem: /var/dgp\nadvanced:\n  cache_size_mb: 2048'} />
        </BoxedGroup>
      )}
      <DialogStatus busy={busy} busyText={staged ? 'Applying the YAML…' : 'Checking the YAML…'} error={error} />
    </ActionDialog>
  );
}

/** Make the users, groups, providers and rules equal to a YAML document: a dry run first, with the counts. */
export function ImportIamDialog({ onClose, onDone, onSessionExpired }: Base & { onDone: (summary: IamImportSummary) => void }) {
  const qc = useQueryClient();
  const note = useId();
  const [yaml, setYaml] = useState('');
  const [preview, setPreview] = useState<IamImportSummary | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fail = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else setError(fieldSentence(failureText(e, fallback)));
  };
  const check = async () => {
    if (!yaml.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      setPreview(await validateFullIamYaml(yaml));
    } catch (e) {
      fail(e, 'The proxy did not check the IAM YAML');
    }
    setBusy(false);
  };
  const apply = async () => {
    if (!preview || preview.no_changes || busy) return;
    setBusy(true);
    setError(null);
    try {
      const done = await applyFullIamYaml(yaml);
      await qc.invalidateQueries();
      onDone(done);
      return;
    } catch (e) {
      fail(e, 'The proxy did not apply the IAM YAML');
    }
    setBusy(false);
  };
  const lines = preview ? iamChangeLines(preview) : [];
  return (
    <ActionDialog
      title="Import Full IAM"
      onEscape={preview && !busy ? () => setPreview(null) : onClose}
      describedBy={note}
      cancel={preview ? { label: 'Back', onPress: () => setPreview(null) } : { label: 'Cancel', onPress: onClose }}
      action={
        preview
          ? { label: 'Apply IAM Changes', onPress: () => void apply(), isDisabled: preview.no_changes, isPending: busy, variant: 'destructive' }
          : { label: 'Check YAML', onPress: () => void check(), isDisabled: !yaml.trim(), isPending: busy }
      }
    >
      {preview ? (
        <>
          {preview.no_changes ? (
            <p id={note} className="next-dialog-note">The YAML matches the users, groups, providers and rules of this instance. Nothing changes</p>
          ) : (
            <>
              <Callout id={note}>{`${iamChangeCount(preview)} changes follow. Every user, group, provider and rule that is not in the YAML is deleted`}</Callout>
              <BoxedGroup title="Changes">
                {lines.map((l) => <PropertyRow key={l.label} label={l.label} value={l.text} />)}
              </BoxedGroup>
            </>
          )}
        </>
      ) : (
        <BoxedGroup captionId={note} caption="The output of Export Full IAM. The check changes nothing: it shows what would change">
          <TextAreaRow label="IAM YAML" mono rows={12} value={yaml} onChange={setYaml} describedBy={note} placeholder={'access:\n  iam_mode: declarative\n  iam_users: []'} />
        </BoxedGroup>
      )}
      <DialogStatus busy={busy} busyText={preview ? 'Applying the changes…' : 'Checking the YAML…'} error={error} />
    </ActionDialog>
  );
}

/** What a restore does, chosen from the zip's modes; a restore that writes IAM says how it treats what exists now. */
export function RestoreBackupDialog({ file, onClose, onDone, onSessionExpired }: Base & { file: File; onDone: (result: ImportBackupResult) => void }) {
  const note = useId();
  const { iamMode, readOnly: iamWritesOff, loadError } = useIamMode(onSessionExpired);
  const zip = isZipFile(file);
  // A legacy JSON file holds users and groups only.
  const modes = RESTORE_MODES.filter((m) => (zip ? !m.iam || !iamWritesOff : m.mode === 'iam-only' && !iamWritesOff));
  const [pick, setPick] = useState<ImportBackupMode | null>(null);
  const [iamPick, setIamPick] = useState<ImportIamMode>('replace');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const mode = modes.find((m) => m.mode === pick)?.mode ?? modes[0]?.mode;
  const writesIam = RESTORE_MODES.find((m) => m.mode === mode)?.iam ?? false;
  const run = async () => {
    if (!mode || busy) return;
    setBusy(true);
    setError(null);
    try {
      const result = zip ? await importBackup(file, mode, iamPick) : await importBackup(JSON.parse(await file.text()) as Record<string, unknown>, 'iam-only', iamPick);
      onDone(result);
      return;
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(fieldSentence(failureText(e, 'The proxy did not restore the backup')));
    }
    setBusy(false);
  };
  return (
    <ActionDialog
      title="Restore Backup"
      onEscape={onClose}
      describedBy={note}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Restore Backup', onPress: () => void run(), isDisabled: !mode, isPending: busy, variant: 'destructive' }}
    >
      <p id={note} className="next-dialog-note">{`Choose what to restore from ${file.name}`}</p>
      {iamMode === 'declarative' && <Callout>IAM is managed by YAML (declarative mode), so users, groups and providers cannot be restored. Edit access.iam_* in the YAML configuration and apply it</Callout>}
      {loadError && <Callout>{`The IAM mode did not load, so no restore that writes users is offered. Reload the page to see every choice. ${loadError}`}</Callout>}
      {mode ? (
        <>
          <RadioRows label="What to Restore" value={mode} options={modes.map((m) => ({ value: m.mode, label: m.label, subtitle: m.help }))} onChange={setPick} autoFocus />
          {writesIam && (
            <RadioRows label="Users, Groups and Providers That Exist Now" value={iamPick} options={RESTORE_IAM_MODES.map((m) => ({ value: m.iam, label: m.label, subtitle: m.help }))} onChange={setIamPick} />
          )}
        </>
      ) : (
        <p className="next-dialog-note">This file cannot be restored here: it holds users only, and users are managed in the YAML</p>
      )}
      <DialogStatus busy={busy} busyText="Restoring the backup…" error={error} />
    </ActionDialog>
  );
}

/** The result of a restore: what was imported and what to check. The page reloads to show the restored state. */
export function RestoredDialog({ result }: { result: ImportBackupResult }) {
  return (
    <Dialog isOpen title="Backup Restored" actionLabel="Reload" onCancel={() => window.location.reload()} onAction={() => window.location.reload()}>
      {restoreSummaryLines(result).map((line) => <p key={line}>{line}</p>)}
    </Dialog>
  );
}
