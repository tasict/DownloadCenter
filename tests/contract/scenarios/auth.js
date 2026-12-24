// Who gets in, who is refused and with what, route by route.
'use strict';
exports.bt = false;

// Every route of contract.json, with ids that lead nowhere. The matrix below
// only asks with callers who are refused, or with a request that changes
// nothing.
const ID = '0123456789012345678901234567890123456789';
const ROUTES = require('../contract.json').routes.map((r) => r.route.replace('/tasks/{id}', `/tasks/${ID}`).replace('{id}', 'x').replace(/\{\w+\}/, 'y'));
ROUTES.push(`DELETE /tasks/${ID}?delete_files=true`);
// Routes a regular user's empty request would do something on
const ACTS = new Set(['POST /logout', 'GET /events/stream']);

exports.run = async (t) => {
  const short = (r) => (r.json && r.json.error ? `${r.status} ${r.json.error.code}: ${r.json.error.message}` : String(r.status));
  const matrix = async (label, routes, o) => {
    const got = {};
    for (const r of routes) {
      const [m, p] = r.split(' ');
      got[r] = short(await t.call(m, p, { body: m === 'GET' || m === 'DELETE' ? undefined : '', ...o }));
    }
    t.note(label, got);
  };
  const narrow = await t.token('admin', { scopes: ['stats:read'], rate_limit: 1000 });
  await matrix('nobody', ROUTES, { as: 'nobody' });
  await matrix('a token that may only read statistics', ROUTES.filter((r) => r !== 'GET /stats' && r !== 'GET /me'), { as: narrow });
  await matrix('a token that may only find downloads', ['GET /stats', 'GET /search/sources'], { as: await t.token('admin', { scopes: ['search:use'] }) });
  await matrix('a session without the CSRF header', ROUTES.filter((r) => !r.startsWith('GET')), { as: 'admin', headers: { 'X-Requested-With': null } });
  await matrix('a regular user', ROUTES.filter((r) => !ACTS.has(r)), { as: 'alice' });
  const all = await t.token('alice', { scopes: ['tasks:read', 'tasks:add', 'tasks:control', 'tasks:remove', 'files:delete', 'stats:read', 'events:read', 'notify:manage', 'search:use'], rate_limit: 1000 });
  await matrix("a regular user's token", ROUTES.filter((r) => !ACTS.has(r)), { as: all });
  await matrix('without files:delete', [`DELETE /tasks/${ID}?delete_files=true`, `DELETE /tasks/${ID}?delete_files=1`, `DELETE /tasks/${ID}?delete_files=TRUE`], { as: await t.token('admin', { scopes: ['tasks:remove'] }) });

  // One request, several reasons to refuse it: which one is given
  const twice = async (label, method, path, o) => t.note(`both: ${label}`, short(await t.call(method, path, { as: 'nobody', ...o })));
  const away = await t.token('admin', { scopes: ['stats:read'], ip_allow: ['192.168.7.7'], rate_limit: 1 });
  const bearer = (v) => ({ headers: { Authorization: `Bearer ${v}` } });
  await twice('a token in the address, not signed in', 'GET', '/tasks?token=x', {});
  await twice('a token in the address, no CSRF header', 'POST', '/tasks?token=x', { as: 'admin', body: '', headers: { 'X-Requested-With': null } });
  await twice('a wrong token, a page only for the web', 'GET', '/tokens', bearer('dct_aaaaaaaa_x'));
  await twice('a token from a wrong address, a page only for the web', 'GET', '/tokens', { ...bearer(away), from: '10.77.0.70' });
  await twice('a token from a wrong address, too often', 'GET', '/stats', { ...bearer(away), from: '10.77.0.70' });
  await twice('a token for a page only for the web and for administrators', 'GET', '/analytics', { as: all });
  await twice('a token without the scope, a wrong body', 'POST', '/tasks', { as: narrow, body: '{' });
  await twice('a token without the scope, a missing task', 'GET', `/tasks/${ID}`, { as: narrow });
  await twice('no privilege, no CSRF header', 'POST', '/tasks', { as: 'mallory', body: '', headers: { 'X-Requested-With': null } });
  await twice('no CSRF header, not an administrator', 'PUT', '/analytics', { as: 'alice', body: '{', headers: { 'X-Requested-With': null } });
  await twice('not an administrator, a wrong body', 'PUT', '/analytics', { as: 'alice', body: '{' });
  await twice('a wrong body, a missing task', 'PATCH', `/tasks/${ID}`, { as: 'admin', body: '{' });
  await twice('a wrong body, a source the token may not add', 'POST', '/tasks', { as: await t.token('admin', { scopes: ['tasks:add'], sources: ['magnet'] }), body: '{' });
  await twice('several tasks: an unknown action without the scope', 'POST', '/tasks/bulk', { as: await t.token('admin', { scopes: ['tasks:control'] }), json: { action: 'x', ids: 'all' } });
  await twice('the token counts, not the cookie', 'GET', '/tokens', { headers: { Authorization: `Bearer ${narrow}`, Cookie: 'NAS_SID=sid-admin' } });
  await twice('a wrong token is no matter of the cookie', 'GET', '/stats', { headers: { Authorization: 'Bearer dct_aaaaaaaa_x', Cookie: 'NAS_SID=sid-admin' } });

  // Credentials: where they may be, which one counts
  const me = (label, o) => t.req(label, 'GET', o.path || '/me', { as: 'nobody', pick: (j) => (j.error ? j : { user: j.user, admin: j.admin, via: j.via }), ...o });
  await me('cookie', { headers: { Cookie: 'a=b; NAS_SID=sid-alice; c=d' } });
  await me('X-NAS-SID', { headers: { 'X-NAS-SID': 'sid-alice' } });
  await me('X-NAS-SID before the cookie', { headers: { 'X-NAS-SID': 'sid-alice', Cookie: 'NAS_SID=sid-admin' } });
  await me('unknown sid', { headers: { Cookie: 'NAS_SID=sid-nobody' } });
  await me('malformed sid', { headers: { Cookie: 'NAS_SID=a%b"c' } });
  await me('no privilege', { headers: { Cookie: 'NAS_SID=sid-mallory' } });
  await me('second administrator', { headers: { Cookie: 'NAS_SID=sid-carol' } });
  for (const k of ['sid=x', 'sid=', 'token=x', 'access_token=x', 'SID=x', 'sid']) await me(`query ${k}`, { path: `/me?${k}`, headers: { Cookie: 'NAS_SID=sid-admin' } });
  for (const [l, v] of [['lower case', `bearer ${narrow}`], ['basic', 'Basic YWRtaW46eA=='], ['spaces', `Bearer   ${narrow}  `], ['wrong secret', `Bearer ${narrow.slice(0, -1)}`], ['garbage', 'Bearer x'], ['empty', 'Bearer ']]) {
    await me(`Authorization ${l}`, { headers: { Authorization: v, Cookie: 'NAS_SID=sid-admin' } });
  }
  t.note('what the sign-in program was asked', t.signin.asked.slice(0, 3));

  // The sign-in program is busy or gone: that is no sign-out
  t.signin.mode = 'busy';
  await me('sign-in busy', { headers: { Cookie: 'NAS_SID=sid-alice2' } });
  t.signin.mode = 'down';
  await me('sign-in down', { headers: { Cookie: 'NAS_SID=sid-alice3' } });
  await me('known sid while it is down', { headers: { Cookie: 'NAS_SID=sid-alice' } });
  t.signin.mode = 'up';

  // Address rules. Only the NAS's web server is believed about addresses
  const here = await t.token('admin', { ip_allow: ['10.77.0.0/24', '192.168.7.7'] });
  const from = (l, o) => t.req(l, 'GET', '/tasks?limit=1', { as: here, pick: (j) => j.error || 'in', ...o });
  await from('allowed address', { from: '10.77.0.50' });
  await from('allowed single address', { from: '192.168.7.7' });
  await from('other address', { from: '192.168.7.8' });
  await from('claimed without the secret', { from: '10.77.0.50', headers: { 'X-DC-Auth': null } });
  await from('claimed with a wrong secret', { from: '10.77.0.50', headers: { 'X-DC-Auth': '0'.repeat(32) } });
  await from('forwarded', { headers: { 'X-DC-Remote': null, 'X-Forwarded-For': '192.168.7.7, 10.77.0.50' } });

  // Limits
  const slow = await t.token('admin', { scopes: ['stats:read'], rate_limit: 3 });
  const codes = [];
  for (let i = 0; i < 5; i++) codes.push(short(await t.call('GET', i === 1 ? '/tasks' : '/stats', { as: slow })));
  t.note('three requests a minute', codes);
  const tries = [];
  for (let i = 0; i < 22; i++) tries.push(short(await t.call('GET', '/me', { as: 'nobody', from: '10.77.0.66', headers: { Authorization: 'Bearer dct_aaaaaaaa_x' } })));
  t.note('guessing from one address', tries);
  t.note('a good token from the same address', short(await t.call('GET', '/stats', { as: narrow, from: '10.77.0.66' })));
  t.note('a session from the same address', short(await t.call('GET', '/me', { from: '10.77.0.66' })));
  t.note('events of the refusals', await t.until('all are written', async () => { const e = (await t.call('GET', '/events?limit=500')).json.events.filter((x) => x.type === 'security.token_rejected' && x.data.ip === '10.77.0.66'); return e.length && { count: e.length, first: e[0].data }; }));
  t.note('a good token from another address', short(await t.call('GET', '/stats', { as: narrow, from: '10.77.0.67' })));

  // Taking the privilege away
  t.nas.grant('alice', false);
  await t.until('alice is refused', async () => (await t.call('GET', '/tasks', { as: 'alice' })).status === 403, 40000);
  await me('privilege withdrawn, session', { headers: { Cookie: 'NAS_SID=sid-alice' } });
  await me('privilege withdrawn, token', { headers: { Authorization: `Bearer ${all}`, 'X-DC-Remote': '127.0.0.1' } });
};
