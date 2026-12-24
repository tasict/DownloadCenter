// Order, filters, pages and the commands for many tasks at once.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const ids = {};
  for (const [n, size] of [['e', 5], ['b', 1], ['d', 4], ['a', 2], ['c', 3], ['F', 6]]) {
    const r = await t.call('POST', '/tasks', { json: { source: `http://files.lan/f/${size}/${n}.bin`, start: false } });
    ids[n] = t.norm.bind(`task ${n}`, r.json.id);
    await t.sleep(1100); // created_at has seconds
  }
  const other = t.norm.bind('task of carol', (await t.call('POST', '/tasks', { as: 'carol', json: { source: 'http://files.lan/f/9/carol.bin', start: false } })).json.id);
  const names = (j) => (j.error ? j : { names: j.tasks.map((x) => x.name), next: j.next, counts: j.counts });
  const list = (q, o = {}) => t.req(`list ${q}`, 'GET', `/tasks?${q}`, { pick: names, ...o });
  for (const q of ['', 'sort=name', 'sort=name&order=desc', 'sort=NAME', 'sort=created&order=desc', 'sort=size', 'sort=nonsense', 'state=paused', 'state=waiting', 'state=nonsense', 'state=done', 'kind=url', 'kind=http', 'kind=torrent', 'q=B', 'q=files.lan', 'q=nothing',
    'owner=carol', 'owner=nobody', 'limit=2', 'limit=0', 'limit=-1', 'limit=x', 'limit=5000', 'limit=2&sort=name&order=desc', 'after=nonsense&limit=2', 'state=paused&state=done', 'sort=status', 'sort=progress', 'sort=eta', 'sort=elapsed']) await list(q);
  await t.req('second page', 'GET', `/tasks?limit=2&after=${ids.b}`, { pick: names });
  await t.req('last page', 'GET', `/tasks?limit=2&after=${ids.F}`, { pick: names });

  const bulk = async (label, json, o = {}) => {
    await t.req(`bulk ${label}`, 'POST', '/tasks/bulk', { json, ...o });
    t.note(`order after ${label}`, (await t.call('GET', '/tasks')).json.tasks.map((x) => `${x.name} ${x.state}`));
  };
  const pick = (...n) => n.map((x) => ids[x]);
  await bulk('top', { action: 'top', ids: pick('a', 'c') });
  await bulk('bottom', { action: 'bottom', ids: pick('c', 'e') });
  await bulk('up', { action: 'up', ids: pick('d', 'F') });
  await bulk('down', { action: 'down', ids: pick('a', 'b') });
  await bulk('move before', { action: 'move', ids: pick('F', 'e'), before: ids.a });
  await bulk('move after', { action: 'move', ids: pick('F'), after: ids.b });
  await bulk('move nowhere', { action: 'move', ids: pick('F') });
  await bulk('move both ways', { action: 'move', ids: pick('F'), before: ids.a, after: ids.b });
  await bulk('move to a missing anchor', { action: 'move', ids: pick('F'), before: 'x' });
  await bulk('move onto itself', { action: 'move', ids: pick('F'), before: ids.F });
  await bulk('unknown action', { action: 'explode', ids: 'all' });
  await bulk('no ids', { action: 'pause' });
  await bulk('odd ids', { action: 'pause', ids: [1, null, 'x', ids.a, ids.a] });
  await bulk('ids as text', { action: 'pause', ids: ids.a });
  await bulk('trackers', { action: 'add_public_trackers', ids: 'all' });
  await t.req('bulk by a regular user', 'POST', '/tasks/bulk', { as: 'alice', json: { action: 'remove', ids: [ids.a, other] } });
  await t.req('bulk without the scope', 'POST', '/tasks/bulk', { as: await t.token('admin', { scopes: ['tasks:control'] }), json: { action: 'remove', ids: pick('a') } });
  await t.req('bulk with files without the scope', 'POST', '/tasks/bulk', { as: await t.token('admin', { scopes: ['tasks:remove'] }), json: { action: 'remove', ids: pick('a'), delete_files: true } });
  const own = await t.token('admin', { scopes: ['tasks:read', 'tasks:remove', 'tasks:control'], tasks: 'own' });
  await t.req('a token for its own tasks', 'GET', '/tasks', { as: own, pick: names });
  await t.req('order as seen by carol', 'GET', '/tasks', { as: 'carol', pick: names });
  await bulk('remove', { action: 'remove', ids: pick('a', 'b') });
  await bulk('remove completed, by id', { action: 'remove', ids: pick('c'), completed: true });
  await bulk('remove completed', { action: 'remove', ids: 'all', completed: true });
  await t.req('history of all', 'GET', '/history', { pick: (j) => j.tasks.map((x) => x.name).sort() });
  await t.req('history limit', 'GET', '/history?limit=1', { pick: (j) => j.tasks.length });
  await t.req('history of alice', 'GET', '/history', { as: 'alice' });
  // A password in an address is never shown, but it is searched
  await t.add('admin', { source: 'http://user:Pa55w0rd@files.lan/f/5/secret.bin', start: false });
  for (const q of ['Pa55w0rd', 'user:', 'secret.bin']) await t.req(`list q=${q}, in an address with a password`, 'GET', `/tasks?q=${q}`, { pick: (j) => j.tasks.map((x) => [x.name, x.source]) });
  await bulk('remove everything', { action: 'remove', ids: 'all', delete_files: true });
};
