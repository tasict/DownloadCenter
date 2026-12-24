// What accounts see of each other, where a regular user's files go, and that
// a regular user's or a program's task never reaches the NAS itself.
'use strict';
const fs = require('fs');
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const add = (label, json, o = {}) => t.req(`add ${label}`, 'POST', '/tasks', { json, as: 'alice', ...o });
  const stat = (p) => { const s = fs.lstatSync(p, { throwIfNoEntry: false }); return s ? { uid: s.uid, gid: s.gid, mode: (s.mode & 0o7777).toString(8), size: s.size } : null; };
  let r = await add('by alice', { source: 'http://files.lan/f/100/alice.bin' });
  const a = t.norm.bind('alice task', r.json.id);
  await t.until('alice done', async () => (await t.task(a, 'alice')).state === 'done');
  await t.req('as alice sees it', 'GET', `/tasks/${a}`, { as: 'alice', loose: ['started_at', 'active_secs'] });
  await t.req('as admin sees it', 'GET', `/tasks/${a}`, { loose: ['started_at', 'active_secs'] });
  await t.req('folder for alice', 'GET', `/tasks/${a}/folder`, { as: 'alice' });
  await t.req('folder for admin', 'GET', `/tasks/${a}/folder`);
  t.note('files of alice', { folder: stat('/share/homes/alice/Download'), file: stat('/share/homes/alice/Download/alice.bin') });
  for (const f of ['', 'list', 'Download', 'home/Download', '/home/Download', 'Public', 'homes/alice/Download', 'homes/bob', '/share/homes/alice/Download']) {
    await add(`with folder "${f}"`, { source: `http://files.lan/f/3/folder-${encodeURIComponent(f)}.bin`, folder: f, start: false });
  }
  await add('with a move', { source: 'http://files.lan/f/3/move.bin', move_to: 'Public', start: false });
  await add('with an empty move', { source: 'http://files.lan/f/3/nomove.bin', move_to: '', start: false });
  await add('with headers', { source: 'http://files.lan/f/3/headers.bin', headers: ['X: y'], start: false });
  // bob has no home folder
  r = await add('by bob', { source: 'http://files.lan/f/101/bob.bin' }, { as: 'bob' });
  const b = t.norm.bind('bob task', r.json.id);
  await t.until('bob done', async () => (await t.task(b, 'bob')).state === 'done');
  await t.req('as bob sees it', 'GET', `/tasks/${b}`, { as: 'bob', loose: ['started_at', 'active_secs'] });
  t.note('files of bob', { file: stat('/share/Public/bob.bin') });
  await add('the same address by another account', { source: 'http://files.lan/f/101/bob.bin', start: false });
  for (const p of [`/tasks/${b}`, `/tasks/${b}/files`, `/tasks/${b}/preview`]) await t.req(`alice asks for ${p.replace(b, 'bob')}`, 'GET', p, { as: 'alice' });
  await t.req('alice removes bob\'s', 'DELETE', `/tasks/${b}?delete_files=true`, { as: 'alice' });
  await t.req('alice filters by owner', 'GET', '/tasks?owner=bob', { as: 'alice', pick: (j) => j.tasks });
  await t.req('admin filters by owner', 'GET', '/tasks?owner=bob', { pick: (j) => j.tasks.map((x) => x.name) });

  // The NAS's own addresses
  const reach = async (label, source, as, headers) => {
    const x = await t.call('POST', '/tasks', { as, json: { source }, headers });
    if (x.status !== 200) { t.note(`reach ${label}`, x.json); return; }
    const s = await t.state(x.json.id, 'done', 'error');
    t.note(`reach ${label}`, { state: s.state, error: s.error, caller: s.caller });
    await t.call('DELETE', `/tasks/${x.json.id}`);
  };
  const self = { 'the address': 'http://10.77.0.1:8899/in.txt', loopback: 'http://127.0.0.1:8899/in.txt', 'a name': 'http://nas.lan:8899/in.txt', 'a number': 'http://2130706433:8899/in.txt',
    'IPv6 loopback': 'http://[::1]:8899/in.txt', 'mapped IPv4': 'http://[::ffff:10.77.0.1]:8899/in.txt', 'a redirect': 'http://files.lan/r/302?to=http%3A%2F%2F127.0.0.1%3A8899%2Fin.txt', localhost: 'http://localhost:8899/in.txt' };
  const token = await t.token('admin', { scopes: ['tasks:read', 'tasks:add'] });
  for (const [l, u] of Object.entries(self)) {
    await reach(`${l}, alice`, u, 'alice');
    await reach(`${l}, admin`, u, 'admin');
    await reach(`${l}, token of admin`, u, token);
  }
  for (const via of ['webmcp', 'link', 'widget', 'nonsense']) await reach(`via ${via}`, self['the address'], 'admin', { 'X-DC-Via': via });
  for (const [l, as] of [['alice', 'alice'], ['admin', 'admin'], ['token', token]]) {
    await t.req(`extract from the NAS, ${l}`, 'POST', '/tasks/extract', { as, json: { url: 'http://10.77.0.1:8899/' }, pick: (j) => j.error || Object.keys(j) });
  }
};
