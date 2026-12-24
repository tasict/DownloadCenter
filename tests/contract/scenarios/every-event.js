// Every kind of event once: in the list, as a signed webhook, as a message to
// a person (in Traditional Chinese, the language of channels without one, and
// in English) and in the log of QTS. Takes two or three minutes: some are only
// looked for once a minute.
'use strict';
const fs = require('fs');
const { events } = require('../contract.json');

exports.run = async (t) => {
  await t.quiet({ torrent: { dht: false, lsd: false, pex: false, upnp: false, public_trackers: false, seed_time: -1, stall_minutes: 1 } });
  const H = 'http://hooks.lan/hook', F = 'http://files.lan/f';
  for (const [service, config, more] of [['webhook', { url: `${H}/json` }], ['slack', { webhook_url: `${H}/slack` }], ['gotify', { server: `${H}/gotify`, token: 'tk' }, { lang: 'ENG' }], ['discord', { webhook_url: `${H}/discord` }, { lang: 'ENG' }], ['qts', {}]]) {
    const r = await t.call('POST', '/channels', { json: { service, config, events: ['*'], scope: 'all', ...more } });
    if (r.status !== 200) throw new Error(r.text);
  }
  const all = async () => (await t.call('GET', '/events?limit=500')).json.events;
  const came = (type, test = () => true, ms = 150000) => t.until(`the event ${type}`, async () => (await all()).find((e) => e.type === type && test(e)), ms);

  // --- the schedule, tokens, accounts
  await t.call('PUT', '/schedule', { json: { enabled: true, days: Array(7).fill('2'.repeat(24)) } });
  await t.call('PUT', '/schedule', { json: { enabled: false } });
  await t.token('admin', { name: 'My token', scopes: ['stats:read'] });
  await t.call('GET', '/stats', { as: 'dct_nothing' });
  await t.serve('api.real-debrid.com/rest/1.0/user', { type: 'premium', expiration: new Date(Date.now() + 86400000).toISOString() }, 'application/json');
  const acc = (await t.call('POST', '/accounts', { json: { kind: 'realdebrid', secret: 'KEY' } })).json.account.id;
  t.norm.bind('account', String(acc));

  // --- a download that is moved, one that fails, one that is paused
  // Somebody whose message has to wait, and who may not use the program any
  // more by the time it is sent again
  await t.serve('hers', 'busy', 'text/plain', 503);
  const hers = (await t.call('POST', '/channels', { as: 'alice', json: { service: 'webhook', config: { url: 'http://hooks.lan/s/hers' }, events: ['task.added'] } })).json.channel.id;
  const delivery = async () => { const d = (await t.call('GET', `/channels/${hers}/deliveries`, { as: 'alice' })).json.deliveries; return d && d.length && { count: d.length, type: d[0].event_type, status: d[0].status, http_status: d[0].http_status, attempt: d[0].attempt }; };
  const a = t.norm.bind('film', await t.add('alice', { source: `${F}/5000000/film.bin?bps=1500000` }));
  await came('task.started');
  await t.call('POST', `/tasks/${a}/pause`, { json: { minutes: 90 } });
  await t.call('POST', `/tasks/${a}/resume`, { json: {} });
  await t.state(a, 'done');
  t.note('a message that waits', await t.until('its first attempt', async () => { const d = await delivery(); return d && d.attempt === 1 && d; }));
  t.nas.grant('alice', false);
  await t.serve('hers', 'ok', 'text/plain');
  const b = t.norm.bind('moved', await t.add('admin', { source: `${F}/5000/moved%20%3Cb%3E%20%26%20*c*.bin`, move_to: 'Media' }));
  await t.state(b, 'done');
  const c = t.norm.bind('missing', await t.add('admin', { source: `${F}/5/missing.bin?status=404` }));
  await t.state(c, 'error');
  await t.call('DELETE', `/tasks/${c}?delete_files=true`);

  // --- torrents: files that are there already and nothing to seed
  const make = (name, o) => t.torrents.make({ name, files: [['a.bin', 40000]], announce: 'http://tracker.lan/announce', ...o });
  const D = make('Complete'), d = t.norm.bind('complete', D.infohash);
  fs.mkdirSync('/share/Media/Complete'); fs.writeFileSync('/share/Media/Complete/a.bin', D.parts[0].body);
  await t.addTorrent('admin', D.bytes, { folder: 'Media' });
  await t.state(d, 'done');
  await came('task.seeding_finished');
  // The same torrent with another tracker, the same content as another torrent
  const S = make('Shared'), s = t.norm.bind('shared', S.infohash), S2 = make('Shared', { announce: 'http://tracker.lan/other' }), S3 = make('Shared', { source: 'elsewhere' });
  t.norm.bind('shared, elsewhere', S3.infohash);
  await t.addTorrent('admin', S.bytes);
  await t.addTorrent('admin', S2.bytes);
  await t.addTorrent('admin', S3.bytes, { content_of: s });
  // One that nobody has: as if it had looked for three days all but some
  // seconds, and the other one stood still for its minute likewise. What
  // happens in the first moment after a start reaches no channel
  const L = make('Lonely'), l = t.norm.bind('lonely', L.infohash);
  await t.addTorrent('admin', L.bytes);
  await t.state(s, 'downloading'); await t.state(l, 'downloading');
  await t.db((db) => {
    const set = (h, path, v) => db.prepare(`UPDATE tasks SET options = json_set(options, '${path}', json(?)) WHERE hash = ?`).run(JSON.stringify(v), h);
    set(s, '$.last_active', Math.floor(Date.now() / 1000) - 60 + 20);
    set(l, '$.health', { stalled_secs: 3 * 86400 - 20, ever_connected: true });
  });
  await came('task.likely_dead');
  await came('task.source_switched');
  await t.call('DELETE', `/tasks/${s}`); await t.call('DELETE', `/tasks/${l}`);

  // --- the torrent engine ends and cannot start again, then it can
  const peer = await t.peer(), W = make('Slow', { files: [['a.bin', 2000000]], announce: 'http://tracker.lan:8000/swarm/announce' }), w = t.norm.bind('slow', W.infohash);
  await peer.seed(W, { up: 50000 });
  await t.addTorrent('admin', W.bytes);
  await t.until('data comes in', async () => (await t.task(w)).down_rate > 0, 60000);
  const bt = `${t.dcd.root}/bin/dc-bt`;
  fs.renameSync(bt, `${bt}.away`);
  process.kill(Number(fs.readFileSync(`${t.dcd.data}/run/dc-bt.pid`, 'utf8')), 'SIGKILL');
  await came('engine.down');
  await t.req('while it is down', 'GET', '/stats', { pick: (j) => j.engines });
  const still = await t.task(w);
  t.note('while it is down: a torrent', { state: still.state, error: still.error, 'has a speed': still.down_rate > 0, peers: still.peers > 0 });
  fs.renameSync(`${bt}.away`, bt);
  await came('engine.up');
  await t.req('when it is back', 'GET', '/stats', { pick: (j) => j.engines });

  // The other side is only tried again a minute later unless asked for
  await t.until('the torrent goes on', async () => { const x = await t.task(w); if (!x.peers) await t.call('POST', `/tasks/${w}/find-peers`, { json: {} }); return x.done > 0 && x.down_rate > 0; }, 90000);
  await t.call('DELETE', `/tasks/${w}`);

  fs.mkdirSync('/share/Media/Plans/Secret', { recursive: true });
  // --- no room: what would download is paused
  const e = t.norm.bind('big', await t.add('admin', { source: `${F}/5000000/big.bin?hold=1000`, folder: 'Media/Plans/Secret' }));
  await t.state(e, 'downloading');
  await t.call('PUT', '/settings', { json: { disk_low_mb: 100000000 } });
  await came('disk.low');
  t.note('no room: the task', await t.state(e, 'paused').then((x) => ({ state: x.state, user_paused: x.user_paused })));

  // --- what each of them said
  await t.call('PUT', '/settings', { json: { disk_low_mb: 0 } });
  const list = await all(), seen = [], here = (p) => seen.filter((x) => x.url.startsWith(p));
  const missing = () => ({ json: list.filter((e) => !here('/hook/json').some((x) => JSON.parse(x.body).id === e.id)), ...Object.fromEntries(['slack', 'discord', 'gotify'].map((n) => [n, list.length - here(`/hook/${n}`).length])) });
  await t.until(() => `all to be delivered: ${JSON.stringify(missing())}`, async () => { seen.push(...await t.world('GET', 'requests')); const m = missing(); return !m.json.length && m.slack <= 0 && m.discord <= 0 && m.gotify <= 0; }, 60000);
  // How long it took and how much room there is are of the moment
  const calm = (x) => JSON.parse(JSON.stringify(x, (k, v) => (k === 'duration_s' ? '<integer>' : typeof v === 'string' ? v.replace(/(，花了 |, took )[^\n，]+/g, '$1<time>').replace(/(^|剩餘 )[\d.]+ [MGT]B(?= free;|，下載)/gm, '$1<room>') : v)));
  const hooks = seen.filter((x) => x.url === '/hook/json').map((x) => ({ head: x.headers, body: JSON.parse(x.body) }));
  const at = Object.fromEntries(['slack', 'discord', 'gotify'].map((n) => [n, seen.filter((x) => x.url.startsWith(`/hook/${n}`)).map((x) => JSON.parse(x.body))]));
  const log = t.nas.calls('log_tool');
  t.note('as many everywhere', { hooks: hooks.length === list.length, slack: at.slack.length === list.length, discord: at.discord.length === list.length, gotify: at.gotify.length === list.length, log: log.length === list.length });
  // One of each kind, and of each way it comes about
  const kinds = {};
  list.forEach((x, i) => { const how = x.type === 'task.paused' ? ` by ${x.data.by}` : x.type === 'task.merged' && x.data.content ? ', the same content' : x.type === 'schedule.changed' ? ` to ${x.data.mode}` : ''; kinds[`${x.type}${how}`] = kinds[`${x.type}${how}`] === undefined ? i : kinds[`${x.type}${how}`]; });
  for (const k of Object.keys(kinds).sort()) {
    const i = kinds[k], x = list[i], h = hooks.find((y) => y.body.id === x.id);
    delete x.id; delete h.body.id;
    t.note(k, calm(t.norm.value({ event: x, webhook: { type: h.head['x-dc-event'], body: h.body }, slack: at.slack[i], discord: at.discord[i], gotify: at.gotify[i], log: log[i] })));
  }
  t.note('kinds that did not come up here', events.filter((x) => !list.some((y) => y.type === x)));
  t.nas.grant('alice', true);
  await t.until('alice may again', async () => (await t.call('GET', '/tasks', { as: 'alice' })).status === 200, 60000);
  t.note('a message that waited', await t.until('its second attempt', async () => { const d = await delivery(); return d && d.status !== 'pending' && d; }, 60000));
  const known = (await t.call('GET', '/events?limit=500', { as: 'alice' })).json.events;
  t.note('what alice is told about the room', known.filter((x) => x.type === 'disk.low').map((x) => x.data.folder));
  // Who else may know: everything without an owner that is not for administrators
  t.note('what alice sees', [...new Set(known.map((x) => x.type))].sort());
};
