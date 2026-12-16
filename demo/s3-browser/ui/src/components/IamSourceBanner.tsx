/**
 * IamSourceBanner — one quiet line telling the operator where this
 * data lives (encrypted DB vs YAML), so "I added a user, why does
 * Copy YAML show access: {}?" never surprises anyone. The mode key
 * (access.iam_mode) rides as a hover chip, not baked into the prose.
 */
import { useColors } from '../ThemeContext';
import { DatabaseOutlined, FileTextOutlined } from '@ant-design/icons';
import type { IamMode } from '../adminApi';
import { useNavigation } from '../NavigationContext';
import { buildViewUrl } from '../urlState';
import { iamSourceNote } from '../iamSourceView';

interface Props {
  iamMode: IamMode | undefined;
  /** Set when the config (and so the mode) failed to load: editing stays off. */
  loadError?: string;
  /** "users", "groups", "OAuth providers", or "mapping rules" — used in the copy. */
  resource: string;
}

export default function IamSourceBanner({ iamMode, loadError, resource }: Props) {
  const colors = useColors();
  const { navigate } = useNavigation();
  const note = iamSourceNote(iamMode, loadError, resource);
  if (!note) return null;
  const isDeclarative = note.kind === 'declarative';
  const accent = note.kind === 'load-error' ? colors.ACCENT_RED : isDeclarative ? colors.ACCENT_AMBER : colors.ACCENT_BLUE;
  const systemHref = buildViewUrl('admin', 'system');

  return (
    <div
      role="note"
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: 8,
        padding: '8px 12px',
        marginBottom: 16,
        borderLeft: `3px solid ${accent}`,
        background: colors.BG_ELEVATED,
        borderRadius: 6,
        fontFamily: 'var(--font-ui)',
        fontSize: 13,
        color: colors.TEXT_SECONDARY,
        lineHeight: 1.5,
      }}
    >
      <span style={{ color: accent, fontSize: 14, flexShrink: 0 }} aria-hidden>
        {isDeclarative ? <FileTextOutlined /> : <DatabaseOutlined />}
      </span>
      <span>
        {note.text}
        {note.kind === 'gui' && (
          <>
            {' '}
            <a
              href={systemHref}
              // Underlined: inside running text a link must not differ by colour only (axe link-in-text-block).
              style={{ textDecoration: 'underline' }}
              onClick={(e) => {
                if (e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
                e.preventDefault();
                navigate(systemHref);
              }}
            >
              {note.linkLabel}
            </a>
            .
          </>
        )}{' '}
        {note.kind !== 'load-error' && (
          <code
            title="YAML key controlling where IAM state lives"
            style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: colors.TEXT_MUTED }}
          >
            {note.chip}
          </code>
        )}
      </span>
    </div>
  );
}
