import { useId, type ReactNode } from 'react';
import { showText } from '../displayText';
import { Button as RacButton, type ButtonProps as RacButtonProps, Tooltip as RacTooltip, TooltipTrigger } from 'react-aria-components';
import { Icon, type IconName } from './Icon';
import { useKeyboardHints } from './useKeyboardHints';

/** flat: top bar and rows; suggested / destructive: at most one per view; dangerQuiet: a destructive answer beside a suggested safe one; pill: the button of an empty state. */
type ButtonVariant = 'flat' | 'normal' | 'suggested' | 'destructive' | 'dangerQuiet' | 'pill';

const VARIANT_CLASS: Record<ButtonVariant, string> = {
  flat: 'kit-btn kit-btn--flat',
  normal: 'kit-btn kit-btn--normal',
  suggested: 'kit-btn kit-btn--suggested',
  destructive: 'kit-btn kit-btn--destructive',
  dangerQuiet: 'kit-btn kit-btn--flat kit-btn--danger-quiet',
  pill: 'kit-btn kit-btn--pill',
};

export interface ButtonProps extends Omit<RacButtonProps, 'className' | 'children'> {
  variant?: ButtonVariant;
  children: ReactNode;
  /** Why the button is disabled: read by a screen reader (its description) and shown to the mouse (a tooltip). Ignored while it is enabled. */
  reason?: string | null;
}

export function Button({ variant = 'normal', children, isPending, onPress, type, reason, ...props }: ButtonProps) {
  const reasonId = useId();
  const why = props.isDisabled && reason ? reason : undefined;
  // Pending: focus stays, presses do nothing. Not RAC's isPending: its announcement points at the button by id and outlives a dialog.
  const button = (
    <RacButton
      {...props}
      type={isPending && type === 'submit' ? 'button' : type}
      onPress={isPending ? undefined : onPress}
      aria-disabled={isPending || props['aria-disabled'] || undefined}
      aria-describedby={why ? [reasonId, props['aria-describedby']].filter(Boolean).join(' ') : props['aria-describedby']}
      data-pending={isPending || undefined}
      className={VARIANT_CLASS[variant]}
    >
      {children}
    </RacButton>
  );
  if (!why) return button;
  // A disabled button gets no pointer events: the title sits on the wrapper.
  return (
    <span className="kit-reason" title={why}>
      {button}
      <span id={reasonId} className="kit-sr-only">{why}</span>
    </span>
  );
}

/**
 * The toggle of a sidebar drawer (a bucket list, a page list): it says whether its drawer is open, so every such
 * toggle gets `aria-expanded` from here.
 */
export function DrawerToggle({ label, isOpen, onPress }: { label: string; isOpen: boolean; onPress: () => void }) {
  return <IconButton label={label} icon="side" aria-expanded={isOpen} onPress={onPress} />;
}

/** A tooltip on hover and focus; Esc hides it. `shortcut` is shown after the label. */
export function Tooltip({ label, shortcut, children }: { label: string; shortcut?: string; children: ReactNode }) {
  const hints = useKeyboardHints();
  return (
    <TooltipTrigger delay={600} closeDelay={0}>
      {children}
      <RacTooltip className="kit-tooltip" offset={6}>
        {label}
        {hints && shortcut && <kbd className="kit-tooltip__key">{shortcut}</kbd>}
      </RacTooltip>
    </TooltipTrigger>
  );
}

export interface IconButtonProps extends Omit<RacButtonProps, 'className' | 'children' | 'aria-label'> {
  /** The accessible name and the tooltip (header capitalization: "Close Details"). */
  label: string;
  icon: IconName;
  /** A visible label next to the icon (top-bar buttons only); hidden with `textHidden`. */
  text?: string;
  textHidden?: boolean;
  shortcut?: string;
}

/** An icon button: its name is the tooltip, so the two never differ. */
export function IconButton({ label: rawLabel, icon, text, textHidden, shortcut, ...props }: IconButtonProps) {
  const label = showText(rawLabel);
  const withText = text !== undefined && !textHidden;
  return (
    <Tooltip label={label} shortcut={shortcut}>
      <RacButton {...props} aria-label={withText ? undefined : label} className={withText ? 'kit-btn kit-btn--flat' : 'kit-btn kit-btn--flat kit-btn--icon'}>
        <Icon name={icon} />
        {withText && <span>{text}</span>}
      </RacButton>
    </Tooltip>
  );
}
