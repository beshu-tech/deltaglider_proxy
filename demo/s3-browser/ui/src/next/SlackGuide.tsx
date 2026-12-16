import { Fragment } from 'react';
import { BoxedGroup, ExpanderRow, LinkRow, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { richParts, SLACK_APPS_URL, SLACK_GUIDE, SLACK_GUIDE_INTRO, type SlackMode, type SlackPreview } from '../slackView';
import { useCopy } from './useObjectActions';

function Rich({ text }: { text: string }) {
  return (
    <>
      {richParts(text).map((p, i) =>
        p.kind === 'bold' ? <strong key={i}>{p.text}</strong> : p.kind === 'code' ? <code key={i} className="kit-mono">{p.text}</code> : <Fragment key={i}>{p.text}</Fragment>,
      )}
    </>
  );
}

/** How to make the Slack app, for the way of posting that is chosen; the scopes copy in one press. */
export function SlackGuide({ mode }: { mode: SlackMode }) {
  const copy = useCopy();
  return (
    <BoxedGroup title="Need a Slack App?" caption={SLACK_GUIDE_INTRO}>
      <ExpanderRow title="Setup Steps">
        <ol className="next-steps">
          {SLACK_GUIDE[mode].map((step) => (
            <li key={step.title}>
              <strong>{step.title}</strong>
              {step.body && <p><Rich text={step.body} /></p>}
              {step.copy && (
                <p className="next-steps__copy">
                  {step.copy.map((v) => (
                    <Button key={v} variant="normal" onPress={() => void copy(v, `Copied ${v}`)}>{`Copy ${v}`}</Button>
                  ))}
                </p>
              )}
              {step.note && <p className="next-steps__note"><Rich text={step.note} /></p>}
            </li>
          ))}
        </ol>
      </ExpanderRow>
      <LinkRow href={SLACK_APPS_URL} title="Open the Slack App Builder" leaves="opens slack.com in a new tab" external />
    </BoxedGroup>
  );
}

/** The sample message that the settings above would post. */
export function SlackPreviewRows({ preview }: { preview: SlackPreview }) {
  return (
    <BoxedGroup title="What Lands in the Channel" caption="A sample made from the settings above. Slack draws the real message">
      <PropertyRow label="Posted As" value={preview.appName} />
      <PropertyRow label="Posted To" value={preview.posts} />
      <PropertyRow label="Message" value={`${preview.verb} in ${preview.posts}`} />
      <PropertyRow label="Object" value={`${preview.bucket} ${preview.key}`} mono />
      <PropertyRow label="Details" value={preview.detail} />
    </BoxedGroup>
  );
}
