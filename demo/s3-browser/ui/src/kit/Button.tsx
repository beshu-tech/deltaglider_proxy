import type { ReactNode } from 'react';
import { Button as RacButton, type ButtonProps as RacButtonProps, Tooltip as RacTooltip, TooltipTrigger } from 'react-aria-components';
import { Icon, type IconName } from './Icon';

/** flat: top bar and rows; suggested / destructive: at most one per view; pill: the button of an empty state. */
type ButtonVariant = 'flat' | 'normal' | 'suggested' | 'destructive' | 'pill';

const VARIANT_CLASS: Record<ButtonVariant, string> = {
  flat: 'kit-btn kit-btn--flat',
  normal: 'kit-btn kit-btn--normal',
  suggested: 'kit-btn kit-btn--suggested',
  destructive: 'kit-btn kit-btn--destructive',
  pill: 'kit-btn kit-btn--pill',
};

export interface ButtonProps extends Omit<RacButtonProps, 'className' | 'children'> {
  variant?: ButtonVariant;
  children: ReactNode;
}

export function Button({ variant = 'normal', children, isPending, onPress, type, ...props }: ButtonProps) {
  // Pending: focus stays, presses do nothing. Not RAC's isPending: its announcement points at the button by id and outlives a dialog.
  return (
    <RacButton
      {...props}
      type={isPending && type === 'submit' ? 'button' : type}
      onPress={isPending ? undefined : onPress}
      aria-disabled={isPending || props['aria-disabled'] || undefined}
      data-pending={isPending || undefined}
      className={VARIANT_CLASS[variant]}
    >
      {children}
    </RacButton>
  );
}

/** A tooltip on hover and focus; Esc hides it. `shortcut` is shown after the label. */
export function Tooltip({ label, shortcut, children }: { label: string; shortcut?: string; children: ReactNode }) {
  return (
    <TooltipTrigger delay={600} closeDelay={0}>
      {children}
      <RacTooltip className="kit-tooltip" offset={6}>
        {label}
        {shortcut && <kbd className="kit-tooltip__key">{shortcut}</kbd>}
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
  /** The button leaves this interface: the note goes in the name and the tooltip (a top bar has no room for the mark). */
  leaves?: string;
}

/** An icon button: its name is the tooltip, so the two never differ. */
export function IconButton({ label, icon, text, textHidden, shortcut, leaves, ...props }: IconButtonProps) {
  const showText = text !== undefined && !textHidden;
  const name = leaves === undefined ? label : `${label} (${leaves})`;
  return (
    <Tooltip label={name} shortcut={shortcut}>
      <RacButton {...props} aria-label={showText ? undefined : name} className={showText ? 'kit-btn kit-btn--flat' : 'kit-btn kit-btn--flat kit-btn--icon'}>
        <Icon name={icon} />
        {showText && <span>{text}</span>}
        {showText && leaves !== undefined && <span className="kit-sr-only">{` (${leaves})`}</span>}
      </RacButton>
    </Tooltip>
  );
}
