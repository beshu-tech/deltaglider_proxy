import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { DELTA_POSES, PIP_POSES, bodyPath, limbPath } from './sb';

const DIR = __dirname;

describe('storybook system', () => {
  it('draws every Pip pose from a complete skeleton', () => {
    for (const [name, p] of Object.entries(PIP_POSES)) {
      for (const limb of [p.backLeg, p.frontLeg, p.backArm, p.frontArm]) {
        expect(limbPath(limb), name).toMatch(/^M-?[\d.]+ -?[\d.]+ Q/);
      }
      expect(bodyPath(p.neck, p.hip), name).toMatch(/^M.* Z$/);
      // Feet on the ground (or below the seat), head above the neck.
      expect(p.head[1], name).toBeLessThan(p.neck[1]);
    }
  });

  it('starts every Delta arm at a shoulder inside the body', () => {
    for (const [name, p] of Object.entries(DELTA_POSES)) {
      expect(Math.abs(p.left[0][0]), name).toBeLessThan(26);
      expect(p.left[0][0], name).toBe(-p.right[0][0]);
    }
  });

  it('puts the think hand at the chin and the point hand out to the side', () => {
    const t = PIP_POSES.think;
    expect(Math.hypot(t.frontArm[2][0] - t.head[0], t.frontArm[2][1] - t.head[1])).toBeLessThan(32);
    expect(Math.abs(PIP_POSES.point.frontArm[2][0])).toBeGreaterThan(50);
  });

  it('draws the Delta shrug with both hands up and out', () => {
    const s = DELTA_POSES.shrug;
    expect(s.left[2][1]).toBeLessThan(s.left[1][1]);
    expect(s.right[2][0]).toBe(-s.left[2][0]);
  });

  it('puts the body between the neck and the hip', () => {
    const d = bodyPath([0, -90], [0, -36]);
    expect(d.startsWith('M-12 -90')).toBe(true);
  });

  it('reads only storybook colours', () => {
    const offenders = readdirSync(DIR)
      .filter((f) => f.endsWith('.astro') || f.endsWith('.css'))
      .flatMap((f) =>
        [...readFileSync(join(DIR, f), 'utf8').matchAll(/var\(--([a-z0-9-]+)/g)]
          .map((m) => m[1])
          .filter((v) => !v.startsWith('sb-'))
          .map((v) => `${f}: --${v}`),
      );
    expect(offenders, 'storybook art uses only the --sb-* palette').toEqual([]);
  });
});
