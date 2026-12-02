#!/usr/bin/env node
// Render the brand art into public/: og-default.jpg, deltaglider-demo-poster.jpg, favicon PNGs and favicon.ico.
// Usage: node scripts/render-brand.mjs <base url of a running site>  (needs Playwright)
import { writeFile, readFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';

const pub = join(dirname(fileURLToPath(import.meta.url)), '..', 'public');
const base = process.argv[2] ?? 'http://127.0.0.1:4321';
const { chromium } = await import(process.env.PLAYWRIGHT ?? createRequire(import.meta.url).resolve('playwright'));

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1300, height: 1000 }, deviceScaleFactor: 1 });
const page = await ctx.newPage();
await page.addInitScript(() => localStorage.setItem('dgp-theme', 'light'));
await page.goto(`${base}/design/brand`, { waitUntil: 'networkidle' });
await page.evaluate(() => document.fonts.ready);
for (const [id, file] of [['og', 'og-default.jpg'], ['poster', 'deltaglider-demo-poster.jpg']]) {
  await page.locator(`#${id}`).screenshot({ path: join(pub, file), type: 'jpeg', quality: 90 });
}

const svg = await readFile(join(pub, 'favicon.svg'), 'utf8');
const png = async (size, name) => {
  const p = await ctx.newPage();
  await p.setViewportSize({ width: size, height: size });
  await p.setContent(`<body style="margin:0">${svg.replace('<svg ', `<svg width="${size}" height="${size}" `)}</body>`);
  const buf = await p.screenshot({ omitBackground: true, type: 'png' });
  await p.close();
  if (name) await writeFile(join(pub, name), buf);
  return buf;
};
await png(180, 'apple-touch-icon.png');
const ico = await png(32);
await writeFile(join(pub, 'favicon-32.png'), ico);
// A one-image ICO that wraps the 32 px PNG.
const head = Buffer.alloc(22);
head.writeUInt16LE(1, 2); head.writeUInt16LE(1, 4);
head[6] = 32; head[7] = 32; head.writeUInt16LE(1, 10); head.writeUInt16LE(32, 12);
head.writeUInt32LE(ico.length, 14); head.writeUInt32LE(22, 18);
await writeFile(join(pub, 'favicon.ico'), Buffer.concat([head, ico]));
await browser.close();
