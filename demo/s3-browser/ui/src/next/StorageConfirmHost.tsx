// The new interface's answer to a write that names storage rows: tick every row, then the write is sent again.
import { downgradeSentence } from '../encryptionDowngrade';
import { Dialog } from '../kit/Dialog';
import { BoxedGroup, CheckRow } from '../kit/BoxedList';
import { storageChangeSentence, storageGroupCaption, storageGroupTitle } from '../storageChange';
import { useStorageAskHost } from '../useStorageAskHost';

const noPeriod = (sentence: string) => sentence.replace(/\.$/, '');

export function NextStorageConfirmHost() {
  const host = useStorageAskHost();
  const { ask } = host;
  return (
    <Dialog isOpen={ask !== null} onCancel={host.cancel} title="Apply the Change?" actionLabel="Apply Change" onAction={host.apply} isActionDisabled={!host.allTicked}>
      {ask && (
        <>
          <BoxedGroup title={storageGroupTitle(ask.rows)} caption={storageGroupCaption(ask.rows)}>
            {ask.rows.map((r) => (
              <CheckRow key={r.token} title={noPeriod(storageChangeSentence(r))} isSelected={host.isTicked(r.token)} onChange={(on) => host.toggle(r.token, on)} />
            ))}
          </BoxedGroup>
          {ask.downgrades.length > 0 && (
            <BoxedGroup title="Encryption Turns Off">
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
