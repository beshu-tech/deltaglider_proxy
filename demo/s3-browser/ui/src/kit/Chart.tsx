/**
 * Charts in plain SVG. The drawing is hidden from assistive technology: an
 * area chart carries a visually hidden table of its points, and a meter row
 * shows its value as text.
 */
import { StatusText, type StatusTone } from './Status';

/** One bar of a meter list: a name (and a quiet detail), a value, and its text. */
export interface Meter {
  name: string;
  value: number;
  text: string;
  detail?: string;
  /** A warn or bad value shows its state in words too. */
  tone?: StatusTone;
}

/** Meter rows for a kit-box: each bar is to scale of `max` (default: the largest value). */
export function MeterRows({ rows, max, mono }: { rows: Meter[]; max?: number; mono?: boolean }) {
  const top = max ?? Math.max(0, ...rows.map((r) => r.value));
  return (
    <>
      {rows.map((r) => (
        <div key={r.name} className="kit-row kit-meter">
          <span className="kit-row__text">
            <span className={mono ? 'kit-row__label kit-mono' : 'kit-row__label'}>{r.name}</span>
            {r.detail !== undefined && <span className="kit-row__sub">{r.detail}</span>}
          </span>
          <svg className="kit-meter__bar" viewBox="0 0 100 1" preserveAspectRatio="none" aria-hidden="true">
            <rect className="kit-meter__fill" width={top > 0 ? Math.min(100, (Math.max(0, r.value) / top) * 100) : 0} height={1} />
          </svg>
          <span className="kit-row__value">{r.tone === 'warn' || r.tone === 'bad' ? <StatusText tone={r.tone}>{r.text}</StatusText> : r.text}</span>
        </div>
      ))}
    </>
  );
}

/** One line of an area chart. `destructive` marks the bad series (misses, errors). */
export interface ChartSeries {
  name: string;
  values: number[];
  tone?: 'accent' | 'destructive';
}

const W = 100;
const H = 40;

/** The top of the scale: a round number above the largest value, so a flat line does not fill the chart. */
function scaleTop(max: number): number {
  if (max <= 0) return 1;
  const t = max * 1.2;
  const p = 10 ** Math.floor(Math.log10(t));
  const f = t / p;
  return (f <= 1 ? 1 : f <= 2 ? 2 : f <= 5 ? 5 : 10) * p;
}

/** A step line from the points: each value holds until the next one. */
function stepPath(values: number[], top: number): string {
  const x = (i: number) => (values.length > 1 ? (i / (values.length - 1)) * W : 0);
  const y = (v: number) => H - (Math.max(0, v) / top) * H;
  return values.map((v, i) => (i === 0 ? `M0 ${y(v)}` : `H${x(i)} V${y(v)}`)).join(' ');
}

/**
 * An area chart of one or more series on one scale, for a kit-box: the title
 * and the newest value of each series, the drawing, the first and the last
 * label, and a visually hidden table with every point.
 */
export function AreaChart({ title, labels, series, format }: { title: string; labels: string[]; series: ChartSeries[]; format: (n: number) => string }) {
  const top = scaleTop(Math.max(0, ...series.flatMap((s) => s.values)));
  const last = labels.length - 1;
  return (
    <figure className="kit-chart">
      <figcaption className="kit-chart__head">
        <span className="kit-chart__title">{title}</span>
        <span className="kit-chart__legend">
          {series.map((s) => (
            <span key={s.name} className="kit-chart__key" data-tone={s.tone ?? 'accent'}>
              {series.length > 1 && `${s.name} `}
              <span className="kit-chart__latest">{format(s.values[s.values.length - 1] ?? 0)}</span>
            </span>
          ))}
        </span>
      </figcaption>
      <div className="kit-chart__plot">
        <span className="kit-chart__max" aria-hidden="true">{format(top)}</span>
        <svg className="kit-chart__svg" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
          <line className="kit-chart__grid" x1={0} y1={0} x2={W} y2={0} vectorEffect="non-scaling-stroke" />
          {series.map((s) => {
            const line = stepPath(s.values, top);
            return (
              <g key={s.name} className="kit-chart__series" data-tone={s.tone ?? 'accent'}>
                <path className="kit-chart__area" d={`${line} V${H} H0 Z`} />
                <path className="kit-chart__line" d={line} vectorEffect="non-scaling-stroke" />
              </g>
            );
          })}
        </svg>
      </div>
      <div className="kit-chart__axis" aria-hidden="true">
        <span>{labels[0]}</span>
        <span>{labels[last]}</span>
      </div>
      <table className="kit-sr-only">
        <caption>{title}</caption>
        <thead>
          <tr>
            <th scope="col">Time</th>
            {series.map((s) => (
              <th key={s.name} scope="col">{s.name}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {labels.map((label, i) => (
            <tr key={i}>
              <th scope="row">{label}</th>
              {series.map((s) => (
                <td key={s.name}>{format(s.values[i] ?? 0)}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </figure>
  );
}
