// Events, the event stream, signed webhooks, channels and adapters.
'use strict';
const crypto = require('crypto');
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  await t.req('no events', 'GET', '/events');
  const H = 'http://hooks.lan/hook';
  let r = await t.req('new webhook', 'POST', '/webhooks', { json: { url: `${H}/all?key=1`, events: ['*'] }, loose: ['secret'] });
  const wh = r.json.webhook.id, secret = r.json.secret;
  await t.req('new webhook of alice', 'POST', '/webhooks', { as: 'alice', json: { url: `${H}/alice`, name: 'mine', events: ['task.completed', 'nonsense'], scope: 'all', config: { secret: 'given' } } });
  for (const [l, j] of Object.entries({ 'no url': {}, 'bad url': { url: 'ftp://x/' }, 'quiet hours': { url: H, quiet: '25-1' }, language: { url: H, lang: 'xx' }, 'long template': { url: H, template: 'x'.repeat(4001) } })) await t.req(`webhook ${l}`, 'POST', '/webhooks', { json: j });
  await t.world('GET', 'requests');
  await t.req('webhook test', 'POST', `/webhooks/${wh}/test`, { json: {} });
  t.note('webhook test: what arrives', (await t.world('GET', 'requests')).map((x) => ({ url: x.url, event: x.headers['x-dc-event'], delivery: x.headers['x-dc-delivery'].replace(/-.{16,}$/, '-<id>'), body: JSON.parse(x.body) })));
  const ticket = await t.req('ticket', 'POST', '/events/ticket', { json: {} });
  await t.req('stream with a token', 'GET', '/events/stream', { as: await t.token('admin', { scopes: ['events:read'] }) });
  await t.req('stream with a bad ticket', 'GET', '/events/stream?ticket=tk_x', { as: 'nobody' });
  const live = await t.stream(`/events/stream?ticket=${ticket.json.ticket}`, { as: 'nobody' });
  await t.req('the ticket again', 'GET', `/events/stream?ticket=${ticket.json.ticket}`, { as: 'nobody' });
  const alice = await t.stream('/events/stream', { as: 'alice' });
  // One life of a task
  const id = t.norm.bind('task', await t.add('admin', { source: 'http://files.lan/f/50000/film.bin', start: false }));
  await t.call('POST', `/tasks/${id}/resume`);
  await t.state(id, 'done');
  await t.until('completed event', async () => (await t.call('GET', '/events')).json.events.some((e) => e.type === 'task.completed'));
  const bad = t.norm.bind('failing task', await t.add('admin', { source: 'http://files.lan/f/1/gone.bin?status=404' }));
  await t.state(bad, 'error');
  await t.call('DELETE', `/tasks/${bad}`);
  const mine = t.norm.bind("alice's task", await t.add('alice', { source: 'http://files.lan/f/70/alice.bin' }));
  await t.until("alice's done", async () => (await t.task(mine, 'alice')).state === 'done');
  await t.call('PATCH', `/tasks/${mine}`, { as: 'alice', json: { name: 'x' } });
  await t.sleep(1500);
  const loose = ['duration_s'];
  // The start and the end of a task may be seen in the same second or not
  const steady = (l) => l.filter((e) => e.type !== 'task.started' && e.type !== 'queue.idle' && !/^security/.test(e.type)).map((e) => { delete e.id; return e; });
  await t.req('events', 'GET', '/events', { pick: (j) => ({ keys: Object.keys(j), events: steady(j.events) }), loose });
  await t.req('events of alice', 'GET', '/events', { as: 'alice', pick: (j) => steady(j.events), loose });
  for (const q of ['?after=x', '?limit=1', '?limit=0', '?limit=501', '?after=999999']) await t.req(`events ${q}`, 'GET', `/events${q}`, { pick: (j) => ({ first: j.events[0] && j.events[0].type }) });
  const parts = (text) => text.split('\n\n').filter(Boolean).map((b) => b.split('\n').map((l) => l.split(':')[0])).map((x) => x.join('|'));
  t.note('stream headers', { status: live.status, headers: Object.fromEntries(Object.entries(live.headers).filter(([k]) => !['date', 'connection', 'transfer-encoding'].includes(k))) });
  t.note('stream shape', [...new Set(parts(live.text()))]);
  t.note('stream events', [...new Set((live.text().match(/^event: .*/gm) || []))].sort());
  t.note('stream start', live.text().slice(0, 60).split('\n').slice(0, 3));
  t.note('stream line is the event', JSON.stringify(JSON.parse(/^data: (.*)$/m.exec(live.text())[1])) === JSON.stringify((await t.call('GET', '/events?limit=1&after=' + (Number(/^id: (\d+)/m.exec(live.text())[1]) - 1))).json.events[0]));
  t.note('stream of alice', [...new Set((alice.text().match(/^event: .*/gm) || []))].sort());
  live.close(); alice.close();
  const again = await t.stream('/events/stream', { headers: { ...t.who('admin'), 'Last-Event-ID': '1' } });
  await t.until('the events since then', async () => /^id: \d+[^]*^retry: 5000/m.test(again.text()));
  t.note('stream after Last-Event-ID', { first: /^id: (\d+)/m.exec(again.text())[1], hello: again.text().indexOf('retry: 5000') > again.text().indexOf('id: ') });
  again.close();
  // What the webhooks got
  let got = [];
  await t.until('webhooks sent', async () => { got = got.concat(await t.world('GET', 'requests')); return got.some((x) => x.url === '/hook/alice') && got.filter((x) => /all/.test(x.url)).some((x) => /task\.removed/.test(x.body)); }, 30000);
  const hooks = got.filter((x) => x.url.startsWith('/hook'));
  const ok = hooks.every((x) => { const m = /^t=(\d+),v1=([0-9a-f]{64})$/.exec(x.headers['x-dc-signature']); return m && crypto.createHmac('sha256', x.url === '/hook/alice' ? 'given' : secret).update(`${m[1]}.${x.body}`).digest('hex') === m[2]; });
  t.note('signatures', ok);
  const seen = {};
  for (const x of hooks) {
    const b = JSON.parse(x.body);
    if (/started|idle|security/.test(b.type)) continue;
    const h = { ...x.headers }; for (const k of ['x-dc-delivery', 'x-dc-signature', 'content-length']) h[k] = h[k] ? 'present' : 'missing';
    delete b.id;
    seen[`${x.url} ${b.type} ${b.task ? b.task.id : ''}`] = { method: x.method, headers: h, body: b };
  }
  t.note('webhook requests', Object.fromEntries(Object.keys(seen).sort().map((k) => [k, seen[k]])), loose);
  await t.req('deliveries', 'GET', `/webhooks/${wh}/deliveries`, { pick: (j) => { const d = j.deliveries.find((x) => x.event_type === 'task.completed'); delete d.id; delete d.event_id; d.delivery = d.delivery ? 'present' : 'missing'; return d; } });
  await t.world('PUT', 'hook', JSON.stringify({ status: 500, body: 'secret text' }));
  await t.req('webhook test that fails', 'POST', `/webhooks/${wh}/test`, { json: {} });
  await t.req('edit webhook', 'PATCH', `/webhooks/${wh}`, { json: { name: 'renamed', events: [], enabled: false, quiet: '22:00-07:00', digest: 9999, lang: 'tch', template: '{{event.title}}' } });
  await t.req("alice edits admin's webhook", 'PATCH', `/webhooks/${wh}`, { as: 'alice', json: { name: 'x' } });
  await t.req('webhooks', 'GET', '/webhooks');
  await t.req('webhooks of everybody', 'GET', '/webhooks?all=1', { pick: (j) => j.webhooks.map((x) => x.name) });
  await t.req('delete webhook', 'DELETE', `/webhooks/${wh}`);
  await t.req('delete webhook again', 'DELETE', `/webhooks/${wh}`);

  // Every service: what it asks for and what it sends
  await t.world('PUT', 'hook', JSON.stringify({ status: 200, body: '{"code":200}', type: 'application/json' }));
  await t.req('channels', 'GET', '/channels');
  await t.req('channels in German', 'GET', '/channels', { headers: { 'X-DC-Lang': 'GER' }, pick: (j) => j.services });
  await t.req('channels of alice', 'GET', '/channels', { as: 'alice', pick: (j) => j.services.map((s) => s.id) });
  const M = { adapter: 'custom', title: 'Custom', fields: [{ key: 'where', label: 'Where', type: 'url' }, { key: 'pass', secret: true }], request: { method: 'put', url: '{{fields.where}}?t={{event.title}}', headers: { 'X-Pass': '{{fields.pass}}' }, body: { text: '{{event.body}}', list: ['{{task.name}}', 1] } } };
  await t.req('new adapter', 'POST', '/adapters', { json: { manifest: M } });
  await t.req('new adapter as text', 'POST', '/adapters', { json: { manifest: JSON.stringify(M) } });
  for (const [l, m] of Object.entries({ text: 'x', name: { ...M, adapter: 'A b' }, builtin: { ...M, adapter: 'slack' }, method: { ...M, request: { ...M.request, method: 'DELETE' } }, url: { ...M, request: { url: 'ftp://x' } }, host: { ...M, request: { url: 'http://x', headers: { Host: 'y' } } },
    'no title': { ...M, title: ' ' }, 'no url': { ...M, request: { method: 'POST' } }, 'length header': { ...M, request: { url: 'http://x', headers: { 'content-length': '1' } } }, 'header name': { ...M, request: { url: 'http://x', headers: { 'a:b': '1' } } },
    'field name': { ...M, fields: [{ key: 'A b' }] }, 'field twice': { ...M, fields: [{ key: 'a' }, { key: 'a' }] }, 'long name': { ...M, adapter: 'a'.repeat(33) }, nothing: undefined, null: null, 'a list': [], 'title of a number': { ...M, title: 1 } })) await t.req(`bad adapter ${l}`, 'POST', '/adapters', { json: { manifest: m } });
  await t.req('adapters', 'GET', '/adapters');
  const each = { discord: { webhook_url: `${H}/discord` }, slack: { webhook_url: `${H}/slack` }, ntfy: { server: 'http://hooks.lan', topic: 'hook', token: 'tk' }, gotify: { server: 'http://hooks.lan/hook', token: 'tk' }, bark: { server: 'http://hooks.lan/hook', device_key: 'dk' }, line: { access_token: 'at', channel_secret: 'cs', to: 'U1' }, telegram: { bot_token: '1:a', chat_id: '5' }, 'adapter:custom': { where: `${H}/custom`, pass: 'pw' } };
  await t.world('GET', 'requests');
  const by = {};
  for (const [service, config] of Object.entries(each)) {
    const c = await t.req(`new ${service}`, 'POST', '/channels', { json: { service, config, name: `my ${service} <b> *x* @all`, events: ['task.completed'] } });
    if (!c.json.channel) continue;
    by[service] = c.json.channel.id;
    await t.req(`test ${service}`, 'POST', `/channels/${c.json.channel.id}/test`, { json: {} });
  }
  t.note('test requests', (await t.world('GET', 'requests')).map((x) => ({ host: x.host, method: x.method, url: x.url, auth: x.headers.authorization, type: x.headers['content-type'], headers: Object.fromEntries(Object.entries(x.headers).filter(([k]) => /^(x-|title|priority|tags|click|markdown)/.test(k))), body: x.body })));
  await t.req('unknown service', 'POST', '/channels', { json: { service: 'fax' } });
  await t.req('no service', 'POST', '/channels', { json: {} });
  const film = t.norm.bind('second film', await t.add('admin', { source: 'http://files.lan/f/500/a%20%3Cb%3E%20%2Ax%2A%20%40all.bin', name: 'a <b> *x* @all & _y_.bin' }));
  await t.state(film, 'done');
  let sent = [];
  await t.until('every channel sent', async () => { sent = sent.concat(await t.world('GET', 'requests')); return new Set(sent.filter((x) => x.method !== 'GET').map((x) => x.host + x.url.split('?')[0])).size >= Object.keys(by).length; }, 30000);
  t.note('completed requests', Object.fromEntries(sent.filter((x) => x.method !== 'GET').map((x) => [x.host + x.url, x.body]).sort()));
  await t.req('remove adapter', 'DELETE', '/adapters/custom');
  await t.req('channels after it', 'GET', '/channels', { pick: (j) => j.channels.map((c) => [c.service, c.enabled]) });
  for (let i = 0; i < 9; i++) await t.call('POST', '/webhooks', { as: 'bob', json: { url: `${H}/${i}` } });
  await t.req('the tenth channel', 'POST', '/webhooks', { as: 'bob', json: { url: H }, pick: (j) => Object.keys(j) });
  await t.req('the eleventh channel', 'POST', '/webhooks', { as: 'bob', json: { url: H } });
};
