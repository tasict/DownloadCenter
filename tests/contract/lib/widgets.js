// The rules of Deskpane, the desktop and phone home screen for QNAP NAS, for
// the widgets a package brings: the manifest deskpane/widgets.json and the
// documents a "data" widget answers. What breaks a rule is left out or cut by
// Deskpane, so it is a mistake here.
//
//   node tests/contract/lib/widgets.js shared/deskpane/widgets.json
'use strict';

const LANGUAGES = ['ENG', 'SCH', 'TCH', 'CZE', 'DAN', 'GER', 'SPA', 'ESM', 'FRE', 'ITA', 'JPN', 'KOR', 'NOR', 'POL', 'RUS', 'FIN', 'SWE', 'DUT', 'TUR', 'THA', 'POR', 'HUN', 'GRK', 'ROM'];
const ICONS = ['alert', 'archive', 'check', 'clock', 'cpu', 'doc', 'download', 'drive', 'file', 'folder', 'globe', 'image', 'info', 'lock', 'mail', 'memory', 'music', 'network', 'play', 'pause', 'power', 'refresh', 'share', 'shield', 'star', 'thermo', 'upload', 'user', 'users', 'video'];
const length = (s) => [...s].length;
const object = (x) => x !== null && typeof x === 'object' && !Array.isArray(x);

// inside: a path relative to the package's web path, or under it
function inside(base, p, fragment) {
  if (typeof p !== 'string' || !p || length(p) > 512) return false;
  const bare = p.split('#')[0];
  if (!fragment && p !== bare) return false;
  if (/\\|\/\/|[\x00-\x1f]|%2e|%5c/i.test(bare) || /^[a-z][a-z0-9+.-]*:/i.test(bare) || bare.split('?')[0].split('/').includes('..')) return false;
  return bare[0] !== '/' || bare.startsWith(`${base}/`);
}

// manifest answers what is wrong with the text of a widgets.json, as a list.
function manifest(bytes, base) {
  const bad = [], buf = Buffer.from(bytes);
  if (buf.length > 64 << 10) return ['over 64 KiB'];
  let m;
  try { m = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(buf)); } catch (e) { return [`not JSON in UTF-8: ${e.message}`]; }
  if (!object(m) || !Array.isArray(m.widgets)) return ['no list of widgets'];
  if (m.v !== 1) bad.push('v is not 1');
  if (m.widgets.length > 16) bad.push('over 16 widgets');
  const ids = new Set();
  for (const [i, w] of m.widgets.entries()) {
    const at = `widget ${object(w) && w.id ? w.id : i + 1}`, say = (s) => bad.push(`${at}: ${s}`);
    if (!object(w)) { say('no object'); continue; }
    const text = (what, x, max, required = true) => {
      if (x === undefined && !required) return;
      const all = typeof x === 'string' ? { en: x } : object(x) ? x : null;
      if (!all || typeof all.en !== 'string' || !all.en) { say(`${what}: no text, or none in English`); return; }
      for (const [l, s] of Object.entries(all)) {
        if (!LANGUAGES.includes(l) && !/^[a-z]{2}(-[A-Z]{2})?$/.test(l)) say(`${what}: unknown language ${l}`);
        if (typeof s !== 'string' || !s || (max && length(s) > max)) say(`${what}, ${l}: empty or over ${max} characters`);
      }
    };
    if (!/^[a-z0-9-]{1,32}$/.test(w.id || '')) say('bad id');
    if (ids.has(w.id)) say('id used twice');
    ids.add(w.id);
    if (!['data', 'module'].includes(w.kind)) say('kind is neither data nor module');
    text('title', w.title, 40);
    text('description', w.description, 120, false);
    const lists = Array.isArray(w.sizes) ? [w.sizes] : object(w.sizes) ? Object.values(w.sizes) : [];
    if (!lists.length || lists.some((l) => !Array.isArray(l) || !l.length || l.some((s) => !['s', 'm', 'l'].includes(s)))) say('bad sizes');
    if (object(w.sizes) && Object.keys(w.sizes).some((k) => !['desktop', 'phone'].includes(k))) say('sizes for an unknown shell');
    if (w.shells !== undefined && (!Array.isArray(w.shells) || !w.shells.length || w.shells.some((s) => !['desktop', 'phone'].includes(s)))) say('bad shells');
    if (!inside(base, w.url)) say('url is not under the web path');
    if (w.kind === 'module' && (!/^[a-z][a-z0-9]*(-[a-z0-9]+)+$/.test(w.element || '') || w.element.startsWith('dp-'))) say('bad element');
    if (w.refresh !== undefined && !(Number.isInteger(w.refresh) && w.refresh >= 15 && w.refresh <= 3600)) say('refresh is not 15 to 3600');
    if (w.admin !== undefined && typeof w.admin !== 'boolean') say('admin is neither true nor false');
    if (w.options === undefined) continue;
    if (!Array.isArray(w.options)) { say('options are no list'); continue; }
    if (w.options.length > 8) say('over 8 options');
    const seen = new Set();
    for (const o of w.options) {
      const on = (s) => say(`option ${o && o.id}: ${s}`);
      if (!object(o)) { on('no object'); continue; }
      if (!/^[a-z][A-Za-z0-9_]{0,31}$/.test(o.id || '') || ['size', 'shell', 'lang', 'theme'].includes(o.id)) on('bad id');
      if (seen.has(o.id)) on('id used twice');
      seen.add(o.id);
      text(`option ${o.id}: label`, o.label);
      if (o.type === 'choice') {
        const c = Array.isArray(o.choices) ? o.choices : [];
        if (!c.length || c.length > 32) on('not 1 to 32 choices');
        for (const x of c) {
          if (!object(x) || typeof x.value !== 'string' || length(x.value) > 64) on('a choice without a value, or over 64 characters');
          else text(`option ${o.id}: choice ${x.value}`, x.label);
        }
        if (o.default !== undefined && !c.some((x) => object(x) && x.value === o.default)) on('its default is no choice');
      } else if (o.type === 'switch') {
        if (o.default !== undefined && typeof o.default !== 'boolean') on('its default is neither true nor false');
      } else if (o.type === 'text') {
        if (o.max !== undefined && !(Number.isInteger(o.max) && o.max >= 1 && o.max <= 200)) on('max is not 1 to 200');
        if (o.default !== undefined && (typeof o.default !== 'string' || length(o.default) > (o.max || 60))) on('its default is no text that fits');
      } else on('unknown type');
    }
  }
  return bad;
}

// document answers what is wrong with the answer of a "data" widget.
function document(bytes, base) {
  if (bytes.length > 64 << 10) return ['over 64 KiB'];
  let d;
  try { d = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)); } catch (e) { return [`not JSON in UTF-8: ${e.message}`]; }
  if (!object(d)) return ['no object'];
  const bad = [], known = (at, o, keys) => { for (const k of Object.keys(o)) if (!keys.includes(k)) bad.push(`${at}${k}: Deskpane does not know it`); };
  const text = (at, s, max, required) => { if (s === undefined && !required) return; if (typeof s !== 'string' || !s || length(s) > max) bad.push(`${at}: empty or over ${max} characters`); };
  const share = (at, n) => { if (n !== undefined && !(typeof n === 'number' && n >= 0 && n <= 1)) bad.push(`${at}: not 0 to 1`); };
  const level = (at, l) => { if (!['ok', 'warn', 'bad'].includes(l)) bad.push(`${at}: unknown level`); };
  const open = (at, p) => { if (p !== undefined && !(inside(base, p, true) && p[0] === '/')) bad.push(`${at}: not a path of this package`); };
  known('', d, ['title', 'value', 'status', 'items', 'series', 'open', 'refresh', 'empty']);
  text('title', d.title, 60);
  if (d.value) { known('value.', d.value, ['text', 'caption', 'progress']); text('value.text', d.value.text, 16, true); text('value.caption', d.value.caption, 60); share('value.progress', d.value.progress); }
  if (d.status) { known('status.', d.status, ['level', 'text']); level('status.level', d.status.level); text('status.text', d.status.text, 80, true); }
  if (d.items !== undefined && (!Array.isArray(d.items) || d.items.length > 12)) bad.push('items: no list, or over 12');
  for (const [i, x] of (Array.isArray(d.items) ? d.items : []).entries()) {
    const at = `items.${i}.`;
    known(at, x, ['title', 'detail', 'value', 'progress', 'level', 'icon', 'open']);
    text(`${at}title`, x.title, 120, true); text(`${at}detail`, x.detail, 120); text(`${at}value`, x.value, 24); share(`${at}progress`, x.progress); open(`${at}open`, x.open);
    if (x.level !== undefined) level(`${at}level`, x.level);
    if (x.icon !== undefined && !ICONS.includes(x.icon)) bad.push(`${at}icon: unknown`);
  }
  if (d.series) {
    known('series.', d.series, ['values', 'label']); text('series.label', d.series.label, 40);
    if (!Array.isArray(d.series.values) || !d.series.values.length || d.series.values.length > 240 || d.series.values.some((n) => typeof n !== 'number' || !Number.isFinite(n))) bad.push('series.values: not 1 to 240 numbers');
  }
  open('open', d.open);
  if (d.refresh !== undefined && !(Number.isInteger(d.refresh) && d.refresh >= 15 && d.refresh <= 3600)) bad.push('refresh: not 15 to 3600');
  text('empty', d.empty, 80);
  return bad;
}

module.exports = { manifest, document };

if (require.main === module) {
  const bad = manifest(require('fs').readFileSync(process.argv[2]), '/DownloadCenter');
  for (const b of bad) console.log(b);
  console.log(bad.length ? `${bad.length} problems` : 'fine');
  process.exit(bad.length ? 1 : 0);
}
