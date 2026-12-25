// Notification channels in detail: what each service asks for, how a channel
// is changed, the three kinds of webhook bodies, what is done about messages
// that do not arrive, and who sees whose channels.
'use strict';
const crypto = require('crypto');
exports.bt = false;
exports.run = async (t) => {
  await t.quiet({ http: { max_num: 10 } });
  const H = 'http://hooks.lan/hook', hours = 3600;
  const hide = ['secret', 'code', 'command'];
  let got = [];
  const requests = async () => { got = got.concat(await t.world('GET', 'requests')); return got; };
  const create = (label, json, o = {}) => t.req(label, 'POST', '/channels', { json, loose: hide, ...o });
  const task = (name, as = 'admin') => t.add(as, { source: `http://files.lan/f/10/${name}`, start: false });

  // --- these take their time: started first, looked at in the end
  await t.world('PUT', 's/late', 'busy: http://hooks.lan/s/late?key=1', { 'Content-Type': 'text/plain', 'X-Status': '503' });
  const late = (await t.call('POST', '/webhooks', { json: { name: 'Late', url: 'http://hooks.lan/s/late?key=1', events: ['task.added'], config: { secret: 's1' } } })).json.webhook.id;
  const digest = (await t.call('POST', '/webhooks', { json: { name: 'Digest', url: `${H}/digest`, events: ['task.added', 'task.removed'], digest: 1, config: { secret: 's2' } } })).json.webhook.id;
  const slackDigest = (await t.call('POST', '/channels', { json: { service: 'slack', name: 'Digest', config: { webhook_url: `${H}/slackdigest` }, events: ['task.added'], digest: 1, lang: 'GER' } })).json.channel.id;
  const first = t.norm.bind('first', await task('first.bin'));
  await t.until('the late one failed once', async () => (await t.call('GET', `/channels/${late}/deliveries`)).json.deliveries.some((d) => d.attempt === 1));
  const row = (d) => ({ ...d, id: d.id > 0, event_id: d.event_id > 0 ? true : d.event_id, delivery: d.delivery.replace(/[A-Za-z0-9]{24}$/, '<id>') });
  const rows = (label, id, o = {}) => t.req(label, 'GET', `/channels/${id}/deliveries`, { ...o, pick: (j) => (j.error ? j : { deliveries: j.deliveries.map(row) }) });
  await rows('deliveries: failed once', late);
  t.note('deliveries: tried again after a minute', await (async () => { const d = (await t.call('GET', `/channels/${late}/deliveries`)).json.deliveries[0]; return Math.abs(d.next_at - d.time - 60) <= 1; })());
  await t.world('PUT', 's/late', 'ok', { 'Content-Type': 'text/plain' });
  await t.call('DELETE', `/tasks/${first}`);

  // --- what each service asks for: every field left out, one after another
  const services = (await t.call('GET', '/channels')).json.services;
  const value = (f) => (f.type === 'url' ? `${H}/x` : f.key === 'webhook_url' ? `${H}/x` : `v-${f.key}`);
  for (const s of services) {
    const full = Object.fromEntries(s.fields.map((f) => [f.key, value(f)]));
    await create(`${s.id}: all fields`, { service: s.id, config: { ...full, unknown: 'x' }, events: [], name: `Full ${s.id}` });
    for (const f of s.fields) {
      const { [f.key]: _, ...rest } = full;
      await create(`${s.id}: no ${f.key}`, { service: s.id, config: rest, events: [] }, { pick: (j) => (j.error ? j : { config: j.channel.config, secret_fields_set: j.channel.secret_fields_set }) });
      if (f.type === 'url' || f.key === 'webhook_url') await create(`${s.id}: ${f.key} is no address`, { service: s.id, config: { ...full, [f.key]: 'hooks.lan' }, events: [] });
    }
  }
  const mk = (label, more, o) => create(label, { service: 'ntfy', config: { topic: 't' }, events: [], ...more }, { pick: (j) => { if (j.error) return j; const { id, created_at, owner, ...c } = j.channel; return c; }, ...o });
  await mk('fields: numbers and flags', { config: { topic: 5.5, server: null, token: true } });
  await mk('fields: spaces', { config: { topic: ' t ', server: ` ${H} ` } });
  await mk('fields: a list', { config: { topic: ['t'] } });
  await mk('fields: config of a wrong type', { config: 'x' });
  await mk('events: left out', { events: undefined });
  await mk('events: null', { events: null });
  await mk('events: unknown ones, one twice', { events: ['task.added', 'x', 'task.added', '*', 'notify.disabled'] });
  await mk('scope: all', { scope: 'all' });
  await mk('scope: something', { scope: 'x' });
  await mk('scope: all, by alice', { scope: 'all' }, { as: 'alice' });
  await mk('scope: all, by a token', { scope: 'all' }, { as: await t.token('admin', { scopes: ['notify:manage'], tasks: 'own' }) });
  for (const q of ['22:00-07:00', ' 1:5-24:00 ', '07:00-07:00', '24:00-24:59', '25:00-07:00', '22:60-07:00', '22:00', '22-7', 'x']) await mk(`quiet: ${q}`, { quiet: q });
  for (const n of [-1, 1, 1440, 1441]) await mk(`digest: ${n}`, { digest: n });
  await mk('digest: a fraction', { digest: 1.5 });
  await mk('template: 4000 characters', { template: 'x'.repeat(4000) }, { pick: (j) => (j.error ? j : j.channel.template.length) });
  await mk('template: 4000 characters of three bytes', { template: '長'.repeat(4000) }, { pick: (j) => (j.error ? j : j.channel.template.length) });
  await mk('off from the start', { enabled: false });
  await mk('operate: a service that cannot', { operate: true });
  await create('operate: LINE without a public address', { service: 'line', config: { access_token: 'at', channel_secret: 'cs', to: 'U1' }, operate: true });
  await mk('lang: small letters', { lang: ' jpn ' });
  await mk('lang: a locale', { lang: 'zh-TW' });
  await create('QTS notifications, by alice', { service: 'qts' }, { as: 'alice' });
  await create('no JSON', undefined, { body: '[' });

  // --- changing one
  const c = (await t.call('POST', '/channels', { json: { service: 'gotify', name: 'Mine', config: { server: H, token: 'one' }, events: ['task.added'], quiet: '01:00-02:00' } })).json.channel.id;
  t.norm.bind('channel', c);
  const patch = (label, json, o = {}) => t.req(`change: ${label}`, 'PATCH', `/channels/${c}`, { json, loose: hide, ...o });
  await patch('nothing', {});
  await patch('the name', { name: ' New ' });
  await patch('no name', { name: '' });
  await patch('the service', { service: 'slack' });
  await patch('an empty secret stays', { config: { token: '' } });
  await patch('a required field emptied', { config: { server: '' } });
  await patch('a field, the others stay', { config: { server: `${H}/2` } });
  await patch('config null', { config: null });
  await patch('events null', { events: null });
  await patch('no events', { events: [] });
  await patch('quiet hours off', { quiet: '' });
  await patch('quiet hours wrong, the name right', { quiet: 'x', name: 'not kept' });
  await patch('operate', { operate: true });
  await patch('unknown fields', { owner: 'alice', id: 'x', linked: 5, fail_count: 5 });
  await patch('of a wrong type', { digest: 'x' });
  await patch('no JSON', undefined, { body: '{' });
  await patch('by alice', { name: 'x' }, { as: 'alice' });
  await patch("by another administrator", { name: 'By Carol' }, { as: 'carol' });
  await patch("by another administrator's token", { name: 'x' }, { as: await t.token('carol', { scopes: ['notify:manage'] }) });
  await t.req('change: as a webhook', 'PATCH', `/webhooks/${c}`, { json: { name: 'x' } });
  await t.req('test: by alice', 'POST', `/channels/${c}/test`, { as: 'alice', json: {} });
  await t.req('test', 'POST', `/channels/${c}/test`, { json: {} });
  t.note('test: the secret from before', (await requests()).filter((x) => /message/.test(x.url)).map((x) => x.url));
  await rows('deliveries', c);
  await rows('deliveries: none', (await t.call('GET', '/channels')).json.channels.find((x) => x.name === 'Full bark').id);
  await rows('deliveries: by alice', c, { as: 'alice' });
  await t.req('deliveries: as a webhook', 'GET', `/webhooks/${c}/deliveries`);
  // An administrator's channel that belongs to somebody else keeps that one's rights
  const a = (await t.call('POST', '/channels', { as: 'alice', json: { service: 'ntfy', config: { server: 'http://hooks.lan', topic: 'hook' }, events: ['task.added'] } })).json.channel.id;
  await t.req("change: alice's, by an administrator", 'PATCH', `/channels/${a}`, { json: { scope: 'all' }, pick: (j) => ({ owner: j.channel.owner, scope: j.channel.scope }) });
  await t.req('list: of alice, all asked for', 'GET', '/channels?all=1', { as: 'alice', pick: (j) => j.channels.map((x) => [x.service, x.owner]) });
  await t.req('list: all, by an administrator', 'GET', '/channels?all=1', { pick: (j) => [...new Set(j.channels.map((x) => x.owner))].sort() });
  await t.req('list: all, by a token', 'GET', '/channels?all=1', { as: await t.token('admin', { scopes: ['notify:manage'] }), pick: (j) => [...new Set(j.channels.map((x) => x.owner))].sort() });
  // What a token can make of its owner's channels
  const program = await t.token('admin', { scopes: ['notify:manage', 'tasks:read'] }), own = await t.token('admin', { scopes: ['notify:manage'], tasks: 'own' });
  const whole = (await t.call('POST', '/webhooks', { json: { name: 'Whole', url: `${H}/whole`, events: [], scope: 'all' } })).json.webhook.id;
  await t.req('change: where everything goes, by a token for its own tasks', 'PATCH', `/webhooks/${whole}`, { as: own, json: { url: `${H}/elsewhere` }, pick: (j) => ({ scope: j.channel.scope }) });
  await t.call('DELETE', `/webhooks/${whole}`);
  await create('operate: by a token', { service: 'telegram', config: { bot_token: '8:y' }, events: [], operate: true }, { as: program, pick: (j) => ({ keys: Object.keys(j), operate: j.channel.operate }) });
  await t.req('remove: by alice', 'DELETE', `/channels/${c}`, { as: 'alice' });
  await t.req('remove', 'DELETE', `/channels/${c}`);
  await t.req('remove: again', 'DELETE', `/channels/${c}`);
  await t.req('test: removed', 'POST', `/channels/${c}/test`, { json: {} });
  await rows('deliveries: removed', c);

  // --- alice's channel may not reach the NAS
  const inside = async (label, as) => {
    const id = (await t.call('POST', '/webhooks', { as, json: { url: 'http://nas.lan:8899/x?key=1', events: [] } })).json.webhook.id;
    await t.req(`to the NAS itself: ${label}`, 'POST', `/webhooks/${id}/test`, { as, json: {} });
    await rows(`to the NAS itself: ${label}: written down`, id, { as });
  };
  await inside('by alice', 'alice'); await inside('by an administrator', 'admin');
  for (const [l, url] of [['refused', 'http://hooks.lan:9/x?key=1'], ['no such name', 'http://nowhere.lan/x'], ['wrong certificate', 'https://selfsigned.example.com/x'], ['not found', 'http://hooks.lan/none'], ['a redirect', 'http://hooks.lan/r/302?to=http%3A%2F%2Fhooks.lan%2Fhook%2Fmoved']]) {
    const id = (await t.call('POST', '/webhooks', { json: { url, events: [] } })).json.webhook.id;
    await t.req(`does not arrive: ${l}`, 'POST', `/webhooks/${id}/test`, { json: {} });
    if (l === 'refused') await t.req('does not arrive: refused, in German', 'POST', `/webhooks/${id}/test`, { json: {}, headers: { 'X-DC-Lang': 'GER' } });
  }

  // --- quiet hours hold a message back until they end
  const at = (s) => new Date((s + 8 * hours) * 1000).toISOString().slice(11, 16);
  const now = Math.floor(Date.now() / 60000) * 60;
  const quiet = (await t.call('POST', '/webhooks', { json: { name: 'Quiet', url: `${H}/quiet`, events: ['task.added'], quiet: `${at(now - hours)}-${at(now + 2 * hours)}` } })).json.webhook.id;
  const awake = (await t.call('POST', '/webhooks', { json: { name: 'Awake', url: `${H}/awake`, events: ['task.added'], quiet: `${at(now + hours)}-${at(now - hours)}` } })).json.webhook.id;
  await task('quiet.bin');
  await t.until(async () => JSON.stringify([(await t.call('GET', `/channels/${awake}/deliveries`)).json, (await t.call('GET', '/channels')).json.channels.slice(-2), got.slice(-3).map((x) => x.url), (await t.call('GET', '/events?after=0&limit=500')).json.events.slice(-4)]), async () => (await requests()).some((x) => x.url === '/hook/awake'));
  t.note('quiet hours: waiting', (await t.call('GET', `/channels/${quiet}/deliveries`)).json.deliveries.map((d) => ({ ...row(d), next_at: d.next_at === now + 2 * hours })));
  t.note('quiet hours: outside them', (await t.call('GET', `/channels/${awake}/deliveries`)).json.deliveries.map(row));
  await t.req('quiet hours: a test goes out all the same', 'POST', `/webhooks/${quiet}/test`, { json: {} });
  await t.call('DELETE', `/channels/${quiet}`); await t.call('DELETE', `/channels/${awake}`);

  // --- twenty that do not arrive turn a channel off
  await t.serve('off', 'no', 'text/plain', 500);
  const off = t.norm.bind('failing channel', (await t.call('POST', '/webhooks', { as: 'alice', json: { name: 'Failing', url: 'http://hooks.lan/s/off?key=secret', events: ['task.added'] } })).json.webhook.id);
  const told = (await t.call('POST', '/webhooks', { as: 'alice', json: { name: 'Told', url: `${H}/told`, events: [], config: { secret: 's3' } } })).json.webhook.id;
  const one = async (n) => { await task(`fail${n}.bin`, 'alice'); };
  for (let i = 0; i < 19; i++) await one(i);
  const failed = async (n) => { await t.until(`${n} failed`, async () => (await t.call('GET', '/channels', { as: 'alice' })).json.channels.find((x) => x.id === off).fail_count >= n, 30000); };
  await failed(19);
  await t.req('off: nineteen', 'GET', '/channels', { as: 'alice', pick: (j) => j.channels.filter((x) => x.id === off).map((x) => ({ enabled: x.enabled, fail_count: x.fail_count })) });
  await one(20); await failed(20);
  await t.until('off', async () => !(await t.call('GET', '/channels', { as: 'alice' })).json.channels.find((x) => x.id === off).enabled);
  await one(21);
  await t.req('off: twenty', 'GET', '/channels', { as: 'alice', pick: (j) => j.channels.filter((x) => x.id === off).map((x) => ({ enabled: x.enabled, fail_count: x.fail_count })) });
  t.note('off: the deliveries', (await t.call('GET', `/channels/${off}/deliveries`, { as: 'alice' })).json.deliveries.reduce((o, d) => ({ ...o, [`${d.status} ${d.attempt} ${d.http_status} ${d.error}`]: (o[`${d.status} ${d.attempt} ${d.http_status} ${d.error}`] || 0) + 1 }), {}));
  await t.req('off: the event', 'GET', '/events', { as: 'alice', pick: (j) => j.events.filter((e) => e.type === 'notify.disabled').map(({ id, ...e }) => e) });
  await t.until('the other channel is told', async () => (await requests()).some((x) => x.url === '/hook/told'));
  const body = (url) => got.filter((x) => x.url === url).map((x) => { const { id, ...b } = JSON.parse(x.body); return b; });
  t.note('off: the other channel of the account is told, whatever it asked for', body('/hook/told'));
  await t.req('off: a test does not turn it on', 'POST', `/webhooks/${off}/test`, { as: 'alice', json: {} });
  await t.req('off: on again', 'PATCH', `/channels/${off}`, { as: 'alice', json: { enabled: true }, pick: (j) => ({ enabled: j.channel.enabled, fail_count: j.channel.fail_count }) });

  // --- pairing, for services one can answer on
  await t.req('pair: a service one cannot answer on', 'POST', `/channels/${off}/pair`, { as: 'alice', json: {} });
  await t.req("pair: alice's, by an administrator", 'POST', `/channels/${off}/pair`, { json: {} });
  await t.req('pair: unknown', 'POST', '/channels/ch_nothing00/pair', { json: {} });
  const tg = (await t.call('POST', '/channels', { json: { service: 'telegram', config: { bot_token: '9:z' }, events: [], operate: true } })).json.channel.id;
  await t.req('pair: nothing to grant', 'POST', `/channels/${tg}/pair`, { json: { scopes: ['nonsense'] } });
  await t.req('pair', 'POST', `/channels/${tg}/pair`, { json: { scopes: ['tasks:read', 'nonsense'] }, loose: hide });
  await t.req('operate off', 'PATCH', `/channels/${tg}`, { json: { operate: false }, pick: (j) => ({ keys: Object.keys(j), operate: j.channel.operate }) });
  await t.req('operate on again', 'PATCH', `/channels/${tg}`, { json: { operate: true }, pick: (j) => ({ keys: Object.keys(j), pair: Object.keys(j.pair), operate: j.channel.operate }) });
  await t.req('links: none', 'GET', `/channels/${tg}/links`);
  await t.req('links: by alice', 'GET', `/channels/${tg}/links`, { as: 'alice' });
  await t.req('links: remove, by alice', 'DELETE', `/channels/${tg}/links/77`, { as: 'alice' });
  await t.req('links: remove one that is not there', 'DELETE', `/channels/${tg}/links/77`);
  for (const via of ['webmcp', 'link']) await t.req(`links: all, via ${via}`, 'GET', '/chat-links', { headers: { 'X-DC-Via': via } });

  // --- the ones from the start
  await t.until('the second attempt', async () => (await t.call('GET', `/channels/${late}/deliveries`)).json.deliveries.every((d) => d.status !== 'pending'), 90000);
  const lateRows = (await t.call('GET', `/channels/${late}/deliveries`)).json.deliveries;
  t.note('late: the first one, in the end', row(lateRows[lateRows.length - 1]));
  const tries = (await requests()).filter((x) => x.url === '/s/late?key=1' && JSON.parse(x.body).task && JSON.parse(x.body).task.id === first);
  t.note('late: the same message both times', { times: tries.length, delivery: new Set(tries.map((x) => x.headers['x-dc-delivery'])).size, body: new Set(tries.map((x) => x.body)).size, signature: tries.every((x) => { const [, at2, sig] = /^t=(\d+),v1=(\w+)$/.exec(x.headers['x-dc-signature']); return crypto.createHmac('sha256', 's1').update(`${at2}.${x.body}`).digest('hex') === sig; }) });
  await t.until('the digests', async () => { await requests(); return ['/hook/digest', '/hook/slackdigest'].every((u) => got.some((x) => x.url === u)); }, 150000);
  const d = got.find((x) => x.url === '/hook/digest'), db = JSON.parse(d.body);
  t.note('digest: as a webhook', { event: d.headers['x-dc-event'], delivery: d.headers['x-dc-delivery'].replace(/[A-Za-z0-9]{24}$/, '<id>'), keys: Object.keys(db), type: db.type, title: db.title.replace(/\d+/, '<n>'), count: Number(/\d+/.exec(db.title)[0]) === db.events.length, first: db.events.slice(0, 2).map(({ id, ...e }) => e) });
  const sd = JSON.parse(got.find((x) => x.url === '/hook/slackdigest').body).text;
  t.note('digest: as text, in German', { head: sd.split('\n').slice(0, 2).map((x) => x.replace(/\d+/, '<n>')), lines: sd.split('\n').length <= 32 });
  await rows('digest: the delivery', digest);
};
