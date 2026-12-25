// Commands over REST, Telegram and LINE.
'use strict';
const crypto = require('crypto');
exports.run = async (t) => {
  await t.quiet({ external_url: 'https://nas.example.com:8081' });
  const say = (label, text, o = {}) => t.req(`say ${label}`, 'POST', '/commands', { json: { text, ...o.with }, ...o });
  const film = t.norm.bind('film', await t.add('admin', { source: 'http://files.lan/f/1000/film.bin?hold=500', start: false }));
  const run = async (o = {}, suffix = '') => {
    for (const c of ['/help', '/start', '/list', '/list done', '/list 錯誤', '/list nonsense', '/list a b', '/add http://files.lan/f/9/chat.bin', '/add http://files.lan/f/9/chat.bin', '/add', '/add nonsense', '/pause 1', '/resume 1', '/pause all', '/resume all', '/retry 1', '/pause 99', '/pause x', '/pause', '/del 2', '/del', '/speed', '/disk', '/limit', '/limit 100', '/limit off', '/limit x', '/sched', '/sched on', '/sched off', '/unknown', 'hello', '', '/LIST', '/list@bot', '  /help  ']) {
      const r = await t.call('POST', '/commands', { json: { text: c, ...o.with }, ...o });
      const n = (t.times[`${c}${suffix}`] = (t.times[`${c}${suffix}`] || 0) + 1);
      if (r.exact && r.exact.reply && /^\/(list|speed)/i.test(c)) r.exact.reply = r.exact.reply.replace(/[1-9][\d.]* [KMG]?B\/s/g, '<rate>').replace(/剩 \d+ 秒/g, '剩 <n> 秒');
      if (r.exact && r.exact.reply && /^\/disk/.test(c)) r.exact.reply = r.exact.reply.replace(/[\d.,]+ (M|G|T)B/g, '<free>');
      t.note(`${c || '(empty)'}${suffix}${n > 1 ? ` #${n}` : ''}`, { status: r.status, json: r.exact }, ['state']);
      // What it started or stopped shows in the next answers
      if (/^\/(add h|pause [1a]|resume|retry)/.test(c)) { await t.sleep(1300); await t.until('all to have settled', async () => (await t.call('GET', '/tasks')).json.tasks.every((x) => !['queued', 'moving'].includes(x.state))); }
    }
  };
  t.times = {};
  await run();
  await run({ with: { locale: 'zh-TW' } }, ' in Chinese');
  await run({ as: 'alice', headers: { 'X-DC-Lang': 'GER' } }, ' by alice in German');
  await say('without the scopes', '/list', { as: await t.token('admin', { scopes: ['stats:read'] }) });
  await say('adding without the scope', '/add http://files.lan/f/9/n.bin', { as: await t.token('admin', { scopes: ['tasks:read'] }) });
  // The answer has the state of the moment: with one place, and the film in it,
  // they can only wait
  await t.call('PUT', '/settings', { json: { http: { max_num: 1 } } });
  await t.state(film, 'downloading');
  await say('several links', '/add http://files.lan/f/9/m1.bin http://files.lan/f/9/m2.bin');
  await t.call('PUT', '/settings', { json: { http: { max_num: 3 } } });

  await t.until('those two are done', async () => (await t.call('GET', '/tasks')).json.counts.done >= 3);

  // Telegram
  const loose = ['free'];
  let r = await t.req('telegram channel', 'POST', '/channels', { json: { service: 'telegram', config: { bot_token: '123:abc' }, operate: true, events: [], lang: 'ENG' }, loose: ['code', 'command'] });
  const ch = r.json.channel.id, pair = r.json.pair;
  t.note('the pairing code', { digits: /^\d{6}$/.test(pair.code), command: pair.command === `/link ${pair.code}` });
  let n = 1;
  const tell = async (label, m, k = 1) => {
    await t.world('GET', 'requests');
    await t.world('PUT', 'telegram', JSON.stringify([{ update_id: n++, ...m }]));
    let got = [];
    await t.until(`answer to ${label}`, async () => { got = got.concat((await t.world('GET', 'requests')).filter((x) => /^\/bot/.test(x.url))); return got.filter((x) => /sendMessage/.test(x.url)).length >= k; });
    t.note(`telegram ${label}`, got.map((x) => ({ url: x.url, body: JSON.parse(x.body) })), loose);
  };
  const msg = (text, from = 77) => ({ message: { message_id: 1, from: { id: from, username: 'u' }, chat: { id: from }, text } });
  await tell('not linked', msg('/list'));
  await tell('wrong code', msg('/link 000000x'));
  await tell('linking', msg(`/link ${pair.code}`));
  await tell('the code again', msg(`/link ${pair.code}`, 78));
  await tell('list', msg('/list'));
  await tell('delete', msg('/del 1'));
  await tell('button', { callback_query: { id: 'q1', from: { id: 77 }, data: '/speed', message: { message_id: 2, from: { id: 1 }, chat: { id: 77 } } } });
  const tor = t.torrents.make({ name: 'chat.bin', files: [['', 100]], piece: 16384 });
  await t.serve('api.telegram.org/file/bot123:abc/documents/F1.torrent', tor.bytes);
  await tell('torrent', { message: { message_id: 3, from: { id: 77 }, chat: { id: 77 }, document: { file_id: 'F1', file_name: 'Chat.TORRENT', file_size: tor.bytes.length } } });
  await tell('large torrent', { message: { message_id: 3, from: { id: 77 }, chat: { id: 77 }, document: { file_id: 'F1', file_name: 'x.torrent', file_size: 17 << 20 } } });
  await t.req('links', 'GET', `/channels/${ch}/links`);
  await t.req('all links', 'GET', '/chat-links');
  await t.req('new code', 'POST', `/channels/${ch}/pair`, { json: { scopes: ['tasks:read', 'nonsense'] }, pick: (j) => Object.keys(j) });
  await t.req('new code by carol', 'POST', `/channels/${ch}/pair`, { as: 'carol', json: {} });
  await t.req('unlink', 'DELETE', `/channels/${ch}/links/77`);
  await tell('unlinked', msg('/list'));
  t.note('the film is still paused', (await t.task(film)).state);
  await t.state(t.norm.bind('chat torrent', tor.infohash), 'downloading');

  // LINE
  r = await t.req('line channel', 'POST', '/channels', { json: { service: 'line', config: { access_token: 'at', channel_secret: 'cs', to: 'U1' }, operate: true, lang: 'TCH' }, loose: ['code', 'command'] });
  const line = r.json.channel.id, hook = async (label, events, sig, id = line) => {
    const body = JSON.stringify({ events });
    return t.req(`line ${label}`, 'POST', `/line/${id}`, { as: 'nobody', body, headers: { 'X-Line-Signature': sig || crypto.createHmac('sha256', 'cs').update(body).digest('base64') } });
  };
  const ev = (text, id) => ({ type: 'message', webhookEventId: id, replyToken: `r-${id}`, source: { userId: 'Uabc' }, message: { type: 'text', text } });
  // What LINE is told: n messages, or fewer when no more come
  const told = [], answered = async (n, ms = 20000) => {
    for (const end = Date.now() + ms; told.length < n && Date.now() < end; await t.sleep(100)) told.push(...(await t.world('GET', 'requests')).filter((x) => x.host === 'api.line.me'));
  };
  await t.world('GET', 'requests');
  await hook('wrong signature', [ev('/list', 'e0')], 'x');
  await hook('unknown channel', [], null, 'ch_nothing00');
  await hook('link', [ev(`/link ${r.json.pair.code}`, 'e1')]);
  await answered(1);
  await hook('list', [ev('/list', 'e2')]);
  await answered(2);
  await hook('the same event again', [ev('/list', 'e2')]);
  await hook('an event of 2023', [{ ...ev('/list', 'e3'), timestamp: 1700000000000 }]);
  await answered(3, 5000);
  await t.sleep(500);
  await answered(9, 200);
  // A program that knows the secret of the channel could write as anybody linked
  await t.req('line secret by a token', 'PATCH', `/channels/${line}`, { as: await t.token('admin', { scopes: ['notify:manage'] }), json: { config: { channel_secret: 'cs' } }, pick: (j) => ({ linked: j.channel.linked }) });
  await t.req('line links after that', 'GET', `/channels/${line}/links`, { pick: (j) => j.links.map((l) => l.chat_user) });
  t.note('line answers', told.map((x) => ({ url: x.url, auth: x.headers.authorization, body: JSON.parse(x.body) })));
};
