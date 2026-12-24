/* eslint-disable react-refresh/only-export-components -- a component with the static dialogs of AntD */
import { Modal as AntModal, type ModalFuncProps, type ModalProps } from 'antd';
import { showTree } from '../displayText';

type Func = (config: ModalFuncProps) => ReturnType<typeof AntModal.confirm>;

/** A static dialog (`confirm`, `info`, …): its title and content show the hidden controls of a name. */
const shown = (open: Func): Func => (config) => open({ ...config, title: showTree(config.title), content: showTree(config.content) });

/** THE classic dialog: the title, and the title and content of a static one, show the hidden controls of a name. The raw AntD Modal is for modalFocus.ts and the tests. */
function ModalView(props: ModalProps) {
  return <AntModal {...props} title={showTree(props.title)} />;
}

// Looked up at call time: modalFocus.ts replaces the AntD statics once at start-up.
export const Modal = Object.assign(ModalView, {
  confirm: shown((c) => AntModal.confirm(c)),
  info: shown((c) => AntModal.info(c)),
  success: shown((c) => AntModal.success(c)),
  warning: shown((c) => AntModal.warning(c)),
  error: shown((c) => AntModal.error(c)),
  destroyAll: () => AntModal.destroyAll(),
});
