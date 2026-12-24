// The caller, tokens, folders, settings, the schedule, proxies, site accounts.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  const free = ['free', 'time'];
  for (const as of ['admin', 'carol', 'alice', 'bob']) await t.req(`me ${as}`, 'GET', '/me', { as, loose: free });
  await t.req('me in Chinese', 'GET', '/me', { headers: { 'X-DC-Lang': 'TCH' }, loose: free });
  const made = [];
  const tk = async (label, as, json, o = {}) => {
    const answer = await t.req(`token ${label}`, 'POST', '/tokens', { as, json, ...o });
    if (answer.json && answer.json.token) made.push(answer.json.token.id);
    return answer;
  };
  const S = ['tasks:read', 'tasks:add'];
  let r = await tk('full', 'admin', { name: ' hide ', scopes: S, folders: ['Download', '/Media'], sources: ['http', 'magnet'], ip_allow: ['10.0.0.0/8'], rate_limit: 5, expires_days: 30, tasks: 'all' });
  const id = r.json.token.id;
  await t.req('me with it', 'GET', '/me', { as: r.json.value, from: '10.1.1.1', loose: free });
  await tk('plain', 'admin', { name: 'a', scopes: S });
  await tk('no name', 'admin', { scopes: S });
  await tk('no scopes', 'admin', { name: 'a', scopes: [] });
  await tk('unknown scope', 'admin', { name: 'a', scopes: ['x:y'] });
  await tk('unknown and known scope', 'admin', { name: 'a', scopes: ['x:y', 'tasks:read'] });
  await tk('unknown source', 'admin', { name: 'a', scopes: S, sources: ['gopher'] });
  await tk('bad address', 'admin', { name: 'a', scopes: S, ip_allow: ['x'] });
  await tk('bad folder', 'admin', { name: 'a', scopes: S, folders: ['Nowhere'] });
  await tk('negative limit', 'admin', { name: 'a', scopes: S, rate_limit: -1 });
  await tk('settings for a regular user', 'alice', { name: 'a', scopes: ['settings:write'] });
  await tk('all tasks for a regular user', 'alice', { name: 'a', scopes: S, tasks: 'all' });
  await t.nextSecond();
  await tk('folders for a regular user', 'alice', { name: 'a', scopes: S, folders: ['Media'] });
  await tk('by a token', r.json.value, { name: 'a', scopes: S }, { from: '10.1.1.1' });
  // Those of one second come in no particular order
  const order = (token) => made.indexOf(token.id);
  await t.req('tokens', 'GET', '/tokens', { pick: (j) => { j.tokens.sort((a, b) => order(a) - order(b)); return j; } });
  await t.req('tokens of alice', 'GET', '/tokens', { as: 'alice' });
  await t.req('all tokens', 'GET', '/tokens?all=1', { pick: (j) => (j.tokens || []).length });
  for (const [l, j] of Object.entries({ name: { name: 'renamed' }, scopes: { scopes: ['stats:read'] }, 'no scopes': { scopes: [] }, forever: { expires_days: 0 }, days: { expires_days: 7 }, nothing: {}, tasks: { tasks: 'own' }, lists: { folders: [], sources: null, ip_allow: [] } })) await t.req(`edit token ${l}`, 'PATCH', `/tokens/${id}`, { json: j });
  await t.req("alice edits admin's token", 'PATCH', `/tokens/${id}`, { as: 'alice', json: { name: 'x' } });
  await t.req("carol edits admin's token", 'PATCH', `/tokens/${id}`, { as: 'carol', json: { name: 'by carol' } });
  const old = r.json.value;
  r = await t.req('regenerate', 'POST', `/tokens/${id}/regenerate`, { json: {} });
  await t.req('the old value', 'GET', '/stats', { as: old });
  await t.req('the new value', 'GET', '/stats', { as: r.json.value, loose: free });
  await t.req('audit', 'GET', '/tokens/audit', { pick: (j) => ({ keys: Object.keys(j), first: j[Object.keys(j)[0]][0] }) });
  await t.req('revoke', 'DELETE', `/tokens/${id}`);
  await t.req('revoke again', 'DELETE', `/tokens/${id}`);
  await t.req('the revoked value', 'GET', '/stats', { as: r.json.value });
  // Last, so that a build with limits shows it here only
  await tk('huge limit', 'admin', { name: 'a', scopes: S, rate_limit: 100000 });
  await tk('long name', 'admin', { name: 'x'.repeat(300), scopes: S });

  await t.req('prefs', 'PUT', '/me/prefs', { as: 'alice', json: { theme: 'dark', notice: 3, deep: { a: [1, null] }, gone: 1 } });
  await t.req('prefs merge', 'PUT', '/me/prefs', { as: 'alice', json: { gone: null, theme: 'light' } });
  await t.req('prefs now', 'GET', '/me', { as: 'alice', pick: (j) => j.prefs });
  await t.req('prefs too large', 'PUT', '/me/prefs', { as: 'alice', json: { x: 'y'.repeat(200000) } });
  await t.req('users', 'GET', '/users');
  await t.req('stats admin', 'GET', '/stats', { loose: free });
  await t.req('stats alice', 'GET', '/stats', { as: 'alice', loose: free });

  const f = (label, q, o = {}) => t.req(`folders ${label}`, 'GET', `/folders${q}`, { loose: free, ...o });
  await f('top', ''); await f('of alice', '', { as: 'alice' }); await f('of bob', '', { as: 'bob' }); await f('alice elsewhere', '?path=Media', { as: 'alice' });
  await f('Download', '?path=Download'); await f('with slashes', '?path=/Download/'); await f('free only', '?path=Download&free_only=1'); await f('missing', '?path=Nowhere'); await f('up', '?path=Download/..'); await f('homes', '?path=homes'); await f("alice's home", '?path=homes/alice');
  await f('of a narrow token', '', { as: await t.token('admin', { scopes: ['tasks:add'], folders: ['Media'] }) });
  const mk = (label, json) => t.req(`make folder ${label}`, 'POST', '/folders', { json });
  await mk('new', { path: 'Download', name: 'new' }); await mk('again', { path: 'Download', name: 'new' }); await mk('bad name', { path: 'Download', name: 'a/b' }); await mk('hidden', { path: 'Download', name: '.x' }); await mk('at the top', { path: '', name: 'x' }); await mk('in nowhere', { path: 'Download/none', name: 'x' }); await mk('in the homes', { path: 'homes', name: 'x' }); await mk('for alice', { path: 'homes/alice/Download', name: 'mine' });
  await f('after making', '?path=Download');
  t.note('owner of the folder for alice', require('fs').statSync('/share/homes/alice/Download/mine').uid);

  await t.req('settings', 'GET', '/settings', { loose: ['free'] });
  const put = (label, json, pick) => t.req(`put ${label}`, 'PUT', '/settings', { json, pick: (j) => (j.error ? (/Invalid settings format/.test(j.error.message) ? { code: j.error.code } : j) : pick(j.settings)) });
  await put('nested', { settings: { bt: { max_down: 5000 } } }, (s) => s.bt);
  await put('flat', { bt: { max_up: 7 }, auto_remove: 'completed' }, (s) => [s.bt, s.auto_remove]);
  await put('nothing', {}, (s) => Object.keys(s));
  await put('unknown key', { nonsense: 1 }, (s) => Object.keys(s).length);
  await put('out of range', { bt: { max_num: 100000, max_down: -5 }, torrent: { max_conn: -1, lt_port_from: 70000, lt_port_to: 1 } }, (s) => [s.bt, s.torrent]);
  await put('wrong type', { bt: { max_down: 'x' } }, (s) => s.bt);
  await put('folder', { temp_dir: 'Media', move_dir: 'Download/new' }, (s) => [s.temp_dir, s.move_dir]);
  await put('missing folder', { temp_dir: 'Nowhere' }, (s) => s.temp_dir);
  await put('homes as folder', { temp_dir: 'homes' }, (s) => s.temp_dir);
  await put('v4', { v4_takeover: true }, (s) => s.v4_takeover);
  await put('proxies', { proxy: { profiles: [{ id: 'px_a', name: 'A', type: 'http', host: '10.77.0.2', port: 3128, user: 'u' }, { id: 'px_b', name: 'B', type: 'socks5', host: '10.77.0.2', port: 1080 }], url_default: 'px_a' }, proxy_passwords: { px_a: 'pw' } }, (s) => s.proxy);
  await put('one proxy less', { proxy: { profiles: [{ id: 'px_a', name: 'A2' }] } }, (s) => s.proxy);
  await t.req('proxies for tasks', 'GET', '/proxies');
  await t.req('proxies for alice', 'GET', '/proxies', { as: 'alice' });
  await put('no proxies', { proxy: { profiles: [], url_default: '' } }, (s) => s.proxy);
  for (const [l, j] of Object.entries({ nothing: {}, refused: { type: 'http', host: '10.77.0.2', port: 9 }, type: { type: 'x', host: '10.77.0.2', port: 80 } })) await t.req(`proxy test ${l}`, 'POST', '/settings/proxy-test', { json: j, loose: ['ms'] });
  await t.req('port test without consent', 'POST', '/settings/port-test', { json: {} });
  await t.req('settings by a token', 'GET', '/settings', { as: await t.token('admin', { scopes: ['settings:read'] }), pick: (j) => Object.keys(j) });

  await t.req('schedule', 'GET', '/schedule');
  const day = '0'.repeat(24);
  for (const [l, j] of Object.entries({ on: { enabled: true, days: Array(7).fill('1'.repeat(24)) }, off: { enabled: false }, 'six days': { days: Array(6).fill(day) }, 'short day': { days: Array(7).fill('0') }, 'bad digit': { days: Array(7).fill('3'.repeat(24)) }, 'all off': { enabled: true, days: Array(7).fill(day) } })) await t.req(`set schedule ${l}`, 'PUT', '/schedule', { json: j });
  await t.req('schedule after', 'GET', '/schedule');
  await t.req('set schedule back', 'PUT', '/schedule', { json: { enabled: false } });

  const acc = (label, json, as = 'alice') => t.req(`account ${label}`, 'POST', '/accounts', { as, json, loose: ['id'] });
  await acc('empty', {});
  r = await acc('site', { kind: 'site', host: 'files.lan', username: 'u', secret: 'p%40ss' });
  await acc('the same site again', { kind: 'site', host: 'FILES.lan', username: 'u2', secret: 'x' });
  await acc('unknown kind', { kind: 'x', host: 'files.lan' });
  await acc('site without a host', { kind: 'site', username: 'u', secret: 'x' });
  await acc('cookies', { kind: 'cookies', host: 'files.lan', secret: 'a=b; c=d' });
  await t.req('accounts', 'GET', '/accounts', { as: 'alice', loose: ['id'], pick: (j) => { j.accounts.sort((x, y) => (x.kind + x.username < y.kind + y.username ? -1 : 1)); return { ...j, services: j.services.map((s) => ({ ...s, service: s.id })) }; } });
  await t.req('accounts of admin', 'GET', '/accounts');
  const a = r.json && (r.json.id || (r.json.account && r.json.account.id));
  if (a) {
    t.norm.bind('account', String(a));
    await t.req('edit account', 'PATCH', `/accounts/${a}`, { as: 'alice', json: { username: 'v' } });
    await t.req("admin edits alice's account", 'PATCH', `/accounts/${a}`, { json: { username: 'w' } });
    await t.req('verify account', 'POST', `/accounts/${a}/verify`, { as: 'alice', json: {} });
    await t.req('delete account', 'DELETE', `/accounts/${a}`, { as: 'alice' });
  }
  // The account goes with a download from that site
  await t.req('site account again', 'POST', '/accounts', { as: 'alice', json: { kind: 'site', host: 'files.lan', username: 'alice', secret: 'se:cret' }, pick: (j) => Object.keys(j) });
  const dl = await t.add('alice', { source: 'http://files.lan/f/80/private.bin?auth=alice:se:cret' });
  t.note('download with the account', { state: (await t.state(dl, 'done', 'error')).state });
  await t.req('delete a missing account', 'DELETE', '/accounts/999', { as: 'alice' });
  await t.req('public trackers', 'GET', '/trackers/public', { loose: ['updated', 'count', 'trackers', 'list', 'fetched_at'] });
  await t.req('logs', 'GET', '/diagnostics/logs', { as: 'alice' });
  await t.req('logout', 'POST', '/logout', { as: 'carol', json: {} });
};
