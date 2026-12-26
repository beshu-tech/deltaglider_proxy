import { useCallback, useState } from 'react';
import { showText } from '../displayText';
import { Input, Radio, Select } from 'antd';
import { SHARE_LIFETIMES, SHARE_UNITS, shareExpiry, shareSeconds, type ShareLifetime, type ShareUnit } from '../next/shareLinks';
import { SPACE } from './shared-styles';
import { useColors } from '../ThemeContext';

/** The choice of a classic Share: how long the link works (the lifetimes of the new interface). The dialog footer holds Cancel and Create link. */
export function useShareChoice(rawName: string) {
  const c = useColors();
  const name = showText(rawName);
  const [lifetime, setLifetime] = useState<ShareLifetime>('24h');
  const [amount, setAmount] = useState('1');
  const [unit, setUnit] = useState<ShareUnit>('hours');
  const [touched, setTouched] = useState(false);
  const picked = shareSeconds(lifetime, amount, unit);
  const error = lifetime === 'custom' && touched && 'error' in picked ? picked.error : null;
  const sentence = 'seconds' in picked ? `Anyone with the link can download “${name}” until ${shareExpiry(new Date(), picked.seconds)}` : 'From 1 second to 7 days';
  const reset = useCallback(() => {
    setLifetime('24h');
    setAmount('1');
    setUnit('hours');
    setTouched(false);
  }, []);

  const fields = (
    <div style={{ textAlign: 'left', display: 'flex', flexDirection: 'column', gap: SPACE.md }}>
      <Radio.Group
        aria-label="Link works for"
        value={lifetime}
        onChange={(e) => setLifetime(e.target.value as ShareLifetime)}
        style={{ display: 'flex', flexDirection: 'column', gap: SPACE.xs }}
        options={SHARE_LIFETIMES.map((l) => ({ value: l.value, label: l.label }))}
      />
      {lifetime === 'custom' && (
        <div style={{ display: 'flex', gap: SPACE.sm }}>
          <Input
            aria-label="Duration"
            value={amount}
            status={error ? 'error' : undefined}
            onChange={(e) => { setAmount(e.target.value); setTouched(true); }}
            onBlur={() => setTouched(true)}
            style={{ width: 100 }}
          />
          <Select aria-label="Unit" value={unit} onChange={(v) => { setUnit(v); setTouched(true); }} options={[...SHARE_UNITS]} style={{ width: 120 }} />
        </div>
      )}
      <div role={error ? 'alert' : undefined} style={{ fontSize: 13, color: error ? c.ACCENT_RED : c.TEXT_MUTED }}>{error ?? sentence}</div>
    </div>
  );
  return { fields, seconds: 'seconds' in picked ? picked.seconds : null, reset };
}
