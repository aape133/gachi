// The landing page's files are kept a year by browsers (public/_headers): a page must refer
// to the current version of each (scripts/stamp.mjs), or visitors keep the old one.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { stale, stampOfBytes, PUBLIC } from '../scripts/stamp.mjs';

// A checkout with CRLF line ends (Git on Windows) gives the same stamps as the repository's
// LF: the stylesheet, the script and the SVG pictures are text.
test('line ends do not change a stamp', () => {
  for (const path of ['/style.css', '/main.js', '/favicon.svg', '/img/asio-compatible-white.svg', '/img/vst-compatible-negative.svg']) {
    const lf = readFileSync(join(PUBLIC, path)).toString('utf8').replace(/\r\n/g, '\n');
    assert.equal(stampOfBytes(path, Buffer.from(lf.replace(/\n/g, '\r\n'))), stampOfBytes(path, Buffer.from(lf)), path);
  }
});

test('the pages carry the current stamp of every file they keep', () => {
  const pages = stale().map((s) => s.page);
  assert.deepEqual(pages, [], 'run: node scripts/stamp.mjs');
});
