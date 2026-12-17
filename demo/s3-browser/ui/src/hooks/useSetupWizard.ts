/**
 * THE setup wizard's behaviour: what exists, the answers, the steps, the connection test and the
 * apply. The classic and the new interface render it; neither keeps a copy of a rule.
 */
import { useEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { useDirtyFlag } from '../useDirtyFlag';
import { focusFirstInvalid, focusWhenPresent } from '../kit/focus';
import { applyConfigYaml, testS3Connection } from '../adminApi';
import { plainError } from '../plainError';
import { useAdminConfig, useConfigSections } from '../queries/config';
import { describeExistingSetup, settingsAtRisk } from '../setupDetect';
import {
  adminStepErrors,
  fsPathError,
  INITIAL_WIZARD,
  keysAfterSetup,
  MAX_STEP,
  publicBucketError,
  s3StepError,
  SETUP_TEXT,
  stepFromSearch,
  voidsConnectionTest,
  type TestOutcome,
  type WizardState,
} from '../setupWizardView';
import { generateSetupYaml, setupEnvControl, setupStepComplete } from '../setupYaml';
import { getCredentials, setCredentials } from '../s3client';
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

  // The wizard applies a WHOLE configuration document. On a proxy that is already configured, say so
  // first, and start from the running backend's type. Fail safe: until the check settles the steps
  // stay hidden; if it fails, the warning shows (every setting is at risk).
  const configQuery = useAdminConfig();
  const sectionsQuery = useConfigSections();
  const existing =
    configQuery.data && sectionsQuery.data
      ? describeExistingSetup(
          configQuery.data.backends,
          settingsAtRisk(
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
      const resp = await applyConfigYaml(generatedYaml);
      if (!resp.applied) {
        focusWizard('failure');
        return { kind: 'failed', text: resp.error || SETUP_TEXT.applyFailed };
      }
      const keys = keysAfterSetup(state, envControl, getCredentials().accessKeyId, configQuery.data?.access_key_id ?? '');
      if (keys) await setCredentials(keys.accessKeyId, keys.secretAccessKey);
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
    /** The configuration is not the default one, or could not be read: ask before the steps show. */
    mustConfirm: (existing?.configured || checkFailed) && !overwriteConfirmed,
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
    showStepErrors,
    errors: {
      fsPath: fsPathError(state.fsPath, showStepErrors),
      s3: s3StepError(state, envControl, tested, showStepErrors),
      admin: adminStepErrors(state, envControl, showStepErrors),
      publicBucket: publicBucketError(state, showStepErrors),
    },
  };
}
