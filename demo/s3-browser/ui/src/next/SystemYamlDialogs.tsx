import { useEffect, useId, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import {
  exportConfigYaml,
  exportFullIamYaml,
  getSectionYaml,
  importBackup,
  legacyBackupBody,
  restoreFileSentence,
  type IamImportSummary,
  type ImportBackupMode,
  type ImportBackupResult,
  type ImportIamMode,
  type ImportNodeSettings,
  type SectionName,
} from '../adminApi';
import { isZipFile } from '../components/admin/backupFile';
import { RESTORE_IAM_MODES, RESTORE_MODES, RESTORE_NODE_SETTINGS, restoredNothing, restoreEnd, restoreSummaryLines } from '../components/admin/backupRestore';
import { YAML_SECTIONS } from '../configSections';
import { iamChangeCount, iamChangeLines } from '../iamImportSummary';
import { downgradeSentence, keepText } from '../encryptionDowngrade';
import { withStorageConfirm } from '../confirmBroker';
import { ConfirmableRefusal, isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { ActionRow, BoxedGroup, CheckRow, PropertyRow, RadioRows, SelectRow, TextAreaRow } from '../kit/BoxedList';
import { Dialog } from '../kit/Dialog';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { useIamMode } from '../queries/config';
import { writeClipboard } from '../useCopyToClipboard';
import { useDowngradeConfirm } from '../useDowngradeConfirm';
import { OPEN_ACCESS_TITLE, openAccessSentence } from '../openAccess';
import { storageChangeSentence, storageGroupCaption, storageGroupTitle, storageRows } from '../storageChange';
import { useSaveText } from './useObjectActions';
import { ACCESS_EMPTY_YAML_EXPLAINER, isRedactedEmptyAccessYaml } from '../yamlUtils';
import { Callout, DialogStatus, Note } from './DialogParts';
import { failureSentence } from './errorText';
import { useReviewedIamYaml, useReviewedSettingsYaml } from './reviewedWrite';
import { warningSentence, type WriteAnswer } from './settingWrite';
import { quantity } from '../utils';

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
        else setState({ key, text: '', error: failureSentence(e, fallback) });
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
      {empty && <Note>This text is short on purpose: keys are redacted, and users and groups live in the encrypted database.</Note>}
      {loaded.error && <Note role="alert" error>{loaded.error}</Note>}
    </ActionDialog>
  );
}

/** The settings, or the full IAM, as YAML: read, copy or save as a file. The IAM export holds live secrets. */
export function ExportYamlDialog({ kind, onClose, onSessionExpired }: Base & { kind: 'settings' | 'iam' }) {
  const copy = useCopyText();
  const save = useSaveText();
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
        <Note>Secrets (S3 keys, the admin password hash, encryption keys) are not in the text. Fill them in from your secret store on the target. Put the text in <code className="kit-mono">deltaglider_proxy.yaml</code> and start the proxy with <code className="kit-mono">--config</code></Note>
      )}
      <ReadText label={iam ? 'Full IAM YAML' : 'Settings YAML'} text={loaded.text} placeholder={loaded.error ? '' : 'Loading…'} />
      <BoxedGroup>
        <ActionRow label={`Save as ${file}`} icon="download" isDisabled={!loaded.text} onPress={() => save(loaded.text, file, 'application/yaml')} />
      </BoxedGroup>
      {loaded.error && <Note role="alert" error>{loaded.error}</Note>}
    </ActionDialog>
  );
}

const YAML_WORDS = {
  refusal: (error: string | undefined) => failureSentence(error ?? '', 'The proxy refused the YAML'),
  failure: (e: unknown, fallback: string) => failureSentence(e, fallback),
};

const SETTINGS_CONFLICT = 'The configuration changed after the check, so nothing was saved. Check the YAML again';
const IAM_CONFLICT = 'The users, groups, providers or rules changed after the check, so nothing was saved. Check the YAML again';

const noPeriod = (sentence: string) => sentence.replace(/\.$/, '');

/**
 * Change the whole configuration from YAML: check it, then apply and save the text that was checked.
 * A change that turns encryption off is refused until each subject has its own tick: the confirm
 * check sends the same text with exactly the ticked subjects, and the server judges it again.
 */
export function ImportSettingsDialog({ onClose, onDone, onSessionExpired }: Base & { onDone: (answer: WriteAnswer) => void }) {
  const qc = useQueryClient();
  const note = useId();
  const [yaml, setYaml] = useState('');
  const downgrades = useDowngradeConfirm();
  const { listed, storageListed, openAccessListed } = downgrades;
  const flow = useReviewedSettingsYaml(onSessionExpired, { ...YAML_WORDS, conflict: SETTINGS_CONFLICT }, () => qc.invalidateQueries(), (c) => {
    if (c.downgrades.length > 0) listed(c.downgrades);
    if (storageRows(c.storage).length > 0) storageListed(c.storage);
    if (c.openAccess) openAccessListed(c.openAccess);
  });
  const staged = flow.reviewed;
  const warnings = staged?.plan ?? null;
  const open = downgrades.openAccess;
  const confirming = !staged && (downgrades.rows.length > 0 || downgrades.storage.length > 0 || open !== null);
  const canConfirm = downgrades.allStorageTicked && (!open || downgrades.isOpenAccessTicked) && (downgrades.storage.length > 0 || downgrades.ticked.length > 0 || open !== null);
  const confirmed = staged ? downgrades.rows.filter((d) => staged.confirm.downgrades?.includes(d.subject)) : [];
  const confirmedStorage = staged?.confirm.storageAll ? downgrades.storage : [];
  const confirmedOpen = staged?.confirm.openAccess && open ? open : null;
  const check = confirming
    ? { label: 'Confirm and Check Again', onPress: () => void flow.review(yaml, null, { downgrades: downgrades.ticked, storageAll: downgrades.storageAll, openAccess: downgrades.openAccessToken }), isDisabled: !canConfirm, isPending: flow.busy, variant: 'destructive' as const }
    : { label: 'Check YAML', onPress: () => void flow.review(yaml, null), isDisabled: !yaml.trim(), isPending: flow.busy };
  return (
    <ActionDialog
      title="Import Settings YAML"
      target={{ kind: 'Settings', name: 'Whole configuration' }}
      onEscape={staged && !flow.busy ? flow.back : onClose}
      escapeKeepsInput={Boolean(staged) && !flow.busy}
      describedBy={note}
      cancel={staged ? { label: 'Back', onPress: flow.back } : { label: 'Cancel', onPress: onClose }}
      action={
        staged
          ? { label: 'Apply and Save', onPress: () => void flow.apply((res) => onDone({ ok: true, warnings: res.warnings, requires_restart: res.requires_restart, persist_error: res.persist_error })), isPending: flow.busy, variant: 'destructive' }
          : check
      }
      isBusy={flow.busy}
      status={<DialogStatus busy={flow.busy} busyText={staged ? 'Applying the YAML…' : 'Checking the YAML…'} error={flow.error} />}
    >
      {warnings ? (
        <>
          <Callout id={note}>The running configuration is replaced at once, and the file is written. Every setting that the YAML leaves out goes back to its default, except secrets: they stay as they are</Callout>
          {confirmed.length + confirmedStorage.length > 0 || confirmedOpen ? (
            <BoxedGroup title="Confirmed">
              {confirmedOpen && <PropertyRow label={openAccessSentence(confirmedOpen)} />}
              {confirmedStorage.map((c) => <PropertyRow key={c.token} label={noPeriod(storageChangeSentence(c))} />)}
              {confirmed.map((d) => <PropertyRow key={d.subject} label={noPeriod(downgradeSentence(d))} />)}
            </BoxedGroup>
          ) : null}
          {warnings.length === 0 ? (
            <Note><StatusText tone="ok">The YAML is valid</StatusText></Note>
          ) : (
            <BoxedGroup title={quantity(warnings.length, 'Warning')}>
              {warnings.map((w) => <PropertyRow key={w} label={warningSentence(w)} />)}
            </BoxedGroup>
          )}
        </>
      ) : (
        <>
          <BoxedGroup captionId={note} caption="A full document with the sections admission, access, storage and advanced. The proxy checks it first, with the rules of config lint">
            <TextAreaRow
              label="Settings YAML"
              mono
              rows={12}
              value={yaml}
              onChange={(text) => {
                setYaml(text);
                downgrades.reset();
              }}
              describedBy={note}
              placeholder={'storage:\n  filesystem: /var/dgp\nadvanced:\n  cache_size_mb: 2048'}
            />
          </BoxedGroup>
          {confirming && open && (
            <BoxedGroup title={OPEN_ACCESS_TITLE} caption="Tick to apply">
              <CheckRow autoFocus title={openAccessSentence(open)} isSelected={downgrades.isOpenAccessTicked} onChange={downgrades.toggleOpenAccess} />
            </BoxedGroup>
          )}
          {confirming && downgrades.storage.length > 0 && (
            <BoxedGroup title={storageGroupTitle(downgrades.storage)} caption={storageGroupCaption(downgrades.storage)}>
              {downgrades.storage.map((c, i) => (
                <CheckRow key={c.token} autoFocus={i === 0 && !open} title={noPeriod(storageChangeSentence(c))} isSelected={downgrades.isStorageTicked(c.token)} onChange={(on) => downgrades.toggleStorage(c.token, on)} />
              ))}
            </BoxedGroup>
          )}
          {confirming && downgrades.rows.length > 0 && (
            <BoxedGroup title="Encryption Turns Off" caption={noPeriod(`Tick each change that you confirm. ${keepText(downgrades.rows, downgrades.storage)}`.trim())}>
              {downgrades.rows.map((d, i) => (
                <CheckRow key={d.subject} autoFocus={i === 0 && downgrades.storage.length === 0 && !open} title={noPeriod(downgradeSentence(d))} isSelected={downgrades.isTicked(d.subject)} onChange={(on) => downgrades.toggle(d.subject, on)} />
              ))}
            </BoxedGroup>
          )}
        </>
      )}
    </ActionDialog>
  );
}

/** Make the users, groups, providers and rules equal to a YAML document: a dry run first, with the counts. */
export function ImportIamDialog({ onClose, onDone, onSessionExpired }: Base & { onDone: (summary: IamImportSummary) => void }) {
  const qc = useQueryClient();
  const note = useId();
  const [yaml, setYaml] = useState('');
  const flow = useReviewedIamYaml(onSessionExpired, { ...YAML_WORDS, conflict: IAM_CONFLICT }, () => qc.invalidateQueries());
  const preview = flow.reviewed?.plan ?? null;
  const lines = preview ? iamChangeLines(preview) : [];
  return (
    <ActionDialog
      title="Import Full IAM"
      target={{ kind: 'IAM', name: 'Users, groups, providers and rules' }}
      onEscape={preview && !flow.busy ? flow.back : onClose}
      escapeKeepsInput={Boolean(preview) && !flow.busy}
      describedBy={note}
      cancel={preview ? { label: 'Back', onPress: flow.back } : { label: 'Cancel', onPress: onClose }}
      action={
        preview
          ? { label: 'Apply IAM Changes', onPress: () => void flow.apply(onDone), isDisabled: preview.no_changes, isPending: flow.busy, variant: 'destructive' }
          : { label: 'Check YAML', onPress: () => void flow.review(yaml, null), isDisabled: !yaml.trim(), isPending: flow.busy }
      }
      isBusy={flow.busy}
      status={<DialogStatus busy={flow.busy} busyText={preview ? 'Applying the changes…' : 'Checking the YAML…'} error={flow.error} />}
    >
      {preview ? (
        <>
          {preview.no_changes ? (
            <Note id={note}>The YAML matches the users, groups, providers and rules of this instance. Nothing changes</Note>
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
    </ActionDialog>
  );
}

/** What a restore does, chosen from the zip's modes; a restore that writes IAM says how it treats what exists now. */
export function RestoreBackupDialog({ file, onClose, onDone, onSessionExpired }: Base & { file: File; onDone: (result: ImportBackupResult, mode: ImportBackupMode) => void }) {
  const note = useId();
  const { iamMode, readOnly: iamWritesOff, loadError } = useIamMode(onSessionExpired);
  const zip = isZipFile(file);
  // A legacy JSON file holds users and groups only.
  const modes = RESTORE_MODES.filter((m) => (zip ? !m.iam || !iamWritesOff : m.mode === 'iam-only' && !iamWritesOff));
  const [pick, setPick] = useState<ImportBackupMode | null>(null);
  const [iamPick, setIamPick] = useState<ImportIamMode>('replace');
  const [nodePick, setNodePick] = useState<ImportNodeSettings>('keep');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A cancelled tick dialog is the user's choice, not a failure: a plain notice.
  const [notice, setNotice] = useState<string | null>(null);
  const mode = modes.find((m) => m.mode === pick)?.mode ?? modes[0]?.mode;
  const writesIam = RESTORE_MODES.find((m) => m.mode === mode)?.iam ?? false;
  const writesConfig = zip && mode !== 'iam-only';
  const run = async () => {
    if (!mode || busy) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const result = zip ? await withStorageConfirm((c) => importBackup(file, mode, iamPick, nodePick, c)) : await withStorageConfirm(async (c) => importBackup(await legacyBackupBody(file), 'iam-only', iamPick, 'keep', c));
      onDone(result, zip ? mode : 'iam-only');
      return;
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else if (e instanceof ConfirmableRefusal) setNotice(restoreFileSentence(e));
      else setError(restoreFileSentence(e) ?? failureSentence(e, 'The proxy did not restore the backup'));
    }
    setBusy(false);
  };
  return (
    <ActionDialog
      title="Restore Backup"
      target={{ kind: 'Backup', name: file.name }}
      onEscape={onClose}
      describedBy={note}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Restore Backup', onPress: () => void run(), isDisabled: !mode, isPending: busy, variant: 'destructive' }}
    >
      <Note id={note}>{`Choose what to restore from ${file.name}`}</Note>
      {iamMode === 'declarative' && <Callout>IAM is managed by YAML (declarative mode), so users, groups and providers cannot be restored. Edit access.iam_* in the YAML configuration and apply it</Callout>}
      {loadError && <Callout>{`The IAM mode did not load, so no restore that writes users is offered. Reload the page to see every choice. ${loadError}`}</Callout>}
      {mode ? (
        <>
          <RadioRows label="What to Restore" value={mode} options={modes.map((m) => ({ value: m.mode, label: m.label, subtitle: m.help }))} onChange={setPick} autoFocus />
          {writesIam && (
            <RadioRows label="Users, Groups and Providers That Exist Now" value={iamPick} options={RESTORE_IAM_MODES.map((m) => ({ value: m.iam, label: m.label, subtitle: m.help }))} onChange={setIamPick} />
          )}
          {writesConfig && (
            <RadioRows label="Settings of This Node" value={nodePick} options={RESTORE_NODE_SETTINGS.map((m) => ({ value: m.node, label: m.label, subtitle: m.help }))} onChange={setNodePick} />
          )}
        </>
      ) : (
        <Note>This file cannot be restored here: it holds users only, and users are managed in the YAML</Note>
      )}
      <DialogStatus busy={busy} busyText="Restoring the backup…" error={error} notice={notice} />
    </ActionDialog>
  );
}

/** The result of a restore: what was imported and what to check. The page reloads to show the restored state; a restore of nothing only closes. */
export function RestoredDialog({ result, mode, onClose }: { result: ImportBackupResult; mode: ImportBackupMode; onClose: () => void }) {
  const end = restoreEnd(result);
  return (
    <Dialog isOpen title={restoredNothing(result) ? 'Nothing Restored' : 'Backup Restored'} closeLabel={end.label} onCancel={end.reloads ? () => window.location.reload() : onClose}>
      {restoreSummaryLines(result, mode).map((line) => <p key={line}>{line}</p>)}
    </Dialog>
  );
}
