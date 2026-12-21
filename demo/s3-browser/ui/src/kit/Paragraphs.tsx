import { breakable } from './Breakable';

/** A text of paragraphs: a blank line (`\n\n`) in the string starts a new `<p>`. One paragraph is one `<p>`; several sit in a `div` that takes the `id`. */
export function Paragraphs({ text, className, id }: { text: string; className?: string; id?: string }) {
  const parts = text.split('\n\n');
  if (parts.length === 1) return <p id={id} className={className}>{breakable(text)}</p>;
  return (
    <div id={id} className="kit-paras">
      {parts.map((p) => (
        <p key={p} className={className}>{breakable(p)}</p>
      ))}
    </div>
  );
}
