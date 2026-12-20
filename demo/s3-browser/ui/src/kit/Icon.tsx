// One symbolic set: 16 px grid, 2 px strokes, currentColor (see kit.css .kit-icon).
const PATHS = {
  menu: 'M2 4h12M2 8h12M2 12h12',
  add: 'M8 2v12M2 8h12',
  more: 'M8 3v.01M8 8v.01M8 13v.01',
  search: 'M7 2.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9M10.5 10.5 14 14',
  upload: 'M8 11V2M4.5 5.5 8 2l3.5 3.5M2 11v3h12v-3',
  next: 'm6 3 5 5-5 5',
  down: 'm3 6 5 5 5-5',
  up: 'm3 10 5-5 5 5',
  folder: 'M1.5 4v9h13V5.5H8L6.5 3h-5z',
  file: 'M3.5 1.5h6l3 3v10h-9zM9.5 1.5v3h3',
  side: 'M3 2.5h10a1.5 1.5 0 0 1 1.5 1.5v8a1.5 1.5 0 0 1-1.5 1.5H3A1.5 1.5 0 0 1 1.5 12V4A1.5 1.5 0 0 1 3 2.5zM6 2.5v11',
  close: 'm3.5 3.5 9 9M12.5 3.5l-9 9',
  copy: 'M7 5.5h5a1.5 1.5 0 0 1 1.5 1.5v5a1.5 1.5 0 0 1-1.5 1.5H7A1.5 1.5 0 0 1 5.5 12V7A1.5 1.5 0 0 1 7 5.5zM10.5 5.5v-3h-8v8h3',
  server: 'M3 2.5h10v4.5H3zM3 9h10v4.5H3zM4.5 4.75v.01M4.5 11.25v.01',
  lock: 'M4.5 7h7a1.5 1.5 0 0 1 1.5 1.5v4a1.5 1.5 0 0 1-1.5 1.5h-7A1.5 1.5 0 0 1 3 12.5v-4A1.5 1.5 0 0 1 4.5 7zM5.5 7V5a2.5 2.5 0 0 1 5 0v2',
  check: 'm3 8.5 3.5 3.5L13 4.5',
  dash: 'M3 8h10',
  objects: 'M2 4.5 8 2l6 2.5v7L8 14l-6-2.5zM2 4.5 8 7l6-2.5M8 7v7',
  dashboard: 'M2.5 13.5v-5M6.2 13.5v-9M9.8 13.5v-6M13.5 13.5v-11',
  settings: 'M8 5.8a2.2 2.2 0 1 0 0 4.4a2.2 2.2 0 1 0 0-4.4M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4',
  info: 'M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13M8 7.2v4M8 4.8v.01',
  warning: 'M8 2 1.5 13.5h13zM8 6.5v3.5M8 12v.01',
  empty: 'M2 9.5 4 3h8l2 6.5v4H2zM2 9.5h4l1 1.5h2l1-1.5h4',
  eye: 'M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8zM8 6.2a1.8 1.8 0 1 0 0 3.6a1.8 1.8 0 1 0 0-3.6',
  eyeOff: 'M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8zM2.5 2.5l11 11',
  download: 'M8 2v9M4.5 7.5 8 11l3.5-3.5M2 14h12',
  globe: 'M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13M1.5 8h13M8 1.5c-2.4 2.2-2.4 10.8 0 13M8 1.5c2.4 2.2 2.4 10.8 0 13',
  leave: 'M9.5 2.5h4v4M13.5 2.5 7.5 8.5M11.5 9.5v4h-9v-9h4',
} as const;

export type IconName = keyof typeof PATHS;

/** A decorative symbolic icon: the control that holds it carries the name. */
/**
 * The mark of a link that leaves this interface: an icon, and `note` for
 * assistive technology ("opens slack.com in a new tab"). Never colour alone.
 */
export function LeaveMark({ note }: { note: string }) {
  return (
    <>
      <Icon name="leave" />
      <span className="kit-sr-only">{` (${note})`}</span>
    </>
  );
}

export function Icon({ name, size = 'sm' }: { name: IconName; size?: 'sm' | 'lg' }) {
  return (
    <svg className={size === 'lg' ? 'kit-icon kit-icon--lg' : 'kit-icon'} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <path d={PATHS[name]} />
    </svg>
  );
}
