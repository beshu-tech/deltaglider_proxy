import { useEffect, useId, useRef, useState, type RefObject } from 'react';
import { useSetupWizard } from '../hooks/useSetupWizard';
import { BoxedGroup, ActionRow, EntryRow, ExpanderRow, PropertyRow, RadioRows } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { LoadingState } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { withParams } from '../nextUi';
import {
  appliedWarningsTitle,
  envBackendText,
  MAX_STEP,
  overwriteText,
  SETUP_TEXT,
  STEP_TITLES,
  testBody,
  testTitle,
  type WizardState,
} from '../setupWizardView';
import { writeClipboard } from '../useCopyToClipboard';
import { settingsHref } from './settingsNav';

const SETUP = settingsHref({ page: 'setup' });
const DASHBOARD = settingsHref({ page: 'dashboard' });

const FS_EXAMPLES = ['/var/lib/deltaglider', '/mnt/fast-nvme/dgp'];
const ENDPOINT_EXAMPLES = ['https://s3.us-east-1.amazonaws.com', 'https://minio.example.com:9000', 'https://hel1.your-objectstorage.com'];
const REGION_EXAMPLES = ['us-east-1', 'eu-central-1', 'hel1'];
const KEY_EXAMPLES = ['AKIAADMINDEVELOPER01', 'AKIAMYDGPSITEADMIN'];
const BUCKET_EXAMPLES = ['docs', 'releases', 'public-assets'];

/** Settings › Setup Wizard: the first-run flow of five steps; its answers become one configuration document. */
export function SetupView({ search, navigate }: { search: string; navigate: (url: string, opts?: { replace?: boolean }) => void }) {
  const toast = useToast();
  const w = useSetupWizard({ search, goToStep: (n) => navigate(withParams(SETUP, { step: String(n) })) });
  const { step } = w;
  const stepHeading = useRef<HTMLHeadingElement>(null);
  const first = useRef(true);
  // A new step: focus goes to its heading, so a screen reader reads where it is.
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    stepHeading.current?.focus();
  }, [step]);

  const [failed, setFailed] = useState<string | null>(null);
  const apply = async () => {
    setFailed(null);
    const out = await w.apply();
    if (out.kind === 'done') {
      toast({ title: 'Setup complete' });
      navigate(DASHBOARD);
    }
    if (out.kind === 'failed') setFailed(out.text);
  };

  return (
    <>
      <header className="next-pagehead">
        <div className="next-viewhead">
          <h1 className="next-title" tabIndex={-1}>Setup Wizard</h1>
        </div>
        <p className="next-caption">{`${SETUP_TEXT.title} ${SETUP_TEXT.intro}`}</p>
      </header>
      {w.checking ? (
        <LoadingState label={SETUP_TEXT.checking} />
      ) : w.mustConfirm ? (
        <BoxedGroup
          level={2}
          title={w.checkFailed ? SETUP_TEXT.checkFailedTitle : SETUP_TEXT.configuredTitle}
          caption={overwriteText(w.existing ? w.existing.atRisk : null, w.checkError)}
        >
          <ActionRow label="Back to Dashboard" icon="dashboard" onPress={() => navigate(DASHBOARD)} />
          <ActionRow label="Start Over Anyway" icon="warning" destructive onPress={w.confirmOverwrite} />
        </BoxedGroup>
      ) : (
        <>
          <p className="next-caption" role="status">{`Step ${step + 1} of ${MAX_STEP + 1}: ${STEP_TITLES[step]}`}</p>
          {step === 0 && <PickBackend heading={stepHeading} envKind={w.envControl.backendKind} value={w.state.backendKind} onChange={w.chooseBackend} />}
          {step === 1 && <ConfigureBackend heading={stepHeading} w={w} />}
          {step === 2 && <AdminStep heading={stepHeading} w={w} />}
          {step === 3 && <PublicStep heading={stepHeading} state={w.state} update={w.update} error={w.errors.publicBucket} />}
          {step === 4 && <ReviewStep heading={stepHeading} yaml={w.generatedYaml} preview={w.previewYaml} />}
          {w.appliedWarnings && (
            <BoxedGroup
              level={2}
              title={appliedWarningsTitle(w.appliedWarnings.length)}
              caption="The proxy runs with this configuration. Read the warnings, then continue."
            >
              {w.appliedWarnings.map((t) => <PropertyRow key={t} label={t} />)}
              <ActionRow label="Continue" icon="next" onPress={() => navigate(DASHBOARD)} />
            </BoxedGroup>
          )}
          {failed && <p className="next-dialog-note" role="alert"><StatusText tone="bad">{failed}</StatusText></p>}
          <div className="next-marks">
            <Button onPress={step === 0 ? () => navigate(DASHBOARD) : w.prev} isDisabled={w.applying}>{step === 0 ? 'Cancel' : 'Back'}</Button>
            {step < MAX_STEP ? (
              <Button variant="suggested" onPress={w.next}>Next</Button>
            ) : (
              <Button variant="suggested" isPending={w.applying} isDisabled={w.appliedWarnings !== null} onPress={() => void apply()}>Save and Start</Button>
            )}
          </div>
        </>
      )}
    </>
  );
}

type Wizard = ReturnType<typeof useSetupWizard>;
type Heading = RefObject<HTMLHeadingElement | null>;

/** The heading of a step: a level-2 title that takes focus on a new step. */
function StepTitle({ heading, title, caption, captionId }: { heading: Heading; title: string; caption: string; captionId: string }) {
  return (
    <>
      <h2 ref={heading} className="kit-group__title" tabIndex={-1}>{title}</h2>
      <p id={captionId} className="next-caption">{caption}</p>
    </>
  );
}

/** One-tap values for a field: the examples the classic wizard offers. */
function Examples({ values, onPick }: { values: string[]; onPick: (v: string) => void }) {
  return (
    <PropertyRow
      label="Examples"
      below={
        <span className="next-marks">
          {values.map((v) => (
            <Button key={v} onPress={() => onPick(v)} aria-label={`Use ${v}`}>
              <span className="kit-mono">{v}</span>
            </Button>
          ))}
        </span>
      }
    />
  );
}

function PickBackend({ heading, envKind, value, onChange }: { heading: Heading; envKind: WizardState['backendKind'] | null; value: WizardState['backendKind']; onChange: (v: WizardState['backendKind']) => void }) {
  const id = useId();
  return (
    <section>
      <StepTitle heading={heading} title={SETUP_TEXT.pickTitle} caption={SETUP_TEXT.pickCaption} captionId={id} />
      {envKind && <p className="next-callout" role="status">{envBackendText(envKind)}</p>}
      <RadioRows
        label="Backend"
        value={value}
        onChange={onChange}
        options={[
          { value: 'filesystem', label: `${SETUP_TEXT.filesystemTitle} (${SETUP_TEXT.filesystemHint})`, subtitle: SETUP_TEXT.filesystemText, isDisabled: envKind !== null },
          { value: 's3', label: `${SETUP_TEXT.s3Title} (${SETUP_TEXT.s3Hint})`, subtitle: SETUP_TEXT.s3Text, isDisabled: envKind !== null },
        ]}
      />
    </section>
  );
}

function ConfigureBackend({ heading, w }: { heading: Heading; w: Wizard }) {
  const { state, update, envControl: env, errors } = w;
  const id = useId();
  const envSet = env.backendKind !== null;
  if (state.backendKind === 'filesystem') {
    return (
      <section>
        <StepTitle heading={heading} title={SETUP_TEXT.pathTitle} caption={envSet ? SETUP_TEXT.pathEnvCaption : SETUP_TEXT.pathCaption} captionId={id} />
        <BoxedGroup caption={errors.fsPath ?? SETUP_TEXT.pathHelp} captionId={`${id}-help`}>
          <EntryRow
            label="Data Directory"
            value={state.fsPath}
            onChange={(v) => update({ fsPath: v })}
            mono
            placeholder="/var/lib/deltaglider"
            isInvalid={errors.fsPath !== undefined}
            describedBy={`${id}-help`}
            isDisabled={envSet}
          />
          {!envSet && <Examples values={FS_EXAMPLES} onPick={(v) => update({ fsPath: v })} />}
        </BoxedGroup>
      </section>
    );
  }
  return (
    <section>
      <StepTitle heading={heading} title={SETUP_TEXT.s3ConnectTitle} caption={envSet ? SETUP_TEXT.s3ConnectEnvCaption : SETUP_TEXT.s3ConnectCaption} captionId={id} />
      <BoxedGroup caption={envSet ? undefined : `${SETUP_TEXT.endpointHelp} ${SETUP_TEXT.regionHelp}`}>
        <EntryRow label="Endpoint URL" value={state.s3Endpoint} onChange={(v) => update({ s3Endpoint: v })} mono placeholder="(empty = AWS S3 default)" isDisabled={envSet} />
        {!envSet && <Examples values={ENDPOINT_EXAMPLES} onPick={(v) => update({ s3Endpoint: v })} />}
        <EntryRow label="Region" value={state.s3Region} onChange={(v) => update({ s3Region: v })} mono isDisabled={envSet} />
        {!envSet && <Examples values={REGION_EXAMPLES} onPick={(v) => update({ s3Region: v })} />}
      </BoxedGroup>
      <BoxedGroup caption={`${SETUP_TEXT.accessKeyHelp} ${SETUP_TEXT.secretKeyHelp}`}>
        <EntryRow label="Access Key ID" value={state.s3AccessKey} onChange={(v) => update({ s3AccessKey: v })} mono placeholder="AKIA..." isDisabled={envSet} />
        <EntryRow
          label="Secret Access Key"
          value={state.s3SecretKey}
          onChange={(v) => update({ s3SecretKey: v })}
          mono
          password={{ showLabel: 'Show the secret access key', hideLabel: 'Hide the secret access key' }}
          isDisabled={envSet}
        />
      </BoxedGroup>
      {envSet ? (
        <p className="next-dialog-note">{SETUP_TEXT.s3EnvNote}</p>
      ) : (
        <BoxedGroup caption={errors.s3} captionId={`${id}-s3`}>
          <ActionRow label={w.testing ? 'Testing…' : 'Test Connection'} icon="server" isDisabled={!state.s3AccessKey || !state.s3SecretKey || w.testing} onPress={() => void w.runTest()} />
        </BoxedGroup>
      )}
      {w.testResult && !envSet && (
        <BoxedGroup level={3} title={testTitle(w.testResult)}>
          <PropertyRow
            label={w.testResult.success ? 'Connected' : 'Failed'}
            value={<StatusText tone={w.testResult.success ? 'ok' : 'bad'}>{w.testResult.success ? 'Passed' : 'Failed'}</StatusText>}
            below={<span role={w.testResult.success ? 'status' : 'alert'}>{testBody(w.testResult)}</span>}
          />
          {w.testResult.details && (
            <ExpanderRow title="Details">
              <PropertyRow label="Server Answer" below={w.testResult.details} mono />
            </ExpanderRow>
          )}
        </BoxedGroup>
      )}
    </section>
  );
}

function AdminStep({ heading, w }: { heading: Heading; w: Wizard }) {
  const { state, update, envControl: env, errors } = w;
  const id = useId();
  const e = errors.admin;
  const keyHelp = env.adminAccessKeyId ? undefined : SETUP_TEXT.adminKeyHelp;
  const secretHelp = env.adminSecretKey ? undefined : SETUP_TEXT.adminSecretHelp;
  return (
    <section>
      <StepTitle heading={heading} title={SETUP_TEXT.adminTitle} caption={SETUP_TEXT.adminCaption} captionId={id} />
      <BoxedGroup caption={e.keyId ?? keyHelp} captionId={`${id}-key`}>
        <EntryRow
          label="Access Key ID"
          value={state.adminAccessKeyId}
          onChange={(v) => update({ adminAccessKeyId: v })}
          mono
          placeholder="AKIA..."
          isInvalid={e.keyId !== undefined}
          describedBy={`${id}-key`}
          isDisabled={env.adminAccessKeyId}
        />
        {!env.adminAccessKeyId && <Examples values={KEY_EXAMPLES} onPick={(v) => update({ adminAccessKeyId: v })} />}
      </BoxedGroup>
      <BoxedGroup caption={e.secret ?? secretHelp} captionId={`${id}-secret`}>
        <EntryRow
          label="Secret Access Key"
          value={state.adminSecretKey}
          onChange={(v) => update({ adminSecretKey: v })}
          mono
          password={{ showLabel: 'Show the secret access key', hideLabel: 'Hide the secret access key' }}
          isInvalid={e.secret !== undefined}
          describedBy={`${id}-secret`}
          isDisabled={env.adminSecretKey}
        />
      </BoxedGroup>
      {!env.adminSecretKey && (
        <BoxedGroup caption={e.confirm ?? SETUP_TEXT.confirmHelp} captionId={`${id}-confirm`}>
          <EntryRow
            label="Confirm Secret Access Key"
            value={state.adminSecretKeyConfirm}
            onChange={(v) => update({ adminSecretKeyConfirm: v })}
            mono
            password={{ showLabel: 'Show the confirmation', hideLabel: 'Hide the confirmation' }}
            isInvalid={e.confirm !== undefined}
            describedBy={`${id}-confirm`}
          />
        </BoxedGroup>
      )}
    </section>
  );
}

function PublicStep({ heading, state, update, error }: { heading: Heading; state: WizardState; update: (p: Partial<WizardState>) => void; error?: string }) {
  const id = useId();
  return (
    <section>
      <StepTitle heading={heading} title={`${SETUP_TEXT.publicTitle} (optional)`} caption={SETUP_TEXT.publicCaption} captionId={id} />
      <RadioRows
        label="Public Bucket"
        value={state.enablePublicBucket ? 'yes' : 'no'}
        onChange={(v) => update({ enablePublicBucket: v === 'yes' })}
        options={[
          { value: 'no', label: SETUP_TEXT.publicNoTitle, subtitle: SETUP_TEXT.publicNoText },
          { value: 'yes', label: SETUP_TEXT.publicYesTitle, subtitle: SETUP_TEXT.publicYesText },
        ]}
      />
      {state.enablePublicBucket && (
        <BoxedGroup caption={error ?? SETUP_TEXT.bucketNameHelp} captionId={`${id}-name`}>
          <EntryRow
            label="Bucket Name"
            value={state.publicBucketName}
            onChange={(v) => update({ publicBucketName: v.toLowerCase().replace(/[^a-z0-9.-]/g, '') })}
            mono
            isInvalid={error !== undefined}
            describedBy={`${id}-name`}
          />
          <Examples values={BUCKET_EXAMPLES} onPick={(v) => update({ publicBucketName: v })} />
        </BoxedGroup>
      )}
    </section>
  );
}

function ReviewStep({ heading, yaml, preview }: { heading: Heading; yaml: string; preview: string }) {
  const id = useId();
  // The preview hides the secret access keys; Copy and the apply always use the full text.
  const [revealed, setRevealed] = useState(false);
  const toast = useToast();
  const copy = async () => {
    try {
      await writeClipboard(yaml);
      toast({ title: 'Setup YAML copied' });
    } catch {
      toast({ title: 'The YAML was not copied. Select it and copy it by hand' });
    }
  };
  return (
    <section>
      <StepTitle heading={heading} title={SETUP_TEXT.reviewTitle} caption={SETUP_TEXT.reviewCaption} captionId={id} />
      <pre className="next-preview-text kit-mono" tabIndex={0} role="region" aria-label="The configuration that the wizard applies">
        {revealed ? yaml : preview}
      </pre>
      <BoxedGroup>
        <ActionRow label={revealed ? 'Hide Secrets' : 'Show Secrets'} icon={revealed ? 'eyeOff' : 'eye'} onPress={() => setRevealed((v) => !v)} />
        <ActionRow label="Copy YAML" icon="copy" onPress={() => void copy()} />
      </BoxedGroup>
      <BoxedGroup title={SETUP_TEXT.nextHeading}>
        {SETUP_TEXT.nextItems.map((t) => <PropertyRow key={t} label={t} />)}
      </BoxedGroup>
    </section>
  );
}
