import { describe, expect, test } from 'vitest';
import { hasHiddenControls, showText } from '../displayText';

describe('showText marks every control that changes how a name reads', () => {
  const MARKED: [string, string][] = [
    ['\u202E', '⟨U+202E⟩'], // right-to-left override
    ['\u202D', '⟨U+202D⟩'],
    ['\u202A', '⟨U+202A⟩'],
    ['\u202B', '⟨U+202B⟩'],
    ['\u202C', '⟨U+202C⟩'],
    ['\u2066', '⟨U+2066⟩'],
    ['\u2067', '⟨U+2067⟩'],
    ['\u2068', '⟨U+2068⟩'],
    ['\u2069', '⟨U+2069⟩'],
    ['\u200E', '⟨U+200E⟩'],
    ['\u200F', '⟨U+200F⟩'],
    ['\u061C', '⟨U+061C⟩'],
    ['\u200B', '⟨U+200B⟩'], // zero-width space
    ['\u2060', '⟨U+2060⟩'],
    ['\uFEFF', '⟨U+FEFF⟩'],
    ['\u00AD', '⟨U+00AD⟩'],
    ['\u2028', '⟨U+2028⟩'],
    ['\u0007', '⟨U+0007⟩'],
    ['\r', '⟨U+000D⟩'],
    ['\u0085', '⟨U+0085⟩'],
    ['\u{E0041}', '⟨U+E0041⟩'], // a tag character
  ];
  test.each(MARKED)('%j shows as %s', (ch, shown) => {
    expect(showText(`a${ch}b`)).toBe(`a${shown}b`);
    expect(hasHiddenControls(`a${ch}b`)).toBe(true);
  });

  test('the name of the report: the override and its end show as marks, in place', () => {
    expect(showText('rtl/report \u202Eexe.txt\u202C.txt')).toBe('rtl/report ⟨U+202E⟩exe.txt⟨U+202C⟩.txt');
  });

  test.each(['releases/app.zip', 'rapport été.txt', 'مرحبا.txt', '日本語.txt', '👨‍👩‍👧.png', 'a\u200Cb', 'tab\tname', 'two\nlines', 'a b'])('%j is shown as it is', (name) => {
    expect(showText(name)).toBe(name);
    expect(hasHiddenControls(name)).toBe(false);
  });

  test('a string without a control is the same string, and the empty string stays empty', () => {
    const s = 'plain';
    expect(showText(s)).toBe(s);
    expect(showText('')).toBe('');
  });
});
