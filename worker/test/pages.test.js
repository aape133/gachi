// The front page and the documentation are made by scripts/pages.mjs: they are what their
// sources would make now, and the three languages say the same things.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { made, scriptHashes, stalePages, TEXT } from '../scripts/pages.mjs';

/** The names of everything in a text file, down to the length of its lists. */
function shape(value, at = '') {
  if (Array.isArray(value)) return value.flatMap((v, i) => shape(v, `${at}[${i}]`));
  if (value && typeof value === 'object') return Object.entries(value).flatMap(([k, v]) => shape(v, `${at}.${k}`));
  return [at];
}

test('the pages are made from their sources as they stand', async () => {
  assert.deepEqual(await stalePages(), [], 'run `npm run pages`');
});

test('a browser runs the scripts written in the pages, and no others', () => {
  const pages = made().filter(([path]) => path.endsWith('.html')).map(([, text]) => text);
  const headers = readFileSync(new URL('../public/_headers', import.meta.url), 'utf8');
  const allowed = headers.match(/script-src ([^;]*);/)[1].split(' ');
  assert.deepEqual(allowed, ["'self'", ...scriptHashes(pages)]);
  // (a handler written on an element, or a javascript: link, would be stopped: there is none)
  for (const text of pages) assert.doesNotMatch(text, /<[^>]+\son[a-z]+=|href="javascript:/i);
});

test('the three languages hold the same texts', () => {
  const ko = shape(TEXT.ko);
  for (const lang of ['en', 'ja']) assert.deepEqual(shape(TEXT[lang]).sort(), [...ko].sort(), lang);
});
