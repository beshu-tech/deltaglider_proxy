/** Pure helpers of the kit's charts (src/kit/Chart.tsx). */
import type { ChartSeries } from './Chart';

/** Pure: each series' values added to the ones before it (the tops of a stacked chart). */
export function stackSeries(series: ChartSeries[]): ChartSeries[] {
  let sum: number[] = [];
  return series.map((s) => {
    sum = s.values.map((v, i) => Math.max(0, v) + (sum[i] ?? 0));
    return { ...s, values: sum };
  });
}

/** Pure: the circumference share of a ring, 0–100, from a value of 0–1 (NaN and out-of-range values are clamped). */
export function ringShare(value: number): number {
  return Number.isFinite(value) ? Math.min(100, Math.max(0, value * 100)) : 0;
}
