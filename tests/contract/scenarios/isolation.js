// What belongs to one account, asked for by the others: every route that names
// something, and every list. Afterwards everything of bob's is as it was.
'use strict';
const { routes } = require('../contract.json');
exports.bt = false;

exports.run = async (t) => {
  await t.quiet({ http: { max_num: 10 } });
  const F = 'http://files.lan/f/3', as = 'bob';
  const make = async (p, json) => { const r = await t.call('POST', p, { as, json }); if (r.status > 202) throw new Error(`${p}: ${r.text}`); return r.json; };
  const task = await t.add(as, { source: `${F}/bobs.bin`, start: false }), gone = await t.add(as, { source: `${F}/bobs-old.bin` });
  await t.state(gone, 'done');
  await t.call('DELETE', `/tasks/${gone}`, { as });
  const own = {
    tasks: task, accounts: (await make('/accounts', { kind: 'site', host: 'files.lan', username: 'bob', secret: 'pw' })).account.id, tokens: (await make('/tokens', { name: "bob's", scopes: ['stats:read'] })).token.id,
    channels: (await make('/channels', { service: 'gotify', name: "bob's", config: { server: 'http://hooks.lan/hook', token: 'tk' } })).channel.id, webhooks: (await make('/webhooks', { url: 'http://hooks.lan/hook/bob', name: "bob's" })).webhook.id, search: (await make('/search', { q: 'bob' })).id,
  };
  for (const [k, v] of Object.entries(own)) t.norm.bind(`bob's ${k}`, String(v));
  const everything = async () => { const r = {}; for (const p of [`/tasks/${task}`, '/tasks', '/history', '/accounts', '/tokens', '/channels', '/webhooks']) r[p.replace(task, '{id}')] = (await t.call('GET', p, { as })).text; return r; };
  const S = ['tasks:read', 'tasks:add', 'tasks:control', 'tasks:remove', 'files:delete', 'events:read', 'notify:manage', 'search:use', 'stats:read'];
  const others = { alice: 'alice', "alice's token": await t.token('alice', { scopes: S }), "an administrator's token, own tasks": await t.token('admin', { scopes: S, tasks: 'own' }) };
  const admins = { 'an administrator': 'admin', "an administrator's token, all tasks": await t.token('admin', { scopes: S, tasks: 'all' }) };

  // --- one thing: every route with an id
  const said = (r) => (r.status === 200 ? '200' : `${r.status} ${r.json && r.json.error ? r.json.error.code : ''}`);
  const ask = async (who, x) => {
    const [method, p] = x.route.split(' '), kind = p.split('/')[1];
    const r = await t.call(method, p.replace('{id}', own[kind]).replace(/\{\w+\}/, 'x'), { as: who, json: method === 'GET' ? undefined : {} });
    return said(r);
  };
  const one = routes.filter((x) => { const k = x.route.split('/')[1]; return x.route.includes('{id}') && own[k] && !x.admin && !x.route.includes('/search/plugins'); });
  const before = await everything();
  for (const [l, who] of Object.entries(others)) { const out = {}; for (const x of one) out[x.route] = await ask(who, x); t.note(`${l}: what is bob's`, out); }
  const after = await everything();
  t.note("bob's is as it was", Object.fromEntries(Object.keys(before).map((k) => [k, before[k] === after[k]])));
  // Without changing anything: only what an administrator may read
  for (const [l, who] of Object.entries(admins)) { const out = {}; for (const x of one.filter((y) => y.route.startsWith('GET'))) out[x.route] = await ask(who, x); t.note(`${l}: may read`, out); }

  // --- lists, with the parameters that ask for more
  await t.add('alice', { source: `${F}/alices.bin`, start: false });
  await t.add('admin', { source: `${F}/admins.bin`, start: false });
  await t.call('POST', '/channels', { json: { service: 'gotify', name: "admin's", config: { server: 'http://hooks.lan/hook', token: 'tk' } } });
  const who = { ...others, ...admins, 'an administrator, by a tool of the page': ['admin', 'webmcp'], 'an administrator, from a link': ['admin', 'link'], 'an administrator, from the widget': ['admin', 'widget'] };
  const lists = { '/tasks': (j) => j.tasks.map((x) => x.name), '/tasks?owner=bob': (j) => j.tasks.map((x) => x.name), '/tasks?q=bobs': (j) => j.tasks.map((x) => x.name), '/history': (j) => j.tasks.map((x) => x.name), '/history?owner=bob': (j) => j.tasks.map((x) => x.name),
    '/events?limit=200': (j) => [...new Set(j.events.map((e) => (e.data && e.data.task ? e.data.task.name : e.type)))], '/channels': (j) => j.channels.map((x) => x.name), '/channels?all=1': (j) => j.channels.map((x) => x.name), '/webhooks?all=1': (j) => j.webhooks.map((x) => x.name),
    '/tokens?all=1': (j) => [...new Set(j.tokens.map((x) => x.owner))], '/tokens/audit?all=1': (j) => [...new Set(j.audit.map((x) => x.owner))], '/accounts?all=1': (j) => (j.accounts || []).map((x) => x.username), '/widget/queue?size=l&show=all': (j) => (j.items || []).map((x) => `${x.title}: ${x.detail}`) };
  for (const [l, w] of Object.entries(who)) {
    const out = {};
    for (const [p, f] of Object.entries(lists)) { const r = await t.call('GET', p, { as: Array.isArray(w) ? w[0] : w, headers: Array.isArray(w) ? { 'X-DC-Via': w[1] } : undefined }); out[p] = r.status === 200 ? f(r.json).sort() : said(r); }
    t.note(`${l}: lists`, out);
  }
  const text = async (a, line) => (await t.call('POST', '/commands', { as: a, json: { text: line, locale: 'en' } })).json;
  for (const l of ['/list', '/status', '/info 1', '/pause all']) t.note(`alice types ${l}`, t.norm.value(await text('alice', l)));
  t.note("bob's task after that", (await t.task(task, 'bob')).state);
  t.note('numbers', { alice: (await t.call('GET', '/tasks', { as: 'alice' })).json.counts, admin: (await t.call('GET', '/tasks')).json.counts });

  // --- tokens: an administrator at the page may see and revoke them all
  const T = `/tokens/${own.tokens}`, alive = async () => (await t.call('GET', '/tokens', { as })).json.tokens.filter((x) => x.name === "bob's" && !x.revoked).length;
  for (const [l, a, via] of [['alice', 'alice'], ['a tool of the page', 'admin', 'webmcp'], ['a link', 'admin', 'link'], ['the widget', 'admin', 'widget']]) {
    const r = await t.call('DELETE', T, { as: a, headers: via ? { 'X-DC-Via': via } : undefined });
    t.note(`revoked by ${l}`, { status: r.status, json: r.json, left: await alive() });
  }
  t.note("bob's audit log", (await t.call('GET', '/tokens/audit', { as })).json.audit.map((x) => ({ ...t.norm.value(x), token_id: x.token_id === own.tokens })));
  await t.req('an administrator changes it', 'PATCH', T, { json: { name: 'x' } });
  await t.req('an administrator renews it', 'POST', `${T}/regenerate`, { json: {} });

  // --- an administrator changes what is bob's
  for (const [l, m, p, json] of [['the task', 'PATCH', `/tasks/${task}`, { comment: 'from above' }], ['the account', 'PATCH', `/accounts/${own.accounts}`, { username: 'x' }], ['the channel', 'PATCH', `/channels/${own.channels}`, { name: 'x' }], ['the webhook', 'DELETE', `/webhooks/${own.webhooks}`], ['the task, away', 'DELETE', `/tasks/${task}`]]) {
    const r = await t.call(m, p, { json });
    t.note(`an administrator changes ${l}`, { status: r.status, error: r.json.error });
  }
  await t.req("what is left of bob's", 'GET', '/tasks', { as, pick: (j) => j.tasks });

  // --- the language an account is told things in: only the page sets it
  const lang = async () => (await t.call('GET', '/me', { as: 'alice' })).json.prefs.lang;
  const L = {};
  L.never = await lang();
  await t.call('GET', '/me', { as: 'alice', headers: { 'X-DC-Lang': 'JPN' } }); L['the page'] = await lang();
  await t.call('GET', '/me', { as: 'alice', headers: { 'X-DC-Lang': 'GER', 'X-DC-Via': 'webmcp' } }); L['a tool'] = await lang();
  await t.call('GET', '/me', { as: 'alice', headers: { 'X-DC-Lang': 'GER', 'X-DC-Via': 'link' } }); L['a link'] = await lang();
  await t.call('GET', '/me', { as: others["alice's token"], headers: { 'X-DC-Lang': 'GER' } }); L['a token'] = await lang();
  await t.call('GET', '/me', { as: 'alice', headers: { 'X-DC-Lang': 'xx' } }); L['an unknown one'] = await lang();
  t.note('language of the account', L);
};
