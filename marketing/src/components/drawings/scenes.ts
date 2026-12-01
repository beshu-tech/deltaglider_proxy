// The scenes of the step drawings (StepDrawing.astro): one storybook panel
// each, drawn by Scene.astro from the cast in components/storybook
// (docs/dev/storybook-characters.md). No text inside a scene: the labels are
// HTML next to it, so they stay readable on a phone and follow the theme.
export const SCENE_NAMES = [
  'bucket', 'rebuild', 'check', 'client',
  'upload', 'sort', 'encode', 'store',
  'key', 'lock', 'cipher-bucket', 'proxy',
  'pails', 'pile', 'stopwatch', 'in-place', 'barrow',
] as const;
export type SceneName = (typeof SCENE_NAMES)[number];
