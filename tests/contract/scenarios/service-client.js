// A program that adds downloads with a token and follows them: what it asks,
// every state a task can be in, every refusal it tells apart, and that it is
// never told "502" or "503" while the daemon runs, which it takes for "gone".
'use strict';
const fs = require('fs');
exports.bt = false;

// Nine tasks, one in each state. A torrent stays in the state the database
// has while there is no torrent engine, so nothing here is a matter of luck.
const STATES = { queued: 0, metadata: 1, downloading: 2, checking: 3, paused: 4, seeding: 5, moving: 6, done: 7, error: 8 };
exports.nine = async (t) => {
  const ids = {};
  for (const s of Object.keys(STATES)) ids[s] = await t.add('admin', { source: `http://files.lan/f/1000/${s}.bin`, start: false });
  await t.db((d) => {
    const set = (s, more) => d.exec(`UPDATE tasks SET state = '${s}', kind = 'bt', engine = 'libtorrent', user_paused = ${s === 'paused' ? 1 : 0}, size = 4000000, ${more} WHERE hash = '${ids[s]}'`);
    set('queued', 'done_bytes = 0');
    set('metadata', "name = ''");
    d.exec(`UPDATE tasks SET size = 0 WHERE hash = '${ids.metadata}'`);
    set('downloading', 'done_bytes = 1500000, started_at = 1790000000');
    set('checking', 'done_bytes = 3999999');
    set('paused', 'done_bytes = 2000000');
    set('seeding', `done_bytes = 4000000, up_total = 6000000, finished_at = 1790000100, data_path = '${t.nas.V1}/Download/seeding.bin'`);
    set('moving', `done_bytes = 4000000`);
    set('done', `done_bytes = 4000000, finished_at = 1790000200, data_path = '${t.nas.V1}/Download/done.bin'`);
    set('error', "done_bytes = 1, error_code = 'dl_22', error_msg = 'Invalid server response (status=500)'");
  });
  return ids;
};

// The client: every answer is a result, a refusal with a code, or "gone"
class Client {
  constructor(t, token) { this.t = t; this.token = token; }
  async call(method, path, json) {
    let r;
    try { r = await this.t.call(method, `/${path}`, { as: 'nobody', json, headers: { Accept: 'application/json', ...(this.token ? { Authorization: `Bearer ${this.token}` } : {}) } }); } catch (e) { return { gone: e.code }; }
    const code = r.json && r.json.error && r.json.error.code;
    if (!code && (r.status === 502 || r.status === 503)) return { gone: r.status };
    if (code) return { status: r.status, code, message: r.json.error.message, ...(r.json.id ? { id: r.json.id } : {}) };
    return { status: r.status, json: r.json };
  }
}

exports.run = async (t) => {
  await t.quiet();
  const S = ['tasks:read', 'tasks:add', 'tasks:remove', 'files:delete'];
  const value = await t.token('admin', { name: 'service', scopes: S });
  const c = new Client(t, value), say = async (label, what) => { const r = await what; t.note(label, t.norm.value(r)); return r; };

  // Its whole life with one task
  t.note('the token looks as documented', /^dct_[A-Za-z0-9]{4,16}_[A-Za-z0-9]{16,}$/.test(value));
  const me = (await c.call('GET', 'me')).json;
  t.note('me', t.norm.value({ user: me.user, admin: me.admin, via: me.via, scopes: me.scopes, token: me.token, home_folder: me.home_folder, version: me.nas.version }));
  const src = 'http://files.lan/f/7000000/show.mkv?hold=2500000';
  const added = await say('add', c.call('POST', 'tasks', { source: src, folder: 'Download' }));
  const id = added.json.id;
  t.note('its id', /^[0-9a-f]{40}$/.test(id));
  await say('add again', c.call('POST', 'tasks', { source: src }));
  const looks = (x) => Object.fromEntries(['id', 'name', 'source', 'state', 'progress', 'size', 'done', 'error', 'location', 'in_temp'].map((k) => [k, x[k]]));
  // (A token may ask 120 times a minute: the waiting is done with the session)
  await t.until('it stands still', async () => { const x = await t.task(id); return x.state === 'downloading' && x.done === 2500000; });
  const half = (await c.call('GET', `tasks/${id}`)).json.task;
  t.note('while it downloads', looks(half));
  const list = (await c.call('GET', 'tasks?limit=1000')).json;
  t.note('the list says the same', { same: JSON.stringify(looks(list.tasks[0])) === JSON.stringify(looks(half)), keys: Object.keys(list) });
  await t.world('POST', 'open'); await t.world('POST', 'release');
  await t.state(id, 'done');
  t.note('done', looks((await c.call('GET', `tasks/${id}`)).json.task));
  await say('remove, the file stays', c.call('DELETE', `tasks/${id}?delete_files=false`));
  t.note('the file is there', fs.existsSync('/share/Download/show.mkv'));
  await say('remove again', c.call('DELETE', `tasks/${id}?delete_files=false`));
  await say('ask for it', c.call('GET', `tasks/${id}`));
  const two = await t.add(value, { source: 'http://files.lan/f/5000/one.bin' });
  await t.state(two, 'done');
  await say('remove with the file', c.call('DELETE', `tasks/${two}?delete_files=true`));
  t.note('the file is gone', !fs.existsSync('/share/Download/one.bin'));

  // Every refusal it has a text for
  const F = 'http://files.lan/f/1/a.bin', with_ = async (o) => new Client(t, await t.token('admin', { scopes: S, ...o }));
  const other = await with_({ ip_allow: ['192.168.7.7'] }), few = await with_({ rate_limit: 1 }), old = await with_({ name: 'old' }), bobs = new Client(t, await t.token('bob', { scopes: S, tasks: 'own' }));
  await t.db((d) => d.exec("UPDATE tokens SET expires_at = 1700000000 WHERE name = 'old'"));
  await t.add('alice', { source: 'http://files.lan/f/1/alices.bin', start: false });
  await few.call('GET', 'tasks');
  const refused = {
    token_invalid: new Client(t, `dct_abcdefgh_${'x'.repeat(43)}`).call('GET', 'tasks'), token_expired: old.call('GET', 'tasks'), not_signed_in: new Client(t, '').call('GET', 'tasks'), ip_not_allowed: other.call('GET', 'tasks'), rate_limited: few.call('GET', 'tasks'),
    duplicate_other_owner: bobs.call('POST', 'tasks', { source: 'http://files.lan/f/1/alices.bin' }), folder_not_allowed: (await with_({ folders: ['Media'] })).call('POST', 'tasks', { source: F, folder: 'Download' }), 'a folder that is not there': c.call('POST', 'tasks', { source: F, folder: 'Nothing' }),
    source_not_allowed: (await with_({ sources: ['magnet'] })).call('POST', 'tasks', { source: F }), magnet_invalid: c.call('POST', 'tasks', { source: 'magnet:?dn=x' }), bt_unavailable: c.call('POST', 'tasks', { source: `magnet:?xt=urn:btih:${'a'.repeat(40)}` }), url_not_supported: c.call('POST', 'tasks', { source: 'x' }),
    not_found: c.call('GET', `tasks/${'0'.repeat(40)}`), "another account's task": bobs.call('GET', `tasks/${(await t.call('GET', '/tasks', { as: 'alice' })).json.tasks[0].id}`),
  };
  for (const [l, p] of Object.entries(refused)) await say(`refusal: ${l}`, p);
  // Which scope is missing is read from the English text
  const kept = await t.add('admin', { source: 'http://files.lan/f/1/kept.bin', start: false });
  for (const [l, scopes, m, p] of [['read', ['stats:read'], 'GET', 'tasks'], ['add', ['tasks:read'], 'POST', 'tasks'], ['remove', ['tasks:read'], 'DELETE', `tasks/${id}?delete_files=false`], ['files', ['tasks:remove'], 'DELETE', `tasks/${kept}?delete_files=true`]]) {
    const r = await new Client(t, await t.token('admin', { scopes })).call(m, p, m === 'POST' ? { source: F } : undefined);
    t.note(`missing scope: ${l}`, { ...r, read: (/(?:needs the|lacks the scope) ([a-z]+:[a-z]+)/.exec(r.message) || [])[1] });
  }

  await t.call('DELETE', `/tasks/${kept}`);

  // Every state
  const ids = await exports.nine(t);
  const all = (await c.call('GET', 'tasks?limit=1000')).json.tasks;
  for (const s of Object.keys(STATES)) {
    const x = all.find((y) => y.id === ids[s]), y = (await c.call('GET', `tasks/${ids[s]}`)).json.task;
    t.note(`state: ${s}`, t.norm.value(x));
    t.note(`state: ${s}, alone`, { same: JSON.stringify(looks(x)) === JSON.stringify(looks(y)) });
  }
  t.note('states: limits', Object.fromEntries(await Promise.all([0, 1, 1000, 1001, -1, 'x', ''].map(async (n) => [n, (await c.call('GET', `tasks?limit=${n}`)).json.tasks.length]))));
  await t.req('states: counted', 'GET', '/stats', { as: await t.token('admin', { scopes: ['stats:read'] }) });
  const filters = {};
  for (const f of [...Object.keys(STATES), 'active', 'all', 'down', 'x']) filters[f] = (await c.call('GET', `tasks?state=${f}`)).json.tasks.map((x) => Object.keys(ids).find((k) => ids[k] === x.id) || x.name).sort();
  t.note('states: as filters', filters);

  // What goes wrong elsewhere never looks like "gone"
  const ask = async () => { const r = {}; for (const [m, p, j] of [['GET', 'me'], ['GET', 'tasks?limit=1000'], ['POST', 'tasks', { source: `${F}?${Math.random()}` }], ['GET', `tasks/${ids.done}`], ['DELETE', `tasks/${'0'.repeat(40)}?delete_files=false`]]) { const x = await c.call(m, p, j); r[`${m} ${p.replace(ids.done, '{id}').replace(/0{40}/, '{missing}')}`] = x.gone ? `gone ${x.gone}` : `${x.status} ${x.code || ''}`.trim(); } return r; };
  t.signin.mode = 'down';
  t.note('QTS does not answer', await ask());
  t.signin.mode = 'up';
  await t.dcd.stop();
  fs.rmSync(`${t.dcd.root}/bin/dc-dl`);
  await t.dcd.start();
  t.note('no download engine', await ask());
  await t.dcd.stop();
  // A connection that was still open is reset, new ones are refused
  await c.call('GET', 'me');
  t.note('no daemon', await ask());
};
