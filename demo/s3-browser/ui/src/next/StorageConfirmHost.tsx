// The new interface's answer to a write that names storage rows, downgrades or open access: tick every one, then the write is sent again.
import { downgradeSentence, keepText } from '../encryptionDowngrade';
import { Dialog } from '../kit/Dialog';
import { BoxedGroup, CheckRow } from '../kit/BoxedList';
import { OPEN_ACCESS_TITLE, openAccessSentence } from '../openAccess';
import { storageChangeSentence, storageGroupCaption, storageGroupTitle } from '../storageChange';
import { useStorageAskHost } from '../useStorageAskHost';

const noPeriod = (sentence: string) => sentence.replace(/\.$/, '');

export function NextStorageConfirmHost() {
  const host = useStorageAskHost();
  const { ask } = host;
  return (
    <Dialog isOpen={ask !== null} onCancel={host.cancel} title="Apply the Change?" actionLabel="Apply Change" ticks onAction={host.apply} isActionDisabled={!host.allTicked}>
      {ask && (
        <>
          {ask.openAccess && (
            <BoxedGroup title={OPEN_ACCESS_TITLE} caption="Tick to apply">
              <CheckRow title={openAccessSentence(ask.openAccess)} isSelected={host.isOpenAccessTicked} onChange={host.toggleOpenAccess} />
            </BoxedGroup>
          )}
          {ask.rows.length > 0 && (
            <BoxedGroup title={storageGroupTitle(ask.rows)} caption={storageGroupCaption(ask.rows)}>
              {ask.rows.map((r) => (
                <CheckRow key={r.token} title={noPeriod(storageChangeSentence(r))} isSelected={host.isTicked(r.token)} onChange={(on) => host.toggle(r.token, on)} />
              ))}
            </BoxedGroup>
          )}
          {ask.downgrades.length > 0 && (
            <BoxedGroup title="Encryption Turns Off" caption={noPeriod(`Tick every change to apply. ${keepText(ask.downgrades, ask.rows)}`)}>
              {ask.downgrades.map((d) => (
                <CheckRow key={d.subject} title={noPeriod(downgradeSentence(d))} isSelected={host.isDowngradeTicked(d.subject)} onChange={(on) => host.toggleDowngrade(d.subject, on)} />
              ))}
            </BoxedGroup>
          )}
        </>
      )}
    </Dialog>
  );
}
