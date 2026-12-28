/**
 * Charts in plain SVG. The drawing is hidden from assistive technology: an
 * area chart carries a visually hidden table of its points (in a hidden div: a table keeps its min-content width), and a meter row
 * shows its value as text.
 */
import type { ReactNode } from 'react';
import { Link } from 'react-aria-components';
import { ringShare, stackSeries } from './chartLogic';
import { StatusText, type StatusTone } from './Status';

/** One bar of a meter list: a name (and a quiet detail), a value, and its text. */
export interface Meter {
  name: string;
  /** The whole name when `name` is short for it: a tooltip and screen-reader text. */
  fullName?: string;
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
            <span className={mono ? 'kit-row__label kit-mono' : 'kit-row__label'} title={r.fullName}>
              {r.name}
              {r.fullName !== undefined && <span className="kit-sr-only">{` (${r.fullName})`}</span>}
            </span>
            {r.detail !== undefined && <span className="kit-row__sub">{r.detail}</span>}
          </span>
          <svg className="kit-meter__bar" viewBox="0 0 100 1" preserveAspectRatio="none" aria-hidden="true">
            <rect className="kit-meter__fill" data-tone={r.tone} width={top > 0 ? Math.min(100, (Math.max(0, r.value) / top) * 100) : 0} height={1} />
          </svg>
          <span className="kit-row__value">{r.tone === 'warn' || r.tone === 'bad' ? <StatusText tone={r.tone}>{r.text}</StatusText> : r.text}</span>
        </div>
      ))}
    </>
  );
}

/** The colour of a series: the accent, or a state (warning: client errors; destructive: misses, server errors). */
export type ChartTone = 'accent' | 'warning' | 'destructive';

/** One line of an area chart. */
export interface ChartSeries {
  name: string;
  values: number[];
  tone?: ChartTone;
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
export function AreaChart({ title, labels, series, format, stacked, titleHidden }: { title: string; labels: string[]; series: ChartSeries[]; format: (n: number) => string; stacked?: boolean; titleHidden?: boolean }) {
  // Stacked: each series is drawn at its running sum, widest first, so the first series lies on the base line.
  const drawn = stacked ? stackSeries(series).reverse() : series;
  const top = scaleTop(Math.max(0, ...drawn.flatMap((s) => s.values)));
  const last = labels.length - 1;
  return (
    <figure className="kit-chart">
      <figcaption className="kit-chart__head">
        <span className={titleHidden ? 'kit-sr-only' : 'kit-chart__title'}>{title}</span>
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
          {drawn.map((s) => {
            const line = stepPath(s.values, top);
            return (
              <g key={s.name} className="kit-chart__series" data-tone={s.tone ?? 'accent'} data-stacked={stacked || undefined}>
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
      <div className="kit-sr-only">
        <table>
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
      </div>
    </figure>
  );
}

/**
 * A card of the dashboard grid: a heading, the content, and a quiet caption;
 * `wide` spans two columns where there is room; `list` holds kit rows edge to edge.
 */
export function Card({ title, caption, action, wide, list, level = 2, children }: { title: string; caption?: ReactNode; action?: ReactNode; wide?: boolean; list?: boolean; level?: 2 | 3; children: ReactNode }) {
  const Title = level === 2 ? 'h2' : 'h3';
  return (
    <section className="kit-card" data-wide={wide || undefined} data-list={list || undefined}>
      <div className="kit-card__head">
        <Title className="kit-card__title">{title}</Title>
        {action}
      </div>
      {list ? <div className="kit-card__list">{children}</div> : children}
      {caption !== undefined && <p className="kit-card__caption">{caption}</p>}
    </section>
  );
}

/** The grid of cards: as many columns as fit, one on a phone. */
export function CardGrid({ children }: { children: ReactNode }) {
  return <div className="kit-cards">{children}</div>;
}

/** A figure of a stat tile: the name, the big value, a quiet line, and a sparkline at the foot. */
export function StatTile({ title, value, detail, tone, children }: { title: string; value: string; detail?: ReactNode; tone?: StatusTone; children?: ReactNode }) {
  return (
    <section className="kit-tile">
      <h3 className="kit-tile__title">{title}</h3>
      <p className="kit-tile__value">{tone === 'warn' || tone === 'bad' ? <StatusText tone={tone}>{value}</StatusText> : value}</p>
      {detail !== undefined && <p className="kit-tile__detail">{detail}</p>}
      {children}
    </section>
  );
}

/** A small step area of the newest values for a tile; `summary` is its text for a screen reader. */
export function Sparkline({ values, tone = 'accent', summary }: { values: number[]; tone?: ChartTone; summary: string }) {
  const top = scaleTop(Math.max(0, ...values));
  const line = stepPath(values, top);
  return (
    <div className="kit-spark">
      <svg className="kit-spark__svg" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
        <g className="kit-chart__series" data-tone={tone}>
          <path className="kit-chart__area" d={`${line} V${H} H0 Z`} />
          <path className="kit-chart__line" d={line} vectorEffect="non-scaling-stroke" />
        </g>
      </svg>
      <span className="kit-sr-only">{summary}</span>
    </div>
  );
}

/** A ring of one share (0–1): the arc in the accent, the rest the track; the centre holds the value in words. `quiet`: no share to show, a thin track. */
export function Ring({ value, size = 'lg', quiet, children }: { value: number; size?: 'lg' | 'sm'; quiet?: boolean; children: ReactNode }) {
  const share = quiet ? 0 : ringShare(value);
  return (
    <div className="kit-ring" data-size={size} data-quiet={quiet || undefined}>
      <svg className="kit-ring__svg" viewBox="0 0 100 100" aria-hidden="true">
        <circle className="kit-ring__track" cx={50} cy={50} r={42} pathLength={100} />
        {share > 0 && <circle className="kit-ring__arc" cx={50} cy={50} r={42} pathLength={100} strokeDasharray={`${share} 100`} />}
      </svg>
      <div className="kit-ring__centre">{children}</div>
    </div>
  );
}

/** A legend of the parts of a split bar: a swatch and a name each. */
export function ChartLegend({ items }: { items: { name: string; tone: 'accent' | 'soft' }[] }) {
  return (
    <ul className="kit-legend">
      {items.map((i) => (
        <li key={i.name} className="kit-legend__item" data-tone={i.tone}>{i.name}</li>
      ))}
    </ul>
  );
}

/** One row of a split bar list: the parts (first solid, then soft) fill the bar together. */
export interface SplitBar {
  name: string;
  parts: [number, number];
  text: string;
  detail?: string;
}

/** Split bars for a card: every bar is its own whole (100%), so the bars compare the shares; the sizes are in the text. */
export function SplitBarRows({ rows }: { rows: SplitBar[] }) {
  return (
    <ul className="kit-splits">
      {rows.map((r) => {
        const whole = Math.max(0, r.parts[0]) + Math.max(0, r.parts[1]);
        const pct = (n: number) => (whole > 0 ? (Math.max(0, n) / whole) * 100 : 0);
        return (
          <li key={r.name} className="kit-split">
            <span className="kit-split__name">{r.name}</span>
            <span className="kit-split__text">{r.text}</span>
            <svg className="kit-split__bar" viewBox="0 0 100 1" preserveAspectRatio="none" aria-hidden="true">
              <rect className="kit-split__part" data-tone="accent" width={pct(r.parts[0])} height={1} />
              <rect className="kit-split__part" data-tone="soft" x={pct(r.parts[0])} width={pct(r.parts[1])} height={1} />
            </svg>
            {r.detail !== undefined && <span className="kit-split__detail">{r.detail}</span>}
          </li>
        );
      })}
    </ul>
  );
}

/** One column of a histogram. */
export interface Column {
  label: string;
  value: number;
}

/** A histogram for a card: accent columns to scale of the largest, the first and the last label under them, and a hidden table. */
export function Columns({ title, columns, format }: { title: string; columns: Column[]; format: (n: number) => string }) {
  const top = Math.max(0, ...columns.map((c) => c.value));
  const n = Math.max(1, columns.length);
  const gap = 0.12;
  return (
    <figure className="kit-columns">
      <svg className="kit-columns__svg" viewBox={`0 0 ${n} 1`} preserveAspectRatio="none" aria-hidden="true">
        {columns.map((c, i) => {
          const h = top > 0 ? Math.max(0, c.value) / top : 0;
          return <rect key={c.label} className="kit-columns__bar" x={i + gap} width={1 - 2 * gap} y={1 - h} height={h} />;
        })}
      </svg>
      <div className="kit-chart__axis" aria-hidden="true">
        <span>{columns[0]?.label}</span>
        <span>{columns[columns.length - 1]?.label}</span>
      </div>
      <div className="kit-sr-only">
        <table>
          <caption>{title}</caption>
          <thead>
            <tr>
              <th scope="col">Range</th>
              <th scope="col">Count</th>
            </tr>
          </thead>
          <tbody>
            {columns.map((c) => (
              <tr key={c.label}>
                <th scope="row">{c.label}</th>
                <td>{format(c.value)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </figure>
  );
}

/** A row of status chips: a name with the state in words; a chip with `href` opens its page. */
export function StatusChips({ chips }: { chips: { name: string; tone: StatusTone; text: string; href?: string }[] }) {
  return (
    <div className="kit-chips">
      {chips.map((c) => {
        const body = (
          <>
            <span className="kit-chip__name" title={c.name}>{c.name}</span>
            <StatusText tone={c.tone}>{c.text}</StatusText>
          </>
        );
        return c.href ? (
          <Link key={c.name} className="kit-chip" href={c.href}>{body}</Link>
        ) : (
          <span key={c.name} className="kit-chip">{body}</span>
        );
      })}
    </div>
  );
}
