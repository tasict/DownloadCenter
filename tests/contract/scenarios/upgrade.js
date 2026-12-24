// The data of 1.5.1 in the hands of the build under test, and back: nothing
// is lost, tokens and links keep working. BEFORE names the 1.5.1 build.
'use strict';
exports.run = async (t) => {
  const under = t.dcd.bundle;
  await t.dcd.stop(); t.dcd.use(t.before); await t.dcd.start();
  await t.quiet({ http: { max_num: 3 }, proxy: { profiles: [{ id: 'px_a', name: 'A', type: 'http', host: '10.77.0.2', port: 3128, user: 'u' }] }, proxy_passwords: { px_a: 'pw' } });
  const token = await t.token('alice', { name: 'kept', scopes: ['tasks:read', 'tasks:add', 'events:read'], rate_limit: 1000 });
  const T = t.torrents.make({ name: 'Pack', files: [['a.bin', 60000], ['b.bin', 90000]], piece: 16384 });
  const C = t.torrents.make({ name: 'seeded.bin', files: [['', 200000]], piece: 16384, webseeds: ['http://files.lan:8000/s/seeded.bin'] });
  await t.serve('seeded.bin', C.parts[0].body);
  const id = {};
  id.done = await t.add('admin', { source: 'http://files.lan/f/1000/done.bin' });
  id.half = await t.add('admin', { source: 'http://files.lan/f/4000000/half.bin?hold=2500000' });
  id.alice = await t.add('alice', { source: 'http://files.lan/f/500/alice.bin', start: false });
  id.failed = await t.add('admin', { source: 'http://files.lan/f/1/failed.bin?status=404' });
  id.magnet = await t.add('admin', { source: `magnet:?xt=urn:btih:${'d'.repeat(40)}&dn=waiting`, start: false });
  for (const [n, x] of [['pack', T], ['seeded', C]]) id[n] = (await t.addTorrent('admin', x.bytes, { start: n === 'seeded' ? 'true' : 'false' })).json.id;
  for (const [n, v] of Object.entries(id)) t.norm.bind(n, v);
  await t.state(id.done, 'done'); await t.state(id.failed, 'error');
  await t.until('half', async () => (await t.task(id.half)).done >= 2097152);
  await t.until(async () => `seeding: ${JSON.stringify((await t.call('GET', `/tasks/${id.seeded}`)).json)} all ${JSON.stringify((await t.call('GET', '/tasks')).json.tasks.map((x) => [x.name, x.state]))}`, async () => (await t.task(id.seeded)).state === 'seeding', 60000);
  await t.until('pack', async () => (await t.task(id.pack)).files_total === 2);
  await t.call('PATCH', `/tasks/${id.pack}`, { json: { files: { 0: 0, 1: 7 } } });
  await t.call('PUT', '/me/prefs', { as: 'alice', json: { theme: 'dark' } });
  await t.call('POST', '/accounts', { as: 'alice', json: { kind: 'site', host: 'files.lan', username: 'u', secret: 's' } });
  await t.call('POST', '/webhooks', { json: { url: 'http://hooks.lan/hook/kept', config: { secret: 'kept' }, events: ['task.completed'] } });
  await t.call('PUT', '/search/plugins/kiwix', { json: { enabled: false } });
  const gone = await t.add('admin', { source: 'http://files.lan/f/5/removed.bin', start: false });
  await t.until('removed.bin rests', async () => { const x = await t.task(gone); return x.state === 'paused' && x.engine; });
  await t.call('DELETE', `/tasks/${gone}`);

  const loose = ['started_at', 'finished_at', 'active_secs', 'ratio', 'up_total', 'peers', 'seeds'];
  const look = async (label) => {
    await t.until(async () => `${label}: seeding again ${JSON.stringify((await t.task(id.seeded)))}`, async () => (await t.task(id.seeded)).state === 'seeding', 60000);
    await t.until(`${label}: half`, async () => { const x = await t.task(id.half); return x.state === 'downloading' && x.done === 2500000; });
    await t.until(`${label}: half stands still`, async () => (await t.task(id.half)).down_rate === 0);
    // Torrents that rest are handed to the engine again as well, which takes a second
    await t.until(`${label}: the engine has those that rest`, async () => (await Promise.all([id.pack, id.magnet].map((x) => t.task(x)))).every((x) => x.source_health === 'ok'), 60000);
    // The rate of a torrent that is complete falls to 0 over most of a minute
    await t.req(`${label}: tasks`, 'GET', '/tasks', { loose, pick: (j) => { for (const x of [j, ...j.tasks.filter((y) => y.id === id.seeded)]) delete x.down_rate; return j; } });
    await t.req(`${label}: files`, 'GET', `/tasks/${id.pack}/files`);
    await t.req(`${label}: history`, 'GET', '/history', { loose });
    await t.req(`${label}: settings`, 'GET', '/settings', { pick: (j) => ({ http: j.settings.http, proxy: j.settings.proxy, torrent: j.settings.torrent }) });
    await t.req(`${label}: token`, 'GET', '/me', { as: token, pick: (j) => ({ user: j.user, scopes: j.scopes, prefs: j.prefs, token: j.token }) });
    await t.req(`${label}: accounts`, 'GET', '/accounts', { as: 'alice', pick: (j) => j.accounts, loose: ['id'] });
    await t.req(`${label}: webhooks`, 'GET', '/webhooks');
    await t.req(`${label}: sources`, 'GET', '/search/sources', { pick: (j) => j.sources.map((s) => s.id) });
    await t.req(`${label}: a finished file`, 'GET', `/tasks/${id.done}/preview?file=0`, { bytes: true });
  };
  await look('1.5.1');
  await t.dcd.stop(); t.dcd.use(under); await t.dcd.start();
  await look('after the update');
  await t.world('GET', 'requests');
  const later = t.norm.bind('later', await t.add(token, { source: 'http://files.lan/f/600/later.bin' }));
  await t.until('later done', async () => (await t.task(later, 'alice')).state === 'done');
  const next = t.norm.bind('next', await t.add('admin', { source: 'http://files.lan/f/700/next.bin' }));
  await t.state(next, 'done');
  const hook = await t.asked('the old webhook', (x) => x.url === '/hook/kept');
  t.note('the old webhook works', { signed: /^t=\d+,v1=[0-9a-f]{64}$/.test(hook[0].headers['x-dc-signature']) });
  await t.dcd.stop(); t.dcd.use(t.before); await t.dcd.start();
  await look('back to 1.5.1');
};
