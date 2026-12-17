/**
 * The typed side of the kit's configuration (src/kit/tokens.css): the base
 * handles an application may set, and a pure function that writes them as a
 * stylesheet rule. Every other kit token derives from these in tokens.css.
 * No inline `style`: put the rule in a <style> element or a stylesheet.
 */

/** The base handles: name → custom property. */
export const KIT_HANDLES = {
  accent: '--kit-accent',
  onAccent: '--kit-on-accent',
  bg: '--kit-bg',
  surface: '--kit-surface',
  sidebar: '--kit-sidebar',
  elevated: '--kit-elevated',
  text: '--kit-text',
  textSecondary: '--kit-text-secondary',
  textMuted: '--kit-text-muted',
  border: '--kit-border',
  destructive: '--kit-destructive',
  success: '--kit-success',
  warning: '--kit-warning',
  shadow: '--kit-shadow',
  focusWidth: '--kit-focus-width',
  focusStyle: '--kit-focus-style',
  focusOffset: '--kit-focus-offset',
  font: '--kit-font',
  fontSpacing: '--kit-font-spacing',
  fontDisplay: '--kit-font-display',
  fontOptical: '--kit-font-optical',
  fontMono: '--kit-font-mono',
  radius: '--kit-radius',
} as const;

export type KitTheme = Partial<Record<keyof typeof KIT_HANDLES, string>>;

/**
 * Pure: `selector { --kit-…: value; … }` for the handles given. The selector
 * must match the root element (the default): derived tokens are computed
 * there, and dialogs and menus render outside the app element.
 */
export function kitThemeCss(theme: KitTheme, selector = ':root'): string {
  const decls = (Object.keys(KIT_HANDLES) as Array<keyof typeof KIT_HANDLES>)
    .filter((name) => theme[name] !== undefined)
    .map((name) => {
      const value = String(theme[name]).trim();
      if (value === '' || /[;{}]/.test(value)) throw new Error(`kitThemeCss: bad value for ${name}: ${JSON.stringify(theme[name])}`);
      return `${KIT_HANDLES[name]}: ${value};`;
    });
  return `${selector} { ${decls.join(' ')} }`;
}
