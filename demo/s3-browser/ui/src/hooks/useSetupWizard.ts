/**
 * THE setup wizard's behaviour: what exists, the answers, the steps, the connection test and the
 * apply. The classic and the new interface render it; neither keeps a copy of a rule.
 */
import { useEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { useDirtyFlag } from '../useDirtyFlag';
import { focusFirstInvalid, focusWhenPresent } from '../kit/focus';
import { applySetup, testS3Connection, validateSetup, type SetupChange } from '../adminApi';
import { plainError } from '../plainError';
import { confirmFirst, withStorageConfirm } from '../confirmBroker';
import { storageRows, type StorageChange, type StorageRefusal } from '../storageChange';
import { openAccessOf, type OpenAccessChange } from '../openAccess';
import { useAdminConfig, useConfigSections } from '../queries/config';
import { describeExistingSetup, hasOwnSettings } from '../setupDetect';
import {
  adminStepErrors,
  fsPathError,
  INITIAL_WIZARD,
  keysAfterSetup,
  MAX_STEP,
  publicBucketError,
  endpointSchemeProblem,
  s3StepError,
  SETUP_TEXT,
  stepFromSearch,
  voidsConnectionTest,
  type TestOutcome,
  type WizardState,
} from '../setupWizardView';
import { generateSetupYaml, setupAnswers, setupEnvControl, setupStepComplete } from '../setupYaml';
import { getCredentials, holdCredentials, setCredentials } from '../s3client';
import { clearSessionCredentials } from '../sessionApi';
import { OPEN_ACCESS_KEY_ID } from '../signInView';
import { isAbsolutePath } from '../utils';

const SETUP_DIRTY_KEY = 'setup';

/**
 * Where focus goes after a step of the wizard. Both interfaces mark the element with `data-wizard-focus=<target>`
 * and `tabindex=-1`; the test button is found by its name.
 */
export type WizardFocus = 'title' | 'test-result' | 'warnings' | 'failure';

function focusWizard(target: WizardFocus | 'test-button') {
  focusWhenPresent(() =>
    target === 'test-button'
      ? [...document.querySelectorAll<HTMLElement>('button')].find((b) => /^test connection/i.test(b.textContent?.trim() ?? '')) ?? null
      : document.querySelector<HTMLElement>(`[data-wizard-focus="${target}"]`),
  );
}

/** The Review step's list of changes. */
/** `storage`: rows that the apply asks the user to tick (the dry run refused only for them). */
export type ReviewChanges = { kind: 'checking' } | { kind: 'ready'; changes: SetupChange[]; bootstrapKeysSign: boolean; storage: StorageChange[]; openAccess: OpenAccessChange | null } | { kind: 'failed'; text: string };

/** What an apply came to. */
export type ApplyOutcome = { kind: 'done' } | { kind: 'warnings'; warnings: string[] } | { kind: 'failed'; text: string };

/** `goToStep` moves the URL to a step (pushed, so Back walks the steps); `search` is the page's query. */
export function useSetupWizard({ search, goToStep }: { search?: string; goToStep: (step: number) => void }) {
  const [state, setState] = useState<WizardState>(INITIAL_WIZARD);
  // The answers the wizard started with (what the running setup gave); a change from them asks before the page is left.
  const start = useRef<WizardState>(INITIAL_WIZARD);
  const seed = (from: (s: WizardState) => WizardState) => {
    start.current = from(start.current);
    setState(from);
  };
  const [applied, setApplied] = useState(false);

  // The wizard sets its answers over the running configuration. On a proxy that is already configured,
  // say what it changes first, and start from the running backend's type. Fail safe: until the check
  // settles the steps stay hidden; if it fails, the notice shows.
  const configQuery = useAdminConfig();
  const sectionsQuery = useConfigSections();
  const existing =
    configQuery.data && sectionsQuery.data
      ? describeExistingSetup(
          configQuery.data.backends,
          hasOwnSettings(
            sectionsQuery.data,
            (configQuery.data.env_overrides ?? []).flatMap((o) => (o.yaml_path ? [o.yaml_path] : [])),
          ),
          configQuery.data.default_backend,
        )
      : null;
  const checkFailed = !existing && (configQuery.isError || sectionsQuery.isError);
  const checkError = plainError(configQuery.error ?? sectionsQuery.error, 'The current configuration did not load.').text;
  const [overwriteConfirmed, setOverwriteConfirmed] = useState(false);
  // Answers that DGP_* variables already give: read-only, counted as answered, left out of the YAML.
  const envControl = setupEnvControl(configQuery.data?.env_overrides);
  const envBackendKind = envControl.backendKind;
  useEffect(() => {
    if (envBackendKind) seed((s) => ({ ...s, backendKind: envBackendKind }));
  }, [envBackendKind]);
  const seeded = useRef(false);
  useEffect(() => {
    if (!existing || seeded.current) return;
    seeded.current = true;
    if (!existing.kind) return;
    seed((s) => ({
      ...s,
      backendKind: existing.kind ?? s.backendKind,
      fsPath: existing.fsPath && isAbsolutePath(existing.fsPath) ? existing.fsPath : s.fsPath,
      s3Endpoint: existing.s3Endpoint,
      s3Region: existing.s3Region,
      s3ForcePathStyle: existing.s3ForcePathStyle,
    }));
  }, [existing]);

  // ?step=N is the deep link, so browser Back walks the steps in this session. A load does not
  // restore it: a refresh resets the answers, and the URL would put the user on Review over nothing.
  const [step, setStep] = useState(0);
  const synced = useRef(false);
  useEffect(() => {
    if (!synced.current) {
      synced.current = true;
      return;
    }
    setStep(stepFromSearch(search ?? ''));
  }, [search]);

  // R3-06: typed answers ask before the sidebar, Back or a reload drops them; a saved setup asks nothing.
  const answersChanged = !applied && JSON.stringify(state) !== JSON.stringify(start.current);
  useDirtyFlag(SETUP_DIRTY_KEY, answersChanged);

  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<TestOutcome | null>(null);
  const [applying, setApplying] = useState(false);
  // Warnings from a successful apply stay on screen until the admin continues.
  const [appliedWarnings, setAppliedWarnings] = useState<string[] | null>(null);

  // An edit to an S3 connection field voids a passed test: Next must not go on past a stale "Connected".
  const update = (patch: Partial<WizardState>) => {
    setState((s) => ({ ...s, ...patch }));
    if (voidsConnectionTest(patch)) setTestResult(null);
  };
  // A new backend kind drops the old kind's test too.
  const chooseBackend = (kind: WizardState['backendKind']) => {
    update({ backendKind: kind });
    setTestResult(null);
  };

  const generatedYaml = generateSetupYaml(state, envControl);
  const previewYaml = generateSetupYaml(state, envControl, { maskSecrets: true });
  const answers = setupAnswers(state, envControl);
  const answersKey = JSON.stringify(answers);

  // The Review step asks the server what the apply would change (a dry run): the exact list it shows.
  const [review, setReview] = useState<ReviewChanges>({ kind: 'checking' });
  // The dry run's tick refusal: Apply asks these ticks before it sends, so its first request carries them.
  const reviewTicks = useRef<{ error?: string } | null>(null);
  useEffect(() => {
    if (step !== MAX_STEP) return;
    let live = true;
    setReview({ kind: 'checking' });
    reviewTicks.current = null;
    const show = (next: ReviewChanges) => {
      if (live) setReview(next);
    };
    const asked = JSON.parse(answersKey) as typeof answers;
    validateSetup(asked)
      .then((r) => {
        const storage = storageRows(r);
        const all = (r as StorageRefusal).storage_confirm_all;
        const openAccess = openAccessOf(r);
        const rowsTickable = storage.length > 0 && !!all;
        // Refused only for ticks: a dry run with them confirmed runs the other checks (nothing applies).
        const recheck = !!(r.error && (rowsTickable || openAccess) && (storage.length === 0 || rowsTickable));
        if (recheck && live) reviewTicks.current = r;
        const again = recheck ? validateSetup(asked, { storageAll: rowsTickable ? all : undefined, openAccess: openAccess?.token }) : Promise.resolve(r);
        // Ticks again after the confirmed dry run: the configuration moved in between.
        return again.then((rest) => ({ rest, storage, openAccess, moved: recheck && (storageRows(rest).length > 0 || openAccessOf(rest) !== null) }));
      })
      .then(
        ({ rest, storage, openAccess, moved }) =>
          show(moved ? { kind: 'failed', text: SETUP_TEXT.reviewMoved } : rest.error ? { kind: 'failed', text: rest.error } : { kind: 'ready', changes: rest.changes ?? [], bootstrapKeysSign: rest.bootstrap_keys_sign !== false, storage, openAccess }),
        (e) => show({ kind: 'failed', text: plainError(e, 'The proxy could not check what changes.').text }),
      );
    return () => {
      live = false;
    };
  }, [step, answersKey]);
  const tested = testResult?.success === true;
  const canAdvance = setupStepComplete(step, state, envControl, tested, isAbsolutePath);

  // Next is always enabled: a click on an incomplete step marks what is missing on its fields.
  const [showStepErrors, setShowStepErrors] = useState(false);
  useEffect(() => setShowStepErrors(false), [step]);

  const move = (to: number) => {
    setStep(to);
    goToStep(to);
  };
  // A new step: focus goes to its title, so a reader hears where they are (not on the first render).
  const firstStep = useRef(true);
  useEffect(() => {
    if (firstStep.current) firstStep.current = false;
    else focusWizard('title');
  }, [step]);
  const next = () => {
    if (!canAdvance) {
      setShowStepErrors(true);
      // The first marked field; the S3 step with no marked field needs its test.
      if (step === 1 && state.backendKind === 's3' && state.s3AccessKey && state.s3SecretKey) focusWizard('test-button');
      else focusFirstInvalid();
      return;
    }
    move(Math.min(step + 1, MAX_STEP));
  };
  const prev = () => move(Math.max(step - 1, 0));

  const runTest = async () => {
    const noScheme = endpointSchemeProblem(state.s3Endpoint);
    if (noScheme) {
      setTestResult({ success: false, error: noScheme });
      focusWizard('test-result');
      return;
    }
    setTesting(true);
    setTestResult(null);
    try {
      setTestResult(
        await testS3Connection({
          endpoint: state.s3Endpoint || undefined,
          region: state.s3Region,
          force_path_style: state.s3ForcePathStyle,
          access_key_id: state.s3AccessKey || undefined,
          secret_access_key: state.s3SecretKey || undefined,
        }),
      );
    } catch (e) {
      // A thrown test (network error, 5xx) is a failed test: show it, and keep Next blocked.
      const plain = plainError(e, 'The connection test failed. Try again.');
      setTestResult({ success: false, error: plain.text, details: plain.details });
    } finally {
      setTesting(false);
      focusWizard('test-result');
    }
  };

  const apply = async (): Promise<ApplyOutcome> => {
    setApplying(true);
    try {
      const first = await confirmFirst(reviewTicks.current);
      if (first === null) {
        focusWizard('failure');
        return { kind: 'failed', text: reviewTicks.current?.error || SETUP_TEXT.applyFailed };
      }
      const resp = await withStorageConfirm((c) => applySetup(answers, c), first);
      if (!resp.applied) {
        focusWizard('failure');
        return { kind: 'failed', text: resp.error || SETUP_TEXT.applyFailed };
      }
      const held = getCredentials().accessKeyId;
      const keys = keysAfterSetup(state, envControl, held, configQuery.data?.access_key_id ?? '', resp.bootstrap_keys_sign !== false);
      if (keys) await setCredentials(keys.accessKeyId, keys.secretAccessKey);
      // The proxy now refuses the open-access identity: holding it only makes the next page fail with a wrong-key error.
      else if (held === OPEN_ACCESS_KEY_ID) {
        holdCredentials('', '');
        await clearSessionCredentials();
      }
      // The page that follows must not ask: the dirty mark ends before apply returns.
      flushSync(() => setApplied(true));
      if (resp.warnings && resp.warnings.length > 0) {
        setAppliedWarnings(resp.warnings);
        focusWizard('warnings');
        return { kind: 'warnings', warnings: resp.warnings };
      }
      return { kind: 'done' };
    } catch (e) {
      focusWizard('failure');
      return { kind: 'failed', text: plainError(e, 'The proxy could not apply the setup. Try again.').text };
    } finally {
      setApplying(false);
    }
  };

  return {
    state,
    update,
    chooseBackend,
    step,
    next,
    prev,
    envControl,
    existing,
    checkFailed,
    checkError,
    /** The configuration is not the default one, or could not be read: ask before the steps show. Not after this wizard saved it. */
    mustConfirm: (existing?.configured || checkFailed) && !overwriteConfirmed && !applied,
    /** The check has not settled: the steps stay hidden. */
    checking: !existing && !checkFailed,
    confirmOverwrite: () => {
      setOverwriteConfirmed(true);
      focusWizard('title');
    },
    testing,
    testResult,
    runTest,
    applying,
    apply,
    appliedWarnings,
    generatedYaml,
    /** The same document with the secret access keys masked: what the Review step shows. */
    previewYaml,
    /** What the apply changes, from the server's dry run. */
    review,
    showStepErrors,
    errors: {
      fsPath: fsPathError(state.fsPath, showStepErrors),
      s3: s3StepError(state, envControl, tested, showStepErrors),
      admin: adminStepErrors(state, envControl, showStepErrors),
      publicBucket: publicBucketError(state, showStepErrors),
    },
  };
}
