import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const read = (f: string) => readFileSync(join(SRC, f), 'utf8');

// R25-5: the notice is a strip in the page flow, under the top bar; a fixed card covered the sidebar footer and the status bar.
test('every next page that has a top bar shows the notice in its flow, and neither notice is fixed', () => {
  for (const page of ['next/ObjectsPage.tsx', 'next/SettingsPage.tsx', 'next/DocsPage.tsx']) {
    expect(read(page), page).toContain('<NextProxyDownNotice />');
  }
  expect(read('next/NextFrame.tsx')).not.toContain('NextProxyDownNotice');
  for (const file of ['components/ProxyDownNotice.tsx', 'next/ProxyDownNotice.tsx']) expect(read(file), file).not.toMatch(/position:\s*'?fixed|insetInlineStart|bottom:/);
  expect(read('next/next.css')).not.toContain('.next-proxy-down');
});
