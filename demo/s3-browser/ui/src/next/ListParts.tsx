// Parts of the Settings list pages: the filter field, a failed load, the page head.
import type { ReactNode } from 'react';
import { Button } from '../kit/Button';
import { Icon } from '../kit/Icon';
import { Placeholder } from '../kit/StatePage';
import { failureText } from './errorText';
import { leafCaption } from './settingsNav';
import { fieldSentence } from './usersView';

/** The filter of a list; the label is a sentence ("Filter groups"), the placeholder adds the ellipsis. */
export function FilterField({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  return (
    <div className="next-filter" role="search">
      <Icon name="search" />
      <input type="search" data-focus-ring="parent" aria-label={label} placeholder={`${label}…`} value={value} onChange={(e) => onChange(e.target.value)} />
    </div>
  );
}

/** A list that did not load: why, and Retry. */
export function LoadFailed({ title, error, onRetry }: { title: string; error: unknown; onRetry: () => void }) {
  return (
    <Placeholder
      icon="warning"
      title={title}
      description={fieldSentence(failureText(error, 'The proxy did not answer'))}
      action={<Button variant="pill" onPress={onRetry}>Retry</Button>}
    />
  );
}

/** The head of a list page: its title, the sidebar's description, and a Refresh button that shows a running load. */
export function ListHead({ title, path, refreshing, onRefresh, children }: { title: string; path: string; refreshing: boolean; onRefresh: () => void; children?: ReactNode }) {
  return (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>{title}</h1>
        <Button onPress={onRefresh} isPending={refreshing}>{refreshing ? 'Refreshing…' : 'Refresh'}</Button>
      </div>
      <p className="next-caption">{leafCaption(path)}</p>
      {children}
    </header>
  );
}
