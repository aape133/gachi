// The documentation page. Its text is not written here: it is the repository's own
// FEATURES and README files (FEATURES*.md, and four sections of README*.md), so that the
// site and the documents cannot say different things. `node scripts/pages.mjs` makes the
// pages anew after one of those files changes; the tests say so when that was forgotten.
import { readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { esc, icon, head, nav, foot, REPO } from './parts.mjs';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

// the names of the sections in the page's address (#sound): the same in every language, so
// that a link keeps its place when the language changes. In the files' order.
const FEATURES = ['rooms', 'sound', 'mixer', 'latency', 'connection', 'security', 'vst3', 'recording', 'more'];
// of the README's seven sections, the ones that help a person use the app (by place)
const README = { start: 1, warning: 2, privacy: 3 };
const README_SECTIONS = 7;

/** A file's `##` sections: the heading and the text under it. */
function sections(file) {
  const text = readFileSync(join(ROOT, file), 'utf8').replace(/\r\n/g, '\n');
  return text.split(/^## /m).slice(1).map((s) => {
    const end = s.indexOf('\n');
    return { title: s.slice(0, end).trim(), text: s.slice(end + 1).split('\n<br>\n')[0].trim() };
  });
}

/** The marks within a line: code, bold, links. `ids`: heading → section name. */
function inline(text, ids, file) {
  const kept = [];
  const keep = (html) => `\u0000${kept.push(html) - 1}\u0000`;
  const out = esc(text.replace(/`([^`]+)`/g, (_, c) => keep(`<code>${esc(c).replace(/\\/g, '\\<wbr>')}</code>`)))
    .replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, words, to) => {
      if (to.startsWith('#')) {
        const id = ids.get(to.slice(1));
        if (!id) throw new Error(`${file}: a link to a section that is not there: ${to}`);
        return `<a href="#${id}">${words}</a>`;
      }
      return `<a href="${/^https?:/.test(to) ? to : `${REPO}/blob/main/${to}`}">${words}</a>`;
    })
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  if (/\*\*|\]\(/.test(out)) throw new Error(`${file}: a mark this page cannot show: ${text.slice(0, 80)}`);
  return out.replace(/\u0000(\d+)\u0000/g, (_, i) => kept[i]); // eslint-disable-line no-control-regex
}

/** The text of a section as HTML: paragraphs, lists, numbered lists. Anything else in the
 * files is an error here, not something shown wrong. */
function html(text, ids, file) {
  return text.split(/\n{2,}/).map((b) => {
    const lines = b.split('\n');
    const all = (re) => lines.every((l) => re.test(l));
    const items = (re) => lines.map((l) => `<li>${inline(l.replace(re, ''), ids, file)}</li>`).join('\n');
    if (all(/^- /)) return `<ul>\n${items(/^- /)}\n</ul>`;
    if (all(/^\d+\. /)) return `<ol>\n${items(/^\d+\. /)}\n</ol>`;
    if (lines.length === 1 && /^\*\*[^*]+\*\*$/.test(b)) return `<h3>${inline(b.slice(2, -2), ids, file)}</h3>`;
    if (/^[#>|<`]|^\s/.test(b)) throw new Error(`${file}: a block this page cannot show: ${b.slice(0, 80)}`);
    return `<p>${inline(lines.join(' '), ids, file)}</p>`;
  }).join('\n');
}

/** The sections of the documentation in a language: name, title, summary and HTML. */
export function topics(t) {
  const features = sections(t.features), readme = sections(t.readme);
  if (features.length !== FEATURES.length) throw new Error(`${t.features}: ${features.length} sections, expected ${FEATURES.length} (site/docs.mjs names them)`);
  if (readme.length !== README_SECTIONS) throw new Error(`${t.readme}: ${readme.length} sections, expected ${README_SECTIONS} (site/docs.mjs picks from them)`);
  // (a link in the files names a heading the way GitHub does: small letters, - for a space)
  const ids = new Map(features.map((s, i) => [s.title.toLowerCase().replace(/ /g, '-'), FEATURES[i]]));
  const own = Object.fromEntries(Object.entries(README).map(([id, i]) => [id, {
    id, title: readme[i].title, summary: t.docSummary[id], html: html(readme[i].text, ids, t.readme), file: t.readme,
  }]));
  const rest = features.map((s, i) => {
    const [summary, ...body] = s.text.split(/\n{2,}/); // (the line under the heading sums it up)
    return { id: FEATURES[i], title: s.title, summary: inline(summary, ids, t.features), html: html(body.join('\n\n'), ids, t.features), file: t.features };
  });
  return { start: own.start, warning: own.warning, features: rest, privacy: own.privacy };
}

export function docs(t, d) {
  const groups = [[d.start, d.warning], d.features, [d.privacy]];
  const toc = groups.map((g, i) => `<li><p>${t.docGroups[i]}</p><ul>${g.map((s) => `<li><a href="#${s.id}">${s.title}</a></li>`).join('')}</ul></li>`).join('\n');
  const body = groups.flat().map((s) => `<section id="${s.id}">
        <div class="doc-title"><h2><a href="#${s.id}">${s.title}</a></h2><p>${s.summary}</p></div>
        <div class="doc-body">
${s.html}
        </div>
      </section>`).join('\n      ');
  return `${head(t, { page: 'docs/', title: t.docPageTitle, description: t.docDescription })}<body class="doc">
${nav(t, 'docs/')}
<main id="main" class="wrap">
  <div class="doc-head">
    <h1>${t.docTitle}</h1>
    <p>${t.docLead}</p>
    <a class="more" href="${REPO}/blob/main/${t.features}">${t.docSource}${icon.arrow}</a>
  </div>
  <div class="doc-cols">
    <nav class="toc" aria-label="${esc(t.docToc)}">
      <details open>
        <summary>${t.docToc}${icon.plus}</summary>
        <ul>
${toc}
        </ul>
      </details>
    </nav>
    <div class="doc-text">
      ${body}
    </div>
  </div>
</main>

${foot(t)}</body>
</html>
`;
}
