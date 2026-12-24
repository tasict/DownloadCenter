// The event stream, byte by byte, and who may keep listening. Takes two
// minutes: that is how often a stream looks whether its caller may still.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const lines = (s) => t.norm.text(s.text()).split('\n');
  const only = await t.token('carol', { scopes: ['events:read'], tasks: 'own' });
  const withTicket = async (as, o = {}) => t.stream(`/events/stream?ticket=${(await t.call('POST', '/events/ticket', { as })).json.ticket}`, { as: 'nobody', ...o });
  const doomed = await t.token('admin', { scopes: ['events:read'] }), narrowed = await t.token('admin', { scopes: ['events:read'] });
  // The first two stay; the others lose the right to listen in one way each
  const admin = await t.stream('/events/stream', {});
  const own = await withTicket(only);
  const alice = await t.stream('/events/stream', { as: 'alice' });
  const byDoomed = await withTicket(doomed), byNarrowed = await withTicket(narrowed), signedOut = await t.stream('/events/stream', { as: 'admin2' });
  // A token that got another secret, one that is only good elsewhere, and a
  // caller that opens many
  const renewed = await t.token('admin', { scopes: ['events:read'] }), moved = await t.token('admin', { scopes: ['events:read'] }), crowd = await t.token('admin', { scopes: ['events:read'] });
  const byRenewed = await withTicket(renewed), byMoved = await withTicket(moved), many = [];
  for (let i = 0; i < 10; i++) many.push(await withTicket(crowd));
  const opened = Date.now();

  const id = t.norm.bind('film', await t.add('admin', { source: 'http://files.lan/f/3000000/film.bin?bps=900000', start: false }));
  await t.call('POST', `/tasks/${id}/resume`);
  await t.state(id, 'done');
  await t.until('completed', async () => /task\.completed/.test(admin.text()));
  await t.call('DELETE', `/tasks/${id}`);
  const bad = t.norm.bind('gone', await t.add('admin', { source: 'http://files.lan/f/1/a%20%3Cb%3E%20%26%20%E2%80%A8.bin?status=404' }));
  await t.state(bad, 'error');
  await t.until('the failure', async () => /task\.failed/.test(admin.text()));
  await t.call('DELETE', `/tasks/${bad}?delete_files=true`);
  const his = t.norm.bind("carol's", await t.add('carol', { source: 'http://files.lan/f/5/carol.bin', start: false }));
  await t.call('DELETE', `/tasks/${his}`, { as: 'carol' });
  const hers = t.norm.bind("alice's", await t.add('alice', { source: 'http://files.lan/f/6/alice.bin', start: false }));
  await t.call('DELETE', `/tasks/${hers}`, { as: 'alice' });
  const removed = (s) => (s.text().match(/^event: task\.removed/gm) || []).length;
  await t.until('the last event', async () => removed(alice) === 1 && removed(own) === 1 && removed(admin) === 4);
  t.note('to an administrator', lines(admin));
  t.note('to a regular user', lines(alice));
  t.note("to a token for its owner's tasks", lines(own));

  // The same from the list, page by page
  const all = await t.req('list', 'GET', '/events', { raw: true });
  const ids = all.json.events.map((e) => e.id), last = all.json.last_id;
  t.note('list: numbers', { ids, last_id: last });
  const page = (label, q, o = {}) => t.req(`list${label}`, 'GET', `/events${q}`, { pick: (j) => ({ ...j, events: j.events.map((e) => e.id) }), ...o });
  for (const q of ['?limit=2', '?after=2', '?after=2&limit=2', '?after=-1&limit=1', '?limit=-1', '?limit=501', '?limit=x', '?after=1.5&limit=1', '?after=99999']) await page(` ${q}`, q);
  await page(' after the last', `?after=${last}`);
  await page(' of alice', '', { as: 'alice' });
  await page(' of alice, three at a time', '?after=0&limit=3', { as: 'alice' });
  await page(' of a token', '', { as: only });

  // Going on where a stream ended
  const from = async (label, id, as) => {
    const s = await t.stream('/events/stream', { headers: { ...t.who(as || 'admin'), 'Last-Event-ID': id } });
    await t.until('connected', async () => /: connected\n\n/.test(s.text()));
    t.note(label, lines(s));
    s.close();
  };
  await from('going on two events ago', String(last - 2));
  await from('going on from the first, a regular user', '1', 'alice');
  for (const [l, v] of Object.entries({ 'the last': String(last), 0: '0', x: 'x', '-1': '-1', 99999: '99999' })) await from(`going on from ${l}`, v);

  // Tickets: thirty seconds, once
  const late = (await t.call('POST', '/events/ticket', { json: {} })).json.ticket, made = Date.now();
  await t.req('a bad ticket with a token', 'GET', '/events/stream?ticket=tk_no', { as: only });
  await t.req('a session id in the address', 'GET', '/events/stream?sid=sid-admin', { as: 'nobody' });

  // Who loses the right to listen is cut off at the next look
  t.signin.revoked.add('sid-admin2');
  t.nas.grant('alice', false);
  const mine = (await t.call('GET', '/tokens')).json.tokens;
  const before = { revoked: doomed, 'good elsewhere only': moved };
  for (const [l, as] of Object.entries(before)) before[l] = (await t.call('POST', '/events/ticket', { as })).json.ticket;
  const idOf = (v) => mine.find((x) => v.split('_')[1] === x.id.replace(/^tok_/, '')).id;
  await t.call('DELETE', `/tokens/${idOf(doomed)}`);
  await t.call('PATCH', `/tokens/${idOf(narrowed)}`, { json: { scopes: ['tasks:read'] } });
  await t.req('another secret', 'POST', `/tokens/${idOf(renewed)}/regenerate`, { json: {}, pick: (j) => Object.keys(j) });
  await t.req('good elsewhere only', 'PATCH', `/tokens/${idOf(moved)}`, { json: { ip_allow: ['192.168.7.7'] }, pick: (j) => ({ ip_allow: j.token.ip_allow }) });
  // Their tickets are half a minute's worth of them still
  for (const [l, ticket] of Object.entries(before)) {
    const s = await t.stream(`/events/stream?ticket=${ticket}`, { as: 'nobody' });
    await t.sleep(500);
    before[l] = !s.ended;
    s.close();
  }
  t.note('with a ticket from before', before);
  await t.sleep(Math.max(0, made + 31000 - Date.now()));
  await t.req('a ticket after half a minute', 'GET', `/events/stream?ticket=${late}`, { as: 'nobody' });
  const open = () => ({ 'signed out': !signedOut.ended, 'privilege withdrawn': !alice.ended, 'token revoked': !byDoomed.ended, 'scope taken away': !byNarrowed.ended, 'another secret': !byRenewed.ended, 'good elsewhere only': !byMoved.ended, 'nothing changed': !admin.ended, 'nothing changed, token': !own.ended, 'ten of one token': many.filter((s) => !s.ended).length });
  await t.sleep(Math.max(0, opened + 110000 - Date.now()));
  t.note('open before two minutes', open());
  await t.sleep(Math.max(0, opened + 123000 - Date.now()));
  t.note('open after two minutes', open());
  // A sign of life every 25 seconds
  t.note('signs of life', (admin.text().match(/(?<=\n\n): ping \d{10}\n\n/g) || []).length);
  t.note('the end of the stream', lines(admin).slice(-5));
  for (const s of [admin, alice, own, byDoomed, byNarrowed, byRenewed, byMoved, signedOut, ...many]) s.close();
};
