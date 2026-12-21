import { Button } from '../kit/Button';
import { scanningText } from './dashboardView';

/** What a running bucket scan says and the way to stop it: the Dashboard card and the Objects screen show the same line. */
export function ScanningLine({ head, waiting, onStop }: { head: string; waiting: number; onStop: () => void }) {
  return (
    <div className="next-hero__scan next-scanning-line">
      <p role="status" className="next-hero__scanning">{scanningText(head, waiting)}</p>
      <Button onPress={onStop}>Stop Scan</Button>
    </div>
  );
}
