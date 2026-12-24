// The widgets for Deskpane: the manifest and the documents are read the way
// Deskpane reads them (lib/widgets.js has its rules), in every size, state and
// language.
'use strict';
const fs = require('fs');
const widgets = require('../lib/widgets'), { nine } = require('./service-client');
exports.bt = false;

const LANGS = ['ENG', 'TCH', 'SCH', 'JPN', 'KOR', 'GER', 'FRE', 'SPA', 'ESM', 'ITA', 'POR', 'RUS', 'DUT', 'THA', 'HUN'];

exports.run = async (t) => {
  const file = fs.readFileSync('/bundle/shared/deskpane/widgets.json'), m = JSON.parse(file);
  t.note('manifest: what breaks a rule', widgets.manifest(file, '/DownloadCenter'));
  // Layouts store the ids, so they stay as they are; so do the languages
  const texts = (x) => Object.keys(x).sort().join(' ');
  t.note('manifest', m.widgets.map((w) => ({ id: w.id, kind: w.kind, element: w.element, sizes: w.sizes, shells: w.shells, url: w.url, refresh: w.refresh, admin: w.admin, languages: texts(w.title), options: w.options.map((o) => ({ id: o.id, type: o.type, default: o.default, choices: o.choices && o.choices.map((c) => c.value), languages: texts(o.label) })) })));

  const broken = [];
  // As Deskpane asks: always size, shell, lang and theme, then the options
  const get = async (q, o = {}) => {
    const { as = 'admin', headers, ...more } = o;
    const r = await t.call('GET', `/widget/queue?${new URLSearchParams({ size: 'm', shell: 'desktop', lang: 'en', theme: 'dark', show: 'active', ...q })}`, { as, headers: { Accept: 'application/json', 'X-Requested-With': 'XMLHttpRequest', ...headers }, ...more });
    if (r.status === 200) for (const b of widgets.document(r.raw, '/DownloadCenter')) broken.push(`${JSON.stringify(q)}: ${b}`);
    return r;
  };
  const widget = async (label, q, o = {}) => {
    const r = await get(q, o), j = o.pick ? o.pick(r.json) : r.json;
    t.note(`widget: ${label}`, t.norm.value(r.status === 200 ? j : { status: r.status, answer: j }));
  };
  const inAll = async (label, q, f) => { const out = {}; for (const l of LANGS) out[l] = f((await get(q, { headers: { Cookie: `NAS_SID=sid-admin; nas_lang=${l}` } })).json); t.note(`in every language: ${label}`, out); };

  await t.quiet({ http: { max_num: 10 } });
  for (const size of ['s', 'm', 'l']) await widget(`nothing there, ${size}`, { size });
  await inAll('nothing there', {}, (j) => j.empty);

  // Which language: the one chosen in QTS, else the browser's, else Deskpane's
  const speaks = async (o, q = {}) => (await get(q, o)).json.empty, C = (l) => ({ headers: { Cookie: `NAS_SID=sid-admin; nas_lang=${l}` } }), A = (l) => ({ headers: { 'Accept-Language': l } });
  const said = {};
  for (const l of ['jpn', ' JPN ', 'CZE', 'x', 'AUTO', '']) said[`QTS ${JSON.stringify(l)}`] = await speaks(C(l), { lang: 'zh-TW' });
  for (const l of ['de-AT,de;q=0.9', 'zh-TW', 'zh-Hant-HK', 'zh-CN,zh;q=0.8', 'zh', 'es-MX', 'es', 'pt-BR', 'nb-NO', 'ja', 'en-GB,de', 'cs', '*', 'x']) said[`browser ${l}`] = await speaks(A(l), { lang: 'zh-TW' });
  for (const l of ['zh-TW', 'en', 'de', 'TCH', '']) said[`Deskpane ${JSON.stringify(l)}`] = await speaks({}, { lang: l });
  said['QTS and the browser'] = await speaks({ headers: { Cookie: 'NAS_SID=sid-admin; nas_lang=FRE', 'Accept-Language': 'de' } });
  said['X-DC-Lang counts for nothing'] = await speaks({ headers: { 'X-DC-Lang': 'GER' } });
  t.note('language', said);

  // One task in each state (without a word about the disk or the schedule)
  await t.call('PUT', '/settings', { json: { disk_low_mb: 0 } });
  await nine(t);
  for (const show of ['active', 'all']) for (const size of ['s', 'm', 'l']) await widget(`every state, ${size}, ${show}`, { size, show });
  await widget('every state, on a phone', { size: 's', shell: 'phone' });
  await widget('every state, an unknown size', { size: 'x' });
  await widget('every state, no parameters', { size: '', shell: '', lang: '', theme: '', show: '' });
  await inAll('states', { size: 'l' }, (j) => [j.value.caption, j.status.text, ...j.items.map((x) => x.detail)]);
  await t.db((d) => d.exec(`UPDATE tasks SET removed_at = 1790000300 WHERE state IN ('downloading', 'metadata', 'checking', 'moving', 'error')`));
  await widget('those that do not run', { show: 'all' });
  await inAll('those that do not run', { show: 'all' }, (j) => [j.items.map((x) => x.detail), j.empty]);
  await t.db((d) => d.exec(`UPDATE tasks SET removed_at = 1790000300 WHERE state IN ('queued', 'paused')`));
  await widget('all finished, not asked for them', {});
  await widget('all finished', { show: 'all' });
  await inAll('all finished', {}, (j) => [j.status.text, j.empty]);
  await t.db((d) => d.exec('DELETE FROM tasks'));

  // A chart: one sample every ten seconds, the last speed seen in them. The
  // sample of now may still become 0, the ones before it stay
  const F = 'http://files.lan/f';
  const slow = await t.add('admin', { source: `${F}/60000000/slow.bin?bps=1000000` });
  await t.until('the chart', async () => { const x = (await get({ size: 'l' })).json.series; return x && x.values.slice(0, -1).some((v) => v > 0); }, 40000);
  await t.call('DELETE', `/tasks/${slow}`);

  // Downloads that stand still, so that their numbers do
  const half = await t.add('admin', { source: `${F}/6291456/half.bin?hold=2000000` });
  await t.until('half', async () => { const x = await t.task(half); return x.done === 2000000 && x.down_rate === 0; }, 40000);
  await widget('one that stands still', { size: 's' });
  const endless = await t.add('admin', { source: `${F}/3000000/endless.bin?hold=1000000&nolength&norange` });
  await t.until('endless', async () => { const x = await t.task(endless); return x.done > 0 && x.down_rate === 0; }, 40000);
  await t.call('PUT', '/settings', { json: { http: { max_num: 2 } } });
  const long = '長'.repeat(60) + '😀'.repeat(61);
  const third = await t.add('admin', { source: `${F}/5/third.bin`, name: long });
  await t.add('alice', { source: `${F}/5/theirs.bin`, start: false });
  await t.state(third, 'queued');
  const chart = (j) => { if (j.series) j.series = { label: j.series.label, points: j.series.values.length, moving: j.series.values.some((v) => v > 0) }; return j; };
  for (const size of ['s', 'm', 'l']) await widget(`two running, one waiting, ${size}`, { size }, { pick: chart });
  await inAll('chart and queue', { size: 'l' }, (j) => [j.series.label, j.value.caption, j.items.map((x) => x.detail)]);
  await widget('of alice', { size: 'l' }, { as: 'alice' });
  await widget('of another administrator', { size: 'm' }, { as: 'carol', pick: chart });

  // The time a pause ends: the hour, with the day when it is far
  const clock = (u) => new Date((u + 8 * 3600) * 1000).toISOString();
  for (const [l, minutes] of [['half an hour', 30], ['three days', 4320]]) {
    await t.call('POST', `/tasks/${third}/pause`, { json: { minutes } });
    const until = clock((await t.task(third)).wake_time), at = minutes < 1440 ? until.slice(11, 16) : `${until.slice(5, 10)} ${until.slice(11, 16)}`;
    t.note(`paused for ${l}`, (await get({ size: 'l' })).json.items.map((x) => x.detail.replace(at, '<that time>')));
    await t.call('POST', `/tasks/${third}/resume`);
  }

  // The one sentence: what went wrong first
  const status = async (label, o) => t.note(`status: ${label}`, ((await get({}, o)).json.status || null));
  await status('nothing to say');
  // The schedule: this hour and the next, so that a full hour may pass
  const now = (Math.floor(Date.now() / 3600000) + 8) % 24, day = (cell, rest) => Array(7).fill(Array.from({ length: 24 }, (_, i) => ([now, (now + 1) % 24].includes(i) ? cell : rest)).join(''));
  const schedule = async (label, days, q) => {
    await t.call('PUT', '/schedule', { json: { enabled: true, days } });
    const at = (await t.call('GET', '/schedule')).json.next_change, says = async (o) => { const x = (await get(q || {}, o)).json.status; return x ? { ...x, text: at ? x.text.replace(clock(at).slice(11, 16), '<that time>') : x.text } : null; };
    t.note(`status: ${label}`, await says());
    if (at && !q) { const out = {}; for (const l of LANGS) out[l] = (await says({ headers: { Cookie: `NAS_SID=sid-admin; nas_lang=${l}` } })).text; t.note(`in every language: ${label}`, out); }
  };
  await schedule('limited, always', day('2', '2'));
  await schedule('limited, not said when small', day('2', '2'), { size: 's' });
  await schedule('limited for now', day('2', '1'));
  await schedule('off, always', day('0', '0'));
  await t.until('all are paused', async () => (await get({ size: 'l' })).json.items.every((x) => x.icon !== 'download'));
  // Of what was under way only whole pieces are kept
  await t.until('the half is a piece', async () => (await t.task(half)).done === 1048576);
  await widget('off, always', { size: 'l' }, { pick: chart });
  await schedule('off for now', day('0', '1'));
  await t.call('PUT', '/schedule', { json: { enabled: false } });
  // (its name is longer than a file's may be, so it would fail)
  await t.call('DELETE', `/tasks/${third}`);
  await t.call('PUT', '/settings', { json: { disk_low_mb: 100000000 } });
  t.note('status: low on space', { ...(await get({})).json.status, text: (await get({})).json.status.text.replace(/[\d.]+ [KMGT]?B/, '<size>') });
  t.note('status: low on space, for alice', (await get({}, { as: 'alice' })).json.status.text.replace(/[\d.]+ [KMGT]?B/, '<size>'));
  const bad = await t.add('admin', { source: `${F}/5/bad.bin?status=404` });
  await t.call('PUT', '/settings', { json: { http: { max_num: 10 } } });
  await t.state(bad, 'error');
  await status('one failed');
  await t.call('PUT', '/settings', { json: { disk_low_mb: 0 } });
  await t.state(await t.add('admin', { source: `${F}/5/bad2.bin?status=404` }), 'error');
  await status('two failed');
  await inAll('two failed', {}, (j) => j.status.text);

  await widget('nobody', {}, { as: 'nobody' });
  await widget('without the privilege', {}, { as: 'mallory' });
  await widget('with a token', {}, { as: await t.token('admin', { scopes: ['tasks:read'] }) });

  // The "add" widget: its module, its texts, its request
  await t.req('module', 'GET', '/DownloadCenter/widgets/add.js', { as: 'nobody', about: (x) => ({ element: /TAG = 'downloadcenter-add'[^]*customElements\.define\(TAG,/.test(x), import_or_export: /^\s*(import|export)\b/m.test(x) }) });
  const lang = {};
  for (const l of [...LANGS, 'CZE']) { const r = await t.call('GET', `/DownloadCenter/widgets/lang/${l}.json`, { as: 'nobody' }); lang[l] = `${r.status} ${r.headers['content-type']}${r.json ? `, ${Object.keys(r.json).length} texts` : ''}`; }
  t.note('module: its languages', lang);
  const from = { Accept: 'application/json', 'X-DC-Lang': 'TCH', 'X-DC-Via': 'widget' };
  const r = await t.req('module: links', 'POST', '/tasks', { headers: from, json: { sources: [`${F}/5/dropped.bin`, 'x'], start: false } });
  t.note('module: where the task came from', { caller: (await t.task(r.json.results[0].id)).caller });

  await t.dcd.stop();
  fs.rmSync(`${t.dcd.root}/bin/dc-dl`);
  await t.dcd.start();
  await status('no engine');
  await status('no engine, for alice', { as: 'alice' });
  t.note('documents that break a rule', broken);
};
