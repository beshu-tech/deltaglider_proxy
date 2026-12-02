// The storybook character system: one skeleton per pose, one face per mood.
// Spec: docs/dev/storybook-characters.md. Coordinates are character-local:
// the origin is the ground under the feet (for a sitting pose, the seat), y grows down.

export type Pt = readonly [number, number];
/** A limb: where it joins the body, the bend, the end (hand or foot). */
export type Limb = readonly [Pt, Pt, Pt];

/** Outline width of every inked shape. */
export const INK = 3;
/** Limb thickness inside the outline: Pip's arms and legs, Delta's legs and arms. */
export const LIMB = { pipArm: 10, pipLeg: 12, delta: 5 } as const;

export const MOODS = ['calm', 'happy', 'worried', 'panic', 'proud'] as const;
export type Mood = (typeof MOODS)[number];

export interface PipPose {
  hip: Pt;
  neck: Pt;
  head: Pt;
  /** Head tilt in degrees. */
  tilt: number;
  /** Drawn before the body. */
  backLeg: Limb;
  frontLeg: Limb;
  backArm: Limb;
  /** Drawn over the body. */
  frontArm: Limb;
  /** The loose end of the scarf, from the knot. */
  scarf: string;
  /** Something in the front hand. */
  holds?: 'mug';
}

export const PIP_POSES = {
  stand: {
    hip: [0, -36], neck: [0, -90], head: [0, -120], tilt: 0,
    backLeg: [[7, -38], [8, -20], [9, -5]],
    frontLeg: [[-7, -38], [-8, -20], [-9, -5]],
    backArm: [[14, -82], [22, -64], [24, -48]],
    frontArm: [[-14, -82], [-22, -64], [-24, -48]],
    scarf: 'M5 -86 q9 14 3 32',
  },
  push: {
    hip: [8, -36], neck: [-10, -88], head: [-18, -116], tilt: -8,
    backLeg: [[12, -38], [22, -20], [32, -5]],
    frontLeg: [[4, -38], [-10, -22], [-20, -5]],
    backArm: [[-6, -80], [-26, -80], [-46, -76]],
    frontArm: [[-14, -84], [-32, -92], [-50, -100]],
    scarf: 'M-4 -86 q18 -8 27 3 q8 9 23 1',
  },
  sit: {
    hip: [0, -8], neck: [-6, -62], head: [-10, -92], tilt: 6,
    backLeg: [[6, -4], [24, -2], [24, 26]],
    frontLeg: [[0, -6], [27, -8], [32, 22]],
    backArm: [[-12, -54], [-26, -34], [-20, -12]],
    frontArm: [[0, -52], [14, -30], [26, -44]],
    scarf: 'M-2 -60 q5 16 -2 30',
    holds: 'mug',
  },
  lift: {
    hip: [0, -36], neck: [0, -90], head: [0, -120], tilt: 0,
    backLeg: [[7, -38], [10, -20], [13, -5]],
    frontLeg: [[-7, -38], [-10, -20], [-13, -5]],
    backArm: [[14, -84], [32, -118], [18, -156]],
    frontArm: [[-14, -84], [-32, -118], [-18, -156]],
    scarf: 'M5 -86 q9 14 3 32',
  },
  present: {
    hip: [0, -36], neck: [0, -90], head: [0, -120], tilt: -4,
    backLeg: [[7, -38], [8, -20], [9, -5]],
    frontLeg: [[-7, -38], [-8, -20], [-9, -5]],
    backArm: [[14, -82], [22, -64], [24, -48]],
    frontArm: [[-14, -82], [-34, -80], [-50, -94]],
    scarf: 'M5 -86 q9 14 3 32',
  },
  cheer: {
    hip: [0, -36], neck: [0, -90], head: [0, -120], tilt: 0,
    backLeg: [[7, -38], [14, -20], [18, -5]],
    frontLeg: [[-7, -38], [-14, -20], [-18, -5]],
    backArm: [[14, -84], [28, -100], [34, -122]],
    frontArm: [[-14, -84], [-28, -100], [-34, -122]],
    scarf: 'M5 -86 q12 6 20 -5',
  },
  // Hand on the chin, head cocked: Pip weighs a trade-off.
  think: {
    hip: [0, -36], neck: [0, -90], head: [0, -120], tilt: 6,
    backLeg: [[7, -38], [8, -20], [9, -5]],
    frontLeg: [[-7, -38], [-8, -20], [-9, -5]],
    backArm: [[14, -82], [22, -64], [24, -48]],
    frontArm: [[-14, -82], [-32, -68], [-14, -97]],
    scarf: 'M5 -86 q9 14 3 32',
  },
  // One arm out to the side, towards the thing Pip shows (flip to point right).
  point: {
    hip: [0, -36], neck: [0, -90], head: [0, -120], tilt: -4,
    backLeg: [[7, -38], [8, -20], [9, -5]],
    frontLeg: [[-7, -38], [-8, -20], [-9, -5]],
    backArm: [[14, -82], [22, -64], [24, -48]],
    frontArm: [[-14, -84], [-36, -86], [-58, -92]],
    scarf: 'M5 -86 q9 14 3 32',
  },
} as const satisfies Record<string, PipPose>;
export type PipPoseName = keyof typeof PIP_POSES;

/** Delta's arms; the body and legs never move. */
export const DELTA_POSES = {
  stand: { left: [[-23, -38], [-40, -38], [-46, -24]], right: [[23, -38], [40, -38], [46, -24]] },
  carry: { left: [[-23, -38], [-36, -56], [-30, -78]], right: [[23, -38], [36, -56], [30, -78]] },
  wave: { left: [[-23, -38], [-40, -38], [-46, -24]], right: [[23, -38], [40, -50], [42, -70]] },
  hold: { left: [[-23, -38], [-40, -38], [-46, -24]], right: [[23, -38], [42, -44], [54, -58]] },
  // Both hands up and out: "it depends".
  shrug: { left: [[-23, -38], [-42, -32], [-50, -48]], right: [[23, -38], [42, -32], [50, -48]] },
} as const satisfies Record<string, { left: Limb; right: Limb }>;
export type DeltaPoseName = keyof typeof DELTA_POSES;

/** Delta is the DeltaGlider mark, doubled: the brand polygon on legs. */
export const DELTA_BODY = '-40,-16 0,-76 40,-16 16,-16 0,-40 -16,-16';
/** Where a carried slice rests: just above Delta's raised hands. */
export const DELTA_CARRY_Y = -86;

export const limbPath = ([a, b, c]: Limb): string => `M${a[0]} ${a[1]} Q${b[0]} ${b[1]} ${c[0]} ${c[1]}`;

/** Pip's pear-shaped body from the neck to the hip, as one closed path. */
export function bodyPath(neck: Pt, hip: Pt): string {
  const dx = hip[0] - neck[0];
  const dy = hip[1] - neck[1];
  const len = Math.hypot(dx, dy);
  const sin = dx / len;
  const cos = dy / len;
  // Local frame: the neck is (0, 0) and the hip is (0, len).
  const at = (x: number, y: number) => `${round(neck[0] + x * cos + y * sin)} ${round(neck[1] - x * sin + y * cos)}`;
  const l = len;
  return [
    `M${at(-12, 0)}`,
    `Q${at(0, -6)} ${at(12, 0)}`,
    `C${at(18, l * 0.45)} ${at(23, l)} ${at(15, l + 7)}`,
    `Q${at(0, l + 11)} ${at(-15, l + 7)}`,
    `C${at(-23, l)} ${at(-18, l * 0.45)} ${at(-12, 0)}`,
    'Z',
  ].join(' ');
}

const round = (n: number) => Math.round(n * 10) / 10;
