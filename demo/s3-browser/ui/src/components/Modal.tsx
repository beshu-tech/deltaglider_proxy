/* eslint-disable react-refresh/only-export-components -- a component with the static dialogs of AntD */
import { Modal as AntModal, type ModalFuncProps, type ModalProps } from 'antd';
import { showTree } from '../displayText';
import { closeSentences } from '../closeSentences';

type Func = (config: ModalFuncProps) => ReturnType<typeof AntModal.confirm>;

/** The static dialogs whose `onOk` has not settled: each one waits on its action. */
const running = new Set<{ destroy: () => void }>();

/** A static dialog (`confirm`, `info`, …): its title and content show the hidden controls of a name, and its content ends in a full stop; one whose `onOk` runs is tracked. */
const shown = (open: Func): Func => (config) => {
  // `instance` is read by onOk only after open() returns.
  const instance: ReturnType<Func> = open({
    ...config,
    title: showTree(config.title),
    content: closeSentences(showTree(config.content)),
    onOk: config.onOk
      ? (...args) => {
          const result = config.onOk!(...args);
          if (result instanceof Promise) {
            running.add(instance);
            const done = () => void running.delete(instance);
            result.then(done, done);
          }
          return result;
        }
      : undefined,
  });
  return instance;
};

/** Close the static dialogs that wait on their action, and only those: the storage tick dialog replaces the one that asked for it. */
function destroyRunning(): void {
  for (const instance of [...running]) instance.destroy();
  running.clear();
}

/** THE classic dialog: the title, and the title and content of a static one, show the hidden controls of a name. The raw AntD Modal is for modalFocus.ts and the tests. */
function ModalView(props: ModalProps) {
  return <AntModal {...props} title={showTree(props.title)}>{closeSentences(props.children, false)}</AntModal>;
}

// Looked up at call time: modalFocus.ts replaces the AntD statics once at start-up.
export const Modal = Object.assign(ModalView, {
  confirm: shown((c) => AntModal.confirm(c)),
  info: shown((c) => AntModal.info(c)),
  success: shown((c) => AntModal.success(c)),
  warning: shown((c) => AntModal.warning(c)),
  error: shown((c) => AntModal.error(c)),
  destroyAll: () => AntModal.destroyAll(),
  destroyRunning,
});
