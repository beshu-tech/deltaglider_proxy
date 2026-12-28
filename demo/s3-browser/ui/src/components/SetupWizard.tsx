/**
 * SetupWizard — Wave 8 of the admin UI revamp plan (§8).
 *
 * A five-screen guided onboarding for fresh installs:
 *
 *   1. Pick a storage backend  (filesystem vs S3-compatible)
 *   2. Configure the backend   (path picker OR endpoint/region/creds)
 *   3. Create admin credentials (bootstrap SigV4 key pair)
 *   4. Optional public bucket  (can be skipped)
 *   5. Review + apply          (lists the changes; POSTs /config/setup)
 *
 * ## Integration
 *
 * The wizard is a dedicated panel reachable at
 * `/_/admin/setup`. On fresh installs, the Dashboard surfaces a
 * "First time? Start with the setup wizard →" banner so operators
 * are nudged toward it naturally instead of diving straight into
 * the admin nav.
 *
 * Mutations use `/config/setup`: the server sets the answers over the
 * running configuration and keeps every other setting. The operator must be
 * logged in (session-cookie auth); the wizard does NOT bypass
 * authentication.
 *
 * ## Hard rules (plan §8)
 *
 *   * No screen has more than 3 inputs.
 *   * Every input shows its default (via FormField placeholder).
 *   * Back + Next visible at all times.
 *   * Skip where legitimate.
 *   * Total time under 3 minutes.
 */
import { plainWarning } from '../next/settingWrite';
import { useState } from 'react';
import { Button, Input, Radio, Spin, Steps, Typography } from 'antd';
import { Alert } from './Alert';
import { message } from '../toast';
import {
  CloudOutlined,
  CloudServerOutlined,
  DatabaseOutlined,
  KeyOutlined,
  CheckCircleOutlined,
  ArrowLeftOutlined,
  ArrowRightOutlined,
  ApiOutlined,
} from '@ant-design/icons';
import { useColors } from '../ThemeContext';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { useCardStyles, contentColumn, CONTENT_FORM, BREAKPOINT } from './shared-styles';
import { useIsNarrow } from '../useIsNarrow';
import FormField from './FormField';
import MaskedSecretInput from './MaskedSecretInput';
import { useNavigation } from '../NavigationContext';
import { focusWhenPresent } from '../kit/focus';
import { buildViewUrl } from '../urlState';
import { type SetupEnvControl } from '../setupYaml';
import { useSetupWizard, type ReviewChanges } from '../hooks/useSetupWizard';
import { LinkifiedText } from './LinkifiedText';
import { storageChangeSentence, storageGroupNote, storageGroupTitle } from '../storageChange';
import { openAccessSentence } from '../openAccess';
import {
  adminStepErrors,
  appliedWarningsTitle,
  envBackendText,
  fsPathError,
  MAX_STEP,
  configuredText,
  nextItems,
  setupChangeLines,
  s3StepError,
  SETUP_TEXT,
  STEP_TITLES,
  testBody,
  testTitle,
  type BackendKind,
  type TestOutcome,
  type WizardState,
} from '../setupWizardView';

const { Text, Paragraph } = Typography;

interface Props {
  onComplete: () => void;
  onCancel: () => void;
  /** Raw query string (with leading `?`) for the ?step=N deep-link. */
  search?: string;
}

const STEP_ICONS = [<DatabaseOutlined key="b" />, <CloudServerOutlined key="c" />, <KeyOutlined key="a" />, <CloudOutlined key="p" />, <CheckCircleOutlined key="r" />];

export default function SetupWizard({ onComplete, onCancel, search }: Props) {
  const narrow = useIsNarrow(BREAKPOINT.phone);
  const colors = useColors();
  const { cardStyle, inputRadius } = useCardStyles();
  const { navigate } = useNavigation();
  const w = useSetupWizard({ search, goToStep: (n) => navigate(buildViewUrl('admin', 'setup', { step: String(n) })) });
  const { state, update, step, envControl } = w;

  const [failed, setFailed] = useState<string | null>(null);
  const apply = async () => {
    setFailed(null);
    const out = await w.apply();
    if (out.kind === 'failed') setFailed(out.text);
    else if (out.kind === 'done') {
      message.success('Setup complete!');
      onComplete();
      focusWhenPresent(() => document.getElementById('main-content'));
    }
  };

  const screen = (() => {
    switch (step) {
      case 0:
        return <PickBackendStep envKind={envControl.backendKind} value={state.backendKind} onChange={w.chooseBackend} />;
      case 1:
        return (
          <ConfigureBackendStep
            env={envControl}
            state={state}
            update={update}
            testing={w.testing}
            testResult={w.testResult}
            onTest={() => void w.runTest()}
            showErrors={w.showStepErrors}
            cardStyle={cardStyle}
            inputRadius={inputRadius}
          />
        );
      case 2:
        return (
          <CreateAdminStep env={envControl} state={state} update={update} showErrors={w.showStepErrors} cardStyle={cardStyle} inputRadius={inputRadius} />
        );
      case 3:
        return <OptionalPublicBucketStep state={state} update={update} error={w.errors.publicBucket} cardStyle={cardStyle} inputRadius={inputRadius} />;
      case 4:
        return <ReviewStep yaml={w.generatedYaml} preview={w.previewYaml} review={w.review} cardStyle={cardStyle} />;
      default:
        return null;
    }
  })();

  return (
    <div
      style={{
        ...contentColumn(CONTENT_FORM),
        padding: 'clamp(16px, 4vw, 32px)',
        display: 'flex',
        flexDirection: 'column',
        gap: 24,
      }}
    >
      {/* Hero */}
      <header style={{ marginBottom: 8 }}>
        <Text
          style={{
            fontSize: 13,
            fontWeight: 600,
            color: colors.ACCENT_BLUE,
            fontFamily: 'var(--font-ui)',
            display: 'block',
            marginBottom: 8,
          }}
        >
          {SETUP_TEXT.eyebrow}
        </Text>
        <h2
          style={{
            margin: 0,
            fontSize: 28,
            fontWeight: 700,
            fontFamily: 'var(--font-ui)',
            color: colors.TEXT_PRIMARY,
            letterSpacing: '-0.01em',
          }}
        >
          {SETUP_TEXT.title}
        </h2>
        <Paragraph type="secondary" style={{ fontSize: 14, marginTop: 8, marginBottom: 0, lineHeight: 1.5 }}>
          {SETUP_TEXT.intro}
        </Paragraph>
      </header>

      {w.checking ? (
        <div style={{ display: 'flex', justifyContent: 'center', padding: 32 }}>
          <Spin description={SETUP_TEXT.checking}><div style={{ padding: 24 }} /></Spin>
        </div>
      ) : w.mustConfirm ? (
        <Alert
          type="warning"
          showIcon
          title={w.checkFailed ? SETUP_TEXT.checkFailedTitle : SETUP_TEXT.configuredTitle}
          description={
            <div>
              <Paragraph style={{ marginBottom: 12 }}>{configuredText(w.checkFailed ? w.checkError : null)}</Paragraph>
              <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                <Button type="primary" onClick={onCancel}>
                  Back to the dashboard
                </Button>
                <Button onClick={w.confirmOverwrite}>
                  Start over anyway
                </Button>
              </div>
            </div>
          }
        />
      ) : (
      <>
      {/* A phone: one row of icons, with the title of the current step only, so the question stays on screen. */}
      <Steps
        current={step}
        size="small"
        orientation="horizontal"
        responsive={false}
        items={STEP_TITLES.map((title, i) => ({ title: narrow && i !== step ? undefined : title, icon: STEP_ICONS[i] }))}
      />

      <div style={{ minHeight: 320 }}>{screen}</div>

      {failed && (
        <div data-wizard-focus="failure" tabIndex={-1}>
          <Alert type="error" showIcon role="alert" title={failed} />
        </div>
      )}

      {w.appliedWarnings && (
        <div data-wizard-focus="warnings" tabIndex={-1}>
        <Alert
          type="warning"
          showIcon
          title={appliedWarningsTitle(w.appliedWarnings.length)}
          description={
            <>
              <ul style={{ margin: '4px 0 12px', paddingLeft: 16 }}>
                {w.appliedWarnings.map((warning) => <li key={warning}>{plainWarning(warning)}</li>)}
              </ul>
              <Button type="primary" onClick={onComplete}>Continue</Button>
            </>
          }
        />
        </div>
      )}

      {/* Nav */}
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          paddingTop: 12,
          borderTop: `1px solid ${colors.BORDER}`,
        }}
      >
        <Button icon={<ArrowLeftOutlined />} onClick={step === 0 ? onCancel : w.prev} disabled={w.applying}>
          {step === 0 ? 'Cancel' : 'Back'}
        </Button>
        <Text type="secondary" style={{ fontSize: 12 }}>
          Step {step + 1} of {MAX_STEP + 1}
        </Text>
        {step < MAX_STEP ? (
          <Button type="primary" icon={<ArrowRightOutlined />} onClick={w.next}>
            Next
          </Button>
        ) : (
          <Button type="primary" icon={<CheckCircleOutlined />} onClick={() => void apply()} loading={w.applying} disabled={w.appliedWarnings !== null}>
            Save and start
          </Button>
        )}
      </div>
      </>
      )}
    </div>
  );
}

// ───────────────────────────────────────────────────────────
// Steps
// ───────────────────────────────────────────────────────────

function PickBackendStep({
  envKind,
  value,
  onChange,
}: {
  envKind: BackendKind | null;
  value: BackendKind;
  onChange: (kind: BackendKind) => void;
}) {
  const colors = useColors();
  const { cardStyle } = useCardStyles();
  return (
    <div style={cardStyle}>
      <h3 data-wizard-focus="title" tabIndex={-1} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 20 }}>
        {SETUP_TEXT.pickTitle}
      </h3>
      <Text
        type="secondary"
        style={{ fontSize: 13, display: 'block', marginTop: 4, marginBottom: 16 }}
      >
        {SETUP_TEXT.pickCaption}
      </Text>
      {envKind && (
        <Alert
          type="info"
          showIcon
          style={{ marginBottom: 16 }}
          title={envBackendText(envKind)}
        />
      )}
      <Radio.Group
        aria-label={SETUP_TEXT.pickTitle}
        value={value}
        disabled={envKind !== null}
        onChange={(e) => onChange(e.target.value)}
        style={{ display: 'flex', flexDirection: 'column', gap: 12 }}
      >
        <Radio value="filesystem" style={{ alignItems: 'flex-start' }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 16 }}>
              {SETUP_TEXT.filesystemTitle}{' '}
              <span style={{ fontSize: 11, color: colors.TEXT_MUTED, fontWeight: 500 }}>
                ({SETUP_TEXT.filesystemHint})
              </span>
            </div>
            <Text type="secondary" style={{ fontSize: 12, marginTop: 2, display: 'block' }}>
              {SETUP_TEXT.filesystemText}
            </Text>
          </div>
        </Radio>
        <Radio value="s3" style={{ alignItems: 'flex-start' }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 16 }}>
              {SETUP_TEXT.s3Title}{' '}
              <span style={{ fontSize: 11, color: colors.TEXT_MUTED, fontWeight: 500 }}>
                ({SETUP_TEXT.s3Hint})
              </span>
            </div>
            <Text type="secondary" style={{ fontSize: 12, marginTop: 2, display: 'block' }}>
              {SETUP_TEXT.s3Text}
            </Text>
          </div>
        </Radio>
      </Radio.Group>
    </div>
  );
}

function ConfigureBackendStep({
  env,
  state,
  update,
  testing,
  testResult,
  onTest,
  showErrors,
  cardStyle,
  inputRadius,
}: {
  env: SetupEnvControl;
  state: WizardState;
  update: (patch: Partial<WizardState>) => void;
  testing: boolean;
  testResult: TestOutcome | null;
  onTest: () => void;
  /** Next was clicked on this incomplete step: mark what is missing. */
  showErrors: boolean;
  cardStyle: React.CSSProperties;
  inputRadius: { borderRadius: number };
}) {
  if (state.backendKind === 'filesystem') {
    const pathError = fsPathError(state.fsPath, showErrors);
    return (
      <div style={cardStyle}>
        <h3 data-wizard-focus="title" tabIndex={-1} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 20 }}>
          {SETUP_TEXT.pathTitle}
        </h3>
        <Text type="secondary" style={{ fontSize: 13, display: 'block', marginTop: 4, marginBottom: 16 }}>
          {env.backendKind !== null ? SETUP_TEXT.pathEnvCaption : SETUP_TEXT.pathCaption}
        </Text>
        <FormField
          label="Data directory"
          yamlPath="storage.backends[default].path"
          helpText={SETUP_TEXT.pathHelp}
          examples={['/var/lib/deltaglider', '/mnt/fast-nvme/dgp']}
          onExampleClick={(v) => update({ fsPath: String(v) })}
          error={pathError}
        >
          <Input
            value={state.fsPath}
            onChange={(e) => update({ fsPath: e.target.value })}
            placeholder="/var/lib/deltaglider"
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
          />
        </FormField>
      </div>
    );
  }

  // S3
  const s3Error = s3StepError(state, env, testResult?.success === true, showErrors);
  return (
    <div style={cardStyle}>
      <h3 data-wizard-focus="title" tabIndex={-1} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 20 }}>
        {SETUP_TEXT.s3ConnectTitle}
      </h3>
      <Text type="secondary" style={{ fontSize: 13, display: 'block', marginTop: 4, marginBottom: 16 }}>
        {env.backendKind !== null ? SETUP_TEXT.s3ConnectEnvCaption : SETUP_TEXT.s3ConnectCaption}
      </Text>
      <FormField
        label="Endpoint URL"
        yamlPath="storage.backends[default].endpoint"
        helpText={env.backendKind !== null ? undefined : SETUP_TEXT.endpointHelp}
        examples={[
          'https://s3.us-east-1.amazonaws.com',
          'https://minio.example.com:9000',
          'https://hel1.your-objectstorage.com',
        ]}
        onExampleClick={(v) => update({ s3Endpoint: String(v) })}
      >
        <Input
          value={state.s3Endpoint}
          onChange={(e) => update({ s3Endpoint: e.target.value })}
          placeholder="(empty = AWS S3 default)"
          style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
        />
      </FormField>
      <FormField
        label="Region"
        yamlPath="storage.backends[default].region"
        helpText={SETUP_TEXT.regionHelp}
        examples={['us-east-1', 'eu-central-1', 'hel1']}
        onExampleClick={(v) => update({ s3Region: String(v) })}
      >
        <Input
          value={state.s3Region}
          onChange={(e) => update({ s3Region: e.target.value })}
          style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
        />
      </FormField>
      <div style={{ display: 'flex', flexWrap: 'wrap', columnGap: 12 }}>
        <FormField
          style={{ flex: '1 1 220px', minWidth: 0 }}
          label="Access key ID"
          yamlPath="storage.backends[default].access_key_id"
          helpText={SETUP_TEXT.accessKeyHelp}
        >
          <Input
            value={state.s3AccessKey}
            onChange={(e) => update({ s3AccessKey: e.target.value })}
            placeholder="AKIA..."
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
          />
        </FormField>
        <FormField
          style={{ flex: '1 1 220px', minWidth: 0 }}
          label="Secret access key"
          yamlPath="storage.backends[default].secret_access_key"
          helpText={SETUP_TEXT.secretKeyHelp}
        >
          <MaskedSecretInput
            mode="new"
            placeholder=""
            value={state.s3SecretKey}
            onChange={(v) => update({ s3SecretKey: v })}
            autoComplete="new-password"
            style={{ ...inputRadius }}
          />
        </FormField>
      </div>
      {env.backendKind !== null ? (
        <Text type="secondary" style={{ fontSize: 13, display: 'block' }}>
          {SETUP_TEXT.s3EnvNote}
        </Text>
      ) : (
      <Button
        icon={<ApiOutlined />}
        onClick={onTest}
        loading={testing}
        disabled={!state.s3AccessKey || !state.s3SecretKey}
        style={{ marginTop: 12 }}
        block
      >
        Test connection
      </Button>
      )}
      {s3Error && (
        <Text type="danger" role="alert" style={{ fontSize: 12, display: 'block', marginTop: 8 }}>
          {s3Error}
        </Text>
      )}
      {testResult && env.backendKind === null && (
        <div data-wizard-focus="test-result" tabIndex={-1} style={{ marginTop: 12 }}>
        <Alert
          type={testResult.success ? 'success' : 'error'}
          showIcon
          title={testTitle(testResult)}
          description={
            testResult.success
              ? testBody(testResult)
              : (
                  <>
                    <LinkifiedText text={testResult.error ?? ''} />
                    {testResult.details && (
                      <details>
                        <summary style={{ cursor: 'pointer', fontSize: 12 }}>Details</summary>
                        <code style={{ display: 'block', fontSize: 11, overflowWrap: 'anywhere', whiteSpace: 'pre-wrap' }}>
                          {testResult.details}
                        </code>
                      </details>
                    )}
                  </>
                )
          }
        />
        </div>
      )}
    </div>
  );
}

function CreateAdminStep({
  env,
  state,
  update,
  showErrors,
  cardStyle,
  inputRadius,
}: {
  env: SetupEnvControl;
  state: WizardState;
  update: (patch: Partial<WizardState>) => void;
  /** Next was clicked on this incomplete step: mark what is missing. */
  showErrors: boolean;
  cardStyle: React.CSSProperties;
  inputRadius: { borderRadius: number };
}) {
  const errors = adminStepErrors(state, env, showErrors);
  return (
    <div style={cardStyle}>
      <h3 data-wizard-focus="title" tabIndex={-1} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 20 }}>
        {SETUP_TEXT.adminTitle}
      </h3>
      <Text type="secondary" style={{ fontSize: 13, display: 'block', marginTop: 4, marginBottom: 16 }}>
        {SETUP_TEXT.adminCaption}
      </Text>
      <FormField
        label="Access key ID"
        yamlPath="access.access_key_id"
        // Input rules describe the input; an env-controlled field has none.
        helpText={env.adminAccessKeyId ? undefined : SETUP_TEXT.adminKeyHelp}
        examples={['AKIAADMINDEVELOPER01', 'AKIAMYDGPSITEADMIN']}
        onExampleClick={(v) => update({ adminAccessKeyId: String(v) })}
        error={errors.keyId}
      >
        <Input
          value={state.adminAccessKeyId}
          onChange={(e) => update({ adminAccessKeyId: e.target.value })}
          placeholder="AKIA..."
          style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
        />
      </FormField>
      <FormField
        label="Secret access key"
        yamlPath="access.secret_access_key"
        helpText={
          env.adminSecretKey
            ? undefined
            : SETUP_TEXT.adminSecretHelp
        }
        error={errors.secret}
      >
        <MaskedSecretInput
          mode="new"
          placeholder=""
          value={state.adminSecretKey}
          onChange={(v) => update({ adminSecretKey: v })}
          autoComplete="new-password"
          style={{ ...inputRadius }}
        />
      </FormField>
      {!env.adminSecretKey && (
      <FormField label="Confirm secret access key" helpText={SETUP_TEXT.confirmHelp} error={errors.confirm}>
        <MaskedSecretInput
          mode="new"
          placeholder=""
          value={state.adminSecretKeyConfirm}
          onChange={(v) => update({ adminSecretKeyConfirm: v })}
          autoComplete="new-password"
          style={{ ...inputRadius }}
        />
      </FormField>
      )}
    </div>
  );
}

function OptionalPublicBucketStep({
  state,
  update,
  error,
  cardStyle,
  inputRadius,
}: {
  state: WizardState;
  update: (patch: Partial<WizardState>) => void;
  error?: string;
  cardStyle: React.CSSProperties;
  inputRadius: { borderRadius: number };
}) {
  return (
    <div style={cardStyle}>
      <h3 data-wizard-focus="title" tabIndex={-1} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 20 }}>
        {SETUP_TEXT.publicTitle} <Text type="secondary" style={{ fontSize: 16, fontWeight: 400 }}>(optional)</Text>
      </h3>
      <Text type="secondary" style={{ fontSize: 13, display: 'block', marginTop: 4, marginBottom: 16 }}>
        {SETUP_TEXT.publicCaption}
      </Text>
      <Radio.Group
        aria-label={SETUP_TEXT.publicTitle}
        value={state.enablePublicBucket ? 'yes' : 'no'}
        onChange={(e) => update({ enablePublicBucket: e.target.value === 'yes' })}
        style={{ display: 'flex', flexDirection: 'column', gap: 8, marginBottom: 16 }}
      >
        <Radio value="no">
          <span style={{ fontWeight: 600 }}>{SETUP_TEXT.publicNoTitle}</span>
          <Text type="secondary" style={{ fontSize: 12, display: 'block' }}>
            {SETUP_TEXT.publicNoText}
          </Text>
        </Radio>
        <Radio value="yes">
          <span style={{ fontWeight: 600 }}>{SETUP_TEXT.publicYesTitle}</span>
          <Text type="secondary" style={{ fontSize: 12, display: 'block' }}>
            {SETUP_TEXT.publicYesText}
          </Text>
        </Radio>
      </Radio.Group>
      {state.enablePublicBucket && (
        <FormField
          label="Bucket name"
          yamlPath="storage.buckets.<name>"
          helpText={SETUP_TEXT.bucketNameHelp}
          examples={['docs', 'releases', 'public-assets']}
          onExampleClick={(v) => update({ publicBucketName: String(v) })}
          error={error}
        >
          <Input
            value={state.publicBucketName}
            onChange={(e) =>
              update({
                publicBucketName: e.target.value.toLowerCase().replace(/[^a-z0-9.-]/g, ''),
              })
            }
            style={{ ...inputRadius, fontFamily: 'var(--font-mono)', fontSize: 13 }}
          />
        </FormField>
      )}
    </div>
  );
}

function ReviewStep({ yaml, preview, review, cardStyle }: { yaml: string; preview: string; review: ReviewChanges; cardStyle: React.CSSProperties }) {
  const colors = useColors();
  const { copy, copied } = useCopyToClipboard();
  // Copy takes the text that shows: the secret keys only while they are revealed.
  const [revealed, setRevealed] = useState(false);
  const shown = revealed ? yaml : preview;
  return (
    <div style={cardStyle}>
      <h3 data-wizard-focus="title" tabIndex={-1} style={{ margin: 0, fontFamily: 'var(--font-ui)', fontSize: 20 }}>
        {SETUP_TEXT.reviewTitle}
      </h3>
      <Text type="secondary" style={{ fontSize: 13, display: 'block', marginTop: 4, marginBottom: 16 }}>
        {SETUP_TEXT.reviewCaption}
      </Text>
      <ReviewChangesList review={review} />
      <Text type="secondary" style={{ fontSize: 12, display: 'block', marginBottom: 8 }}>
        {SETUP_TEXT.partialYamlNote}
      </Text>
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, justifyContent: 'flex-end', marginBottom: 8 }}>
        <Button size="small" aria-pressed={revealed} onClick={() => setRevealed((v) => !v)}>
          {revealed ? 'Hide secrets' : 'Show secrets'}
        </Button>
        <Button
          size="small"
          onClick={() => {
            void copy(shown, { successMessage: 'Copied setup YAML to clipboard', resetMs: 1500 });
          }}
        >
          {copied ? 'Copied!' : 'Copy'}
        </Button>
      </div>
      <pre
        tabIndex={0}
        aria-label="The configuration that the wizard applies"
        style={{
          margin: 0,
          padding: 16,
          background: colors.BG_ELEVATED,
          border: `1px solid ${colors.BORDER}`,
          borderRadius: 10,
          fontFamily: 'var(--font-mono)',
          fontSize: 12,
          lineHeight: 1.6,
          color: colors.TEXT_SECONDARY,
          maxHeight: 400,
          overflow: 'auto',
        }}
      >
        {shown}
      </pre>
      {!revealed && (
        <Text type="secondary" style={{ fontSize: 12, display: 'block', marginTop: 8 }}>
          {SETUP_TEXT.copyNote}
        </Text>
      )}
      <Alert
        type="info"
        showIcon
        style={{ marginTop: 12 }}
        title={SETUP_TEXT.nextHeading}
        description={
          <ul style={{ margin: 0, paddingLeft: 16, fontSize: 13, lineHeight: 1.6 }}>
            {nextItems(review.kind === 'ready' ? review.bootstrapKeysSign : undefined).map((t) => <li key={t}>{t}</li>)}
          </ul>
        }
      />
    </div>
  );
}

/** The Review step's list of what the apply changes, from the server's dry run. */
function ReviewChangesList({ review }: { review: ReviewChanges }) {
  if (review.kind === 'checking') {
    return <Text type="secondary" role="status" style={{ display: 'block', marginBottom: 12 }}>{SETUP_TEXT.changesChecking}</Text>;
  }
  if (review.kind === 'failed') {
    return <Alert type="error" showIcon role="alert" style={{ marginBottom: 12 }} title={<LinkifiedText text={review.text} />} />;
  }
  const lines = setupChangeLines(review.changes);
  return (
    <>
    <Alert
      type="info"
      showIcon
      style={{ marginBottom: 12 }}
      title={SETUP_TEXT.changesTitle}
      description={
        lines.length === 0 ? SETUP_TEXT.changesNone : (
          <ul aria-label={SETUP_TEXT.changesTitle} style={{ margin: 0, paddingLeft: 16, fontSize: 13, lineHeight: 1.6 }}>
            {lines.map((t) => <li key={t}>{t}</li>)}
          </ul>
        )
      }
    />
    {review.openAccess && (
      <Alert
        type="warning"
        showIcon
        style={{ marginBottom: 12 }}
        title="Access without a key"
        description={<Text>Apply asks you to tick this change. {openAccessSentence(review.openAccess)}.</Text>}
      />
    )}
    {review.storage.length > 0 && (
      <Alert
        type="warning"
        showIcon
        style={{ marginBottom: 12 }}
        title={storageGroupTitle(review.storage)}
        description={
          <>
            <Text>Apply asks you to tick each change. {storageGroupNote(review.storage)}.</Text>
            <ul aria-label={storageGroupTitle(review.storage)} style={{ margin: 0, paddingLeft: 16, fontSize: 13, lineHeight: 1.6 }}>
              {review.storage.map((c) => <li key={c.token}>{storageChangeSentence(c)}</li>)}
            </ul>
          </>
        }
      />
    )}
    </>
  );
}
