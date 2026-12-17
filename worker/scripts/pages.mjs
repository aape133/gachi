// Makes the site's pages: the front page and the documentation, in three languages, from
// site/ (the pages' parts and words) and the repository's FEATURES and README files.
//
//   node scripts/pages.mjs           writes the pages into public/, stamps and all
//   node scripts/pages.mjs --check   only says whether they are current (exit 1 if not)

import { mkdirSync, readFileSync, writeFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { PUBLIC, stamped } from './stamp.mjs';
import { LANGS, SITE, at } from '../site/parts.mjs';
import { landing } from '../site/landing.mjs';
import { docs, topics } from '../site/docs.mjs';
import ko from '../site/text/ko.mjs';
import en from '../site/text/en.mjs';
import ja from '../site/text/ja.mjs';

export const TEXT = { ko, en, ja };
const PAGES = ['', 'docs/'];

function sitemap() {
  const url = (page, l) => `  <url>
    <loc>${SITE}${at(l.base, page)}</loc>
${LANGS.map((o) => `    <xhtml:link rel="alternate" hreflang="${o.lang}" href="${SITE}${at(o.base, page)}"/>`).join('\n')}
    <xhtml:link rel="alternate" hreflang="x-default" href="${SITE}${at('/', page)}"/>
  </url>`;
  return `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
${PAGES.flatMap((p) => LANGS.map((l) => url(p, l))).join('\n')}
</urlset>
`;
}

/** Every file made here: its path in public/ and its text. */
export function made() {
  const out = [['sitemap.xml', sitemap()]];
  for (const t of Object.values(TEXT)) {
    const d = topics(t), dir = t.base.slice(1);
    out.push([`${dir}index.html`, stamped(landing(t, d.features))]);
    out.push([`${dir}docs/index.html`, stamped(docs(t, d))]);
  }
  return out;
}

/** The files in public/ that are not what is made now. */
export function stalePages() {
  return made().filter(([path, text]) => {
    const file = join(PUBLIC, path);
    return !existsSync(file) || readFileSync(file, 'utf8').replace(/\r\n/g, '\n') !== text;
  });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const check = process.argv.includes('--check');
  const todo = stalePages();
  for (const [path, text] of todo) {
    if (check) { console.error(`not current: public/${path} (run: node scripts/pages.mjs)`); continue; }
    mkdirSync(dirname(join(PUBLIC, path)), { recursive: true });
    writeFileSync(join(PUBLIC, path), text);
  }
  if (!check) console.log(todo.length ? `made ${todo.map(([p]) => p).join(', ')}` : 'pages current');
  if (check && todo.length) process.exit(1);
}
