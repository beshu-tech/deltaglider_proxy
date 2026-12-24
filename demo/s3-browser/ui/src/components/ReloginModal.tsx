import { Input, Typography } from 'antd';
import { Modal } from './Modal';
import { RELOGIN_TEXT, useRelogin } from '../hooks/useRelogin';
import PlainErrorAlert from './PlainErrorAlert';
import MaskedSecretInput from './MaskedSecretInput';

/**
 * The "sign in again" prompt for an admin session that expired mid-edit
 * (see sessionRelogin.ts). The page, and every unsaved edit on it, stays
 * where it is; the request that got the 401 runs again after the sign-in.
 */
export default function ReloginModal() {
  const r = useRelogin();
  const { form } = r;
  const signIn = () => void r.signIn();

  return (
    <Modal
      open={r.open}
      title={RELOGIN_TEXT.title}
      okText="Sign in"
      cancelText="Cancel"
      onOk={signIn}
      onCancel={r.cancel}
      confirmLoading={r.busy}
      mask={{ closable: false }}
      // R3-24: the first field takes focus, not the dialog frame.
      afterOpenChange={(open) => {
        if (open) document.getElementById(r.keys ? 'relogin-ak' : 'relogin-pw')?.focus();
      }}
      destroyOnHidden
    >
      <Typography.Paragraph type="secondary" style={{ fontSize: 13 }}>
        {RELOGIN_TEXT.intro}
      </Typography.Paragraph>
      <form onSubmit={(e) => { e.preventDefault(); signIn(); }}>
        {r.keys ? (
          <>
            <label htmlFor="relogin-ak" style={{ display: 'block', fontSize: 12, marginBottom: 4 }}>Access key ID</label>
            <Input id="relogin-ak" value={form.accessKey} onChange={(e) => form.setAccessKey(e.target.value)} autoComplete="username" style={{ marginBottom: 12 }} />
            <label htmlFor="relogin-sk" style={{ display: 'block', fontSize: 12, marginBottom: 4 }}>Secret access key</label>
            <MaskedSecretInput mode="new" placeholder="" id="relogin-sk" value={form.secretKey} onChange={form.setSecretKey} autoComplete="current-password" />
          </>
        ) : (
          <>
            <label htmlFor="relogin-pw" style={{ display: 'block', fontSize: 12, marginBottom: 4 }}>Admin password</label>
            <MaskedSecretInput mode="new" placeholder="" id="relogin-pw" value={form.password} onChange={form.setPassword} autoComplete="current-password" />
          </>
        )}
        {/* Enter submits the form. */}
        <button type="submit" hidden aria-hidden="true" tabIndex={-1} />
      </form>
      {r.error && <PlainErrorAlert error={r.error} style={{ marginTop: 12 }} />}
    </Modal>
  );
}
