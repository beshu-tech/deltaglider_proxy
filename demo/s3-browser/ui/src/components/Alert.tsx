import { Alert as AntAlert, type AlertProps } from 'antd';
import { showNode } from '../displayText';
import { alertRole } from '../noticeRole';

/** THE classic notice box: only an error is an alert (read out at once); a warning, info or success is a status (polite). */
export function Alert(props: AlertProps) {
  return <AntAlert {...props} title={showNode(props.title)} description={showNode(props.description)} role={props.role ?? alertRole(props.type)} />;
}
