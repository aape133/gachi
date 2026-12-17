// The front page, in one language (`t`: site/text/<language>.mjs). `topics` are the sections
// of the documentation (site/docs.mjs), for the list that leads to it.
import { esc, icon, head, nav, foot, getApp, columns, wave, qr, PEOPLE, SITE, LATEST } from './parts.mjs';

const SIZES = '(max-width: 1176px) calc(100vw - 56px), 1120px';
const shot = (view, t, theme) => `/img/${view}-${t.lang}-${theme}`;
const srcset = (view, t, theme) => `${shot(view, t, theme)}-1280.webp 1280w, ${shot(view, t, theme)}.webp 2560w`;

/** One view of the app, in both themes (the styles show one; the other is not fetched). */
function view(t, name, first) {
  const alt = esc(t.views[name][1]);
  const img = (theme) => `<img class="on-${theme}" src="${shot(name, t, theme)}-1280.webp" srcset="${srcset(name, t, theme)}" sizes="${SIZES}" width="2560" height="1600" alt="${alt}" loading="lazy" decoding="async"${first ? ' fetchpriority="high"' : ''}>`;
  return `<div class="view" role="tabpanel" id="view-${name}" aria-labelledby="tab-${name}"${first ? '' : ' hidden'}>${img('dark')}${img('light')}</div>`;
}

/** Four people's PCs, each joined to each, and the server that stands apart. */
function mesh(t) {
  const at = [[68, 128], [332, 128], [68, 300], [332, 300]];
  const colors = [PEOPLE[0], PEOPLE[1], PEOPLE[2], PEOPLE[3]];
  let lines = '', dots = '';
  for (let a = 0; a < 4; a++) for (let b = a + 1; b < 4; b++) {
    const [x1, y1] = at[a], [x2, y2] = at[b];
    lines += `<path class="link" d="M${x1} ${y1}L${x2} ${y2}"/>`;
    const len = Math.round(Math.hypot(x2 - x1, y2 - y1));
    const go = (from, d, c, delay) => `<path class="pulse" style="--len:${len};--c:${c};--d:-${delay}s" d="${d}" data-from="${from}"/>`;
    dots += go(a, `M${x1} ${y1}L${x2} ${y2}`, colors[a], ((a * 7 + b * 3) % 10) / 5) + go(b, `M${x2} ${y2}L${x1} ${y1}`, colors[b], ((a * 5 + b * 9) % 10) / 5);
  }
  const seats = at.map(([x, y], i) => `<g transform="translate(${x} ${y})"><rect class="seat" x="-62" y="-31" width="124" height="62" rx="14"/><rect x="-62" y="-31" width="124" height="62" rx="14" fill="${colors[i]}" opacity=".16"/><rect x="-50" y="-13" width="4" height="26" rx="2" fill="${colors[i]}"/><text x="-38" y="-2" class="name">${t.direct.people[i][0]}</text><text x="-38" y="15" class="part">${t.direct.people[i][1]}</text></g>`).join('');
  return `<svg class="mesh" viewBox="0 8 400 330" role="img" aria-label="${esc(t.direct.alt)}">
          <path class="apart" d="M200 66V108"/>
          <g transform="translate(200 40)"><rect class="server" x="-104" y="-28" width="208" height="54" rx="27"/><text y="-4" class="name far" text-anchor="middle">${t.direct.server}</text><text y="15" class="part far" text-anchor="middle">${t.direct.serverNote}</text></g>
          ${lines}${dots}${seats}
        </svg>`;
}

/** The app's own way of showing a person's delay. */
function delay(t) {
  const d = t.delay, sum = d.rows.reduce((n, r) => n + r[1], 0);
  return `<div class="card-ui delay">
          <div class="delay-who"><i></i><div><b>${d.who}</b><span>${d.path}</span></div></div>
          <div class="delay-sum"><b>${sum.toFixed(1)}</b> ms<em>${d.good}</em></div>
          <div class="delay-bar" aria-hidden="true">${d.rows.map((r, i) => `<i class="p${i}" style="flex-grow:${r[1]}"></i>`).join('')}</div>
          <dl>${d.rows.map((r, i) => `<div><dt><i class="p${i}" aria-hidden="true"></i>${r[0]}</dt><dd>${r[1].toFixed(1)} ms</dd></div>`).join('')}</dl>
        </div>`;
}

function lock(t) {
  return `<div class="card-ui lock">
          <p class="lab">${t.lock.code}</p>
          <p class="digits">${['9346', '7256', '0616', '8844'].map((g) => `<span>${g}</span>`).join('')}</p>
          <ul aria-hidden="true">${t.direct.people.map((p, i) => `<li style="--c:${PEOPLE[i]}"><i></i>${p[0]}${icon.check}</li>`).join('')}</ul>
          <p class="note">${t.lock.note}</p>
        </div>`;
}

const wide = (t, part, picture, ground, to) => `<article class="wide-card">
        <div class="panel ${ground}">${picture}</div>
        <div class="words">
          <h3>${t[part].title}</h3>
          <p>${t[part].text}</p>
          <a class="more" href="${t.base}docs/#${to}">${t[part].more}${icon.arrow}</a>
        </div>
      </article>`;

const small = (t, part, picture, ground) => `<article class="small-card">
        <div class="panel ${ground}">${picture}</div>
        <div class="words"><h3>${t[part].title}</h3><p>${t[part].text}</p></div>
      </article>`;

const code = (t) => `<div class="card-ui code">
          <p class="lab">${t.code.label}</p>
          <p class="tiles" aria-label="K7M Q2X">${[...'K7M'].map((c) => `<span>${c}</span>`).join('')}<i></i>${[...'Q2X'].map((c) => `<span>${c}</span>`).join('')}</p>
          <div class="code-more">${qr()}<p>gachi.band/j/<wbr><span>K7M-Q2X</span></p></div>
        </div>`;

const metro = (t) => `<div class="card-ui metro">
          <p class="lab">${t.metro.label}</p>
          <p class="bpm"><b>120</b> BPM<span>4/4</span></p>
          <div class="beats" aria-hidden="true"><i></i><i></i><i></i><i></i></div>
          <ul aria-hidden="true">${t.direct.people.map((p, i) => `<li style="--c:${PEOPLE[i]}">${p[0]}<i></i></li>`).join('')}</ul>
        </div>`;

const record = (t) => `<div class="card-ui record"><ul>${t.record.files.map((f, i) => `<li style="--c:${i < 3 ? PEOPLE[i + 1] : 'var(--ui-ink)'}"><p>${f}<span>.wav</span></p>${wave(i + 1)}</li>`).join('')}</ul></div>`;

export function landing(t, topics) {
  const ld = {
    '@context': 'https://schema.org',
    '@graph': [
      { '@type': 'WebSite', name: 'gachi', url: SITE + t.base, inLanguage: t.lang },
      {
        '@type': 'SoftwareApplication', name: 'gachi', alternateName: t.alternateName, description: t.about,
        applicationCategory: 'MultimediaApplication', operatingSystem: 'Windows 10, Windows 11',
        url: SITE + t.base, downloadUrl: LATEST, license: 'https://www.gnu.org/licenses/gpl-3.0.html',
        isAccessibleForFree: true, offers: { '@type': 'Offer', price: '0', priceCurrency: t.currency },
      },
    ],
  };
  const preload = ['dark', 'light'].map((theme) => `<link rel="preload" as="image" href="${shot('mixer', t, theme)}-1280.webp" imagesrcset="${srcset('mixer', t, theme)}" imagesizes="${SIZES}" media="(prefers-color-scheme: ${theme})" fetchpriority="high">\n`).join('');
  const views = Object.keys(t.views);

  return `${head(t, { page: '', title: t.title, description: t.description, extra: `${preload}<script type="application/ld+json">\n${JSON.stringify(ld, null, 2)}\n</script>\n` })}<body>
${nav(t, '')}
<main id="main">
  <section class="hero">
    <div class="sky" aria-hidden="true">${columns()}</div>
    <div class="wrap hero-in">
      <h1>${t.h1.map((l) => `<span>${l}</span>`).join(' ')}</h1>
      <p class="lead">${t.lead}</p>
      ${getApp(t, `<a class="btn glass" href="${t.base}docs/">${icon.book}${t.openDocs}</a>`)}
      <p class="meta" data-for="pc"><span data-ver>${t.latest}</span>${t.needs.map((n) => `<span>${n}</span>`).join('')}</p>
      <p class="meta" data-for="phone" hidden>${t.phone}</p>
    </div>
    <div class="wrap stage">
      <div class="tabs" role="tablist" aria-label="${esc(t.viewsLabel)}">
        ${views.map((v, i) => `<button type="button" role="tab" id="tab-${v}" aria-controls="view-${v}" aria-selected="${i === 0}"${i ? ' tabindex="-1"' : ''}>${t.views[v][0]}</button>`).join('\n        ')}
      </div>
      <div class="window">
        ${views.map((v, i) => view(t, v, i === 0)).join('\n        ')}
      </div>
      <button class="still" type="button" data-act="motion" data-off="${esc(t.motion)}" data-on="${esc(t.motionOn)}" aria-label="${esc(t.motion)}" title="${esc(t.motion)}">${icon.pause}${icon.play}</button>
    </div>
  </section>

  <section class="wrap facts">
    <dl>
      ${t.facts.map(([n, unit, what]) => `<div><dt>${what}</dt><dd><b>${n.replace('®', '<small>®</small>')}</b>${unit}</dd></div>`).join('\n      ')}
    </dl>
  </section>

  <section class="wrap block" id="features">
    <div class="title"><h2>${t.pathTitle}</h2><p>${t.pathLead}</p></div>
    <div class="wide-cards">
      ${wide(t, 'direct', mesh(t), 'deep', 'connection')}
      ${wide(t, 'delay', delay(t), 'leaf', 'latency')}
      ${wide(t, 'lock', lock(t), 'amber', 'security')}
    </div>
  </section>

  <section class="wrap block">
    <div class="title"><h2>${t.roomTitle}</h2><p>${t.roomLead}</p></div>
    <div class="small-cards">
      ${small(t, 'code', code(t), 'leaf')}
      ${small(t, 'metro', metro(t), 'deep')}
      ${small(t, 'record', record(t), 'amber')}
    </div>
  </section>

  <section class="wrap">
    <div class="daw">
      <div class="daw-words">
        <h2>${t.dawTitle}</h2>
        <p>${t.dawText}</p>
        <div class="actions">
          <a class="btn main" data-dl="vst" data-for="pc" href="${LATEST}">${icon.down}${t.getVst}</a>
          <a class="btn glass" href="${t.base}docs/#vst3">${t.howVst}</a>
        </div>
      </div>
      <div class="rack">
        <div class="strip">
          <p class="strip-name">${t.dawTrack}</p>
          <ol>${t.dawSlots.map((s) => `<li>${s}</li>`).join('')}<li class="on">gachi</li></ol>
          <p class="go out">${t.dawOut}${icon.arrow}</p>
          <p class="go in">${icon.arrow}${t.dawIn}</p>
        </div>
        <img class="side" src="/img/tracks-${t.lang}-dark.webp" width="1240" height="1560" alt="${esc(t.dawAlt)}" loading="lazy" decoding="async">
      </div>
    </div>
  </section>

  <section class="wrap block" id="start">
    <div class="title"><h2>${t.startTitle}</h2></div>
    <ol class="steps">
      ${t.steps.map(([name, what]) => `<li><h3>${name}</h3><p>${what}</p></li>`).join('\n      ')}
    </ol>
    <div class="need">
      <h3>${t.needTitle}</h3>
      <ul>${t.need.map((n) => `<li>${icon.check}<span>${n}</span></li>`).join('')}</ul>
    </div>
  </section>

  <section class="wrap block">
    <div class="title"><h2>${t.docsTitle}</h2><p>${t.docsLead}</p></div>
    <ul class="topics">
      ${topics.map((s) => `<li><a href="${t.base}docs/#${s.id}"><h3>${s.title}</h3><p>${s.summary}</p></a></li>`).join('\n      ')}
    </ul>
    <p class="after"><a class="btn plain" href="${t.base}docs/">${t.docsAll}${icon.arrow}</a></p>
  </section>

  <section class="wrap block" id="faq">
    <div class="title"><h2>${t.faqTitle}</h2></div>
    <div class="faq">
      ${t.faq.map(([q, a], i) => `<details${i ? '' : ' open'}><summary>${q}${icon.plus}</summary><div>${a.map((p) => `<p>${p}</p>`).join('')}</div></details>`).join('\n      ')}
    </div>
  </section>
</main>

${foot(t)}</body>
</html>
`;
}
