// Accounts of file hosting sites: what is asked of each service, what its
// answers become, and downloads through them. The services are played by the
// world, with the fields their documentation names.
'use strict';
exports.bt = false;

const FICHIER = 'api.1fichier.com/v1', RAPID = 'rapidgator.net/api/v2', REAL = 'api.real-debrid.com/rest/1.0', ALL = 'api.alldebrid.com/v4', DRIVE = 'drive.usercontent.google.com/download';

exports.run = async (t) => {
  await t.quiet({ http: { max_num: 10 } });
  const J = 'application/json', say = (p, j, status = 200) => t.serve(p, j, J, status);
  const asked = async () => (await t.world('GET', 'requests')).map((x) => ({ method: x.method, host: x.host, url: x.url, accept: x.headers.accept, authorization: x.headers.authorization, type: x.headers['content-type'], agent: x.headers['user-agent'], cookie: x.headers.cookie, body: x.body }));

  // The debrid services know the sites they serve
  await say(`${REAL}/hosts/domains`, ['one.example.net', 'www.two.example.net']);
  await say(`${ALL}/hosts/domains`, { status: 'success', data: { hosts: ['www.three.example.net'], redirectors: ['chain.example.net'] } });

  // --- accounts: what a service says about one
  const FAR = '2099-01-02 03:04:05', PAST = '2020-01-02 03:04:05', unix = Date.parse('2099-01-02T03:04:05Z') / 1000;
  const users = {
    '1fichier': [`${FICHIER}/user/info.cgi`, { premium: { status: 'OK', offer: 'Premium', premium_expire: FAR }, 'premium, by the time alone': { status: 'OK', subscription_end: unix }, 'credits left': { status: 'OK', offer: 'Access', available_credits_in_gigabyte: '1.5' }, free: { status: 'OK' }, over: { status: 'OK', offer: 'Premium', premium_end: PAST },
      'wrong key': [403, { status: 'KO', message: 'Bad key' }], 'a refusal': { status: 'KO', message: 'Something new #42' }, flood: { status: 'KO', message: 'Flood detected: IP Locked #38' }, 'no JSON': 'x', empty: '', 'an error page': [500, 'down'] }],
    rapidgator: [`${RAPID}/user/login`, { premium: { status: 200, response: { token: 'T1', user: { is_premium: true, premium_end_time: unix, traffic: { left: '1234567' } } } }, free: { status: 200, response: { token: 'T1', user: { is_premium: false } } }, 'no user': { status: 200, response: { token: 'T1' } },
      'wrong password': { status: 401, details: 'Error: Wrong e-mail or password.' }, 'another refusal': { status: 423, details: 'Under maintenance' }, 'without a word': { status: 503 } }],
    realdebrid: [`${REAL}/user`, { premium: { type: 'premium', expiration: '2099-01-02T03:04:05.000Z' }, free: { type: 'free', expiration: '' }, 'wrong token': [401, { error: 'bad_token', error_code: 8 }], 'another refusal': [503, { error: 'service_unavailable', error_code: 99 }], 'without a word': [500, {}] }],
    alldebrid: [`${ALL}/user`, { premium: { status: 'success', data: { user: { isPremium: true, premiumUntil: unix } } }, free: { status: 'success', data: { user: { isPremium: false } } }, 'wrong key': { status: 'error', error: { code: 'AUTH_BAD_APIKEY', message: 'The auth apikey is invalid' } }, 'another refusal': { status: 'error', error: { code: 'NEW', message: 'Something new' } }, 'without a word': { status: 'error' } }],
  };
  const ids = {}, named = (name) => ({ before: (r) => { if (r.json && r.json.account) t.norm.bind(name, r.json.account.id); } });
  for (const [kind, [p, answers]] of Object.entries(users)) {
    await t.world('GET', 'requests');
    for (const [l, a] of Object.entries(answers)) {
      const [status, j] = Array.isArray(a) ? a : [200, a];
      await say(p, j, status);
      if (!ids[kind]) {
        const r = await t.req(`${kind}: ${l}`, 'POST', '/accounts', { json: { kind, username: kind === 'rapidgator' ? 'me@example.com' : '', secret: 'KEY 1' }, ...named(`${kind} account`) });
        ids[kind] = r.json.account.id;
        t.note(`${kind}: what it was asked`, await asked());
      } else { const r = await t.call('POST', `/accounts/${ids[kind]}/verify`, { json: {} }); t.note(`${kind}: ${l}`, t.norm.value({ status: r.status, info: r.json.account ? r.json.account.info : r.json })); }
    }
    await say(p, Object.values(answers)[0]);
    await t.call('POST', `/accounts/${ids[kind]}/verify`, { json: {} });
  }
  const jar = (rows) => `# Netscape HTTP Cookie File\n${rows.map((x) => x.join('\t')).join('\n')}\n`;
  const jars = { good: jar([['.files.example.com', 'TRUE', '/', 'FALSE', '4070908800', 'sid', 'abc'], ['files.example.com', 'FALSE', '/f/7', 'FALSE', '0', 'deep', '1'], ['.files.example.com', 'TRUE', '/', 'TRUE', '0', 'only_https', '1'], ['.old.example.com', 'TRUE', '/', 'FALSE', '1500000000', 'x', 'y']]), old: jar([['.files.example.com', 'TRUE', '/', 'FALSE', '1500000000', 'x', 'y']]), 'no jar': 'hello' };
  for (const [l, secret] of Object.entries(jars)) { const r = await t.req(`cookies: ${l}`, 'POST', '/accounts', { json: { kind: 'cookies', host: '', secret }, ...named(`cookies account, ${l}`) }); if (l === 'good') ids.cookies = r.json.account.id; else await t.call('DELETE', `/accounts/${r.json.account.id}`); }

  // --- links: through an account that fits, or why not
  const direct = (n) => `http://files.example.com/f/2000/${n}.bin`;
  const go = async (label, source, o = {}) => {
    await t.world('GET', 'requests');
    const r = await t.call('POST', '/tasks', { json: { source, ...o.json }, as: o.as });
    if (!r.json.id) { t.note(`${label}`, { status: r.status, answer: t.norm.value(r.json) }); return; }
    const x = await t.state(r.json.id, 'done', 'error');
    t.note(label, { added: { name: r.json.name }, state: x.state, name: x.name, size: x.size, error: x.error, source: x.source });
    if (o.asked) t.note(`${label}: what was asked`, (await asked()).filter((y) => !/^bytes/.test(y.body)));
    await t.call('DELETE', `/tasks/${r.json.id}?delete_files=true`);
  };
  const ok1 = async () => { await say(`${FICHIER}/download/get_token.cgi`, { status: 'OK', url: direct('one') }); await say(`${FICHIER}/file/info.cgi`, { filename: 'Given name.bin', size: 2000 }); };
  await ok1();
  await go('1fichier link', 'https://1fichier.com/?abcdefghij', { asked: true });
  for (const kind of ['rapidgator', 'cookies']) await go(`an account of another kind by its id: ${kind}`, 'http://files.lan/f/50/other.bin', { asked: true, json: { account: { mode: 'id', id: ids[kind] } } });
  await go('1fichier link of an account without one', 'https://1fichier.com/?abcdefghij', { as: 'alice' });
  for (const [l, [s, m]] of Object.entries({ missing: [404, 'Resource not found #606'], 'premium only': [403, 'Premium required'], flood: [403, 'Flood detected'], 'no credit': [403, 'Not enough credit'], 'wrong key': [401, 'x'], other: [500, 'Oops'], 'without a word': [500, ''] })) {
    await say(`${FICHIER}/download/get_token.cgi`, { status: 'KO', message: m }, s);
    await go(`1fichier link: ${l}`, 'https://1fichier.com/?abcdefghij');
  }
  await ok1();
  await t.req('1fichier: the account after that', 'GET', '/accounts', { pick: (j) => j.accounts.filter((x) => x.id === ids['1fichier']).map((x) => x.info) });

  await say(`${RAPID}/file/download`, { status: 200, response: { download_url: direct('two') } });
  await say(`${RAPID}/file/info`, { status: 200, response: { file: { name: 'From Rapidgator.bin', size: '2000' } } });
  await go('rapidgator link', 'https://rapidgator.net/file/0123456789abcdef/x.rar.html', { asked: true });
  await go('rapidgator link: no file in it', 'https://rapidgator.net/article/premium');
  for (const [l, j] of Object.entries({ missing: { status: 404, details: 'File not found' }, 'traffic used up': { status: 406, details: 'You have reached your daily traffic limit' }, 'session over twice': { status: 401, details: 'Session not exist' } })) { await say(`${RAPID}/file/download`, j); await go(`rapidgator link: ${l}`, 'https://rapidgator.net/file/0123456789abcdef/x.rar.html', { asked: l === 'session over twice' }); }

  await say(`${REAL}/unrestrict/link`, { download: direct('three'), filename: 'From Real-Debrid.bin', filesize: 2000 });
  await go('realdebrid link', 'https://two.example.net/file/1', { asked: true });
  for (const [l, [s, j]] of Object.entries({ missing: [503, { error: 'unavailable_file', error_code: 24 }], 'not this site': [503, { error: 'unsupported_hoster', error_code: 16 }], traffic: [503, { error: 'traffic_exhausted', error_code: 36 }], premium: [403, { error: 'permission_denied', error_code: 20 }], later: [503, { error: 'too_many_requests', error_code: 34 }], other: [503, { error: 'new_error', error_code: 77 }] })) { await say(`${REAL}/unrestrict/link`, j, s); await go(`realdebrid link: ${l}`, 'https://two.example.net/file/1'); }
  await say(`${ALL}/link/unlock`, { status: 'success', data: { link: direct('four'), filename: 'From AllDebrid.bin', filesize: 2000 } });
  await go('alldebrid link', 'https://sub.three.example.net/file/1', { asked: true });
  for (const [l, j] of Object.entries({ missing: { status: 'error', error: { code: 'LINK_DOWN', message: 'x' } }, later: { status: 'success', data: { delayed: 5 } }, nothing: { status: 'success', data: {} }, limit: { status: 'error', error: { code: 'LINK_HOST_LIMIT_REACHED', message: 'x' } }, 'not this site': { status: 'error', error: { code: 'LINK_HOST_NOT_SUPPORTED', message: 'x' } }, other: { status: 'error', error: { code: 'NEW', message: 'Something new' } } })) { await say(`${ALL}/link/unlock`, j); await go(`alldebrid link: ${l}`, 'https://sub.three.example.net/file/1'); }
  await go('alldebrid link: a redirector', 'https://chain.example.net/x');
  await go('cookies link', direct('five').replace('/f/2000/', '/f/7/'), { asked: true });
  await go('cookies link of another account', direct('five').replace('/f/2000/', '/f/7/'), { as: 'alice', asked: true });

  // --- Google Drive: public files need no account
  const page = (s) => t.serve(DRIVE, s, 'text/html; charset=utf-8');
  await t.serve(DRIVE, Buffer.alloc(3000, 'd'), 'application/octet-stream', 200, { 'X-Disposition': `attachment; filename="plain.bin"; filename*=UTF-8''%E9%9B%BB%E5%BD%B1.bin` });
  await go('drive: a file', 'https://drive.google.com/file/d/1AbCdEfGhIjKlMnOpQrStUvWxYz012345/view?usp=sharing', { asked: true });
  await go('drive: open?id=', 'https://drive.google.com/open?id=1AbCdEfGhIjKlMnOpQrStUvWxYz012345');
  await go('drive: a folder', 'https://drive.google.com/drive/folders/1AbCdEfGhIjKlMnOpQrStUvWxYz012345');
  for (const [l, s] of Object.entries({ 'quota exceeded': '<title>Google Drive - Quota exceeded</title>', 'some page': '<p>hello</p>', 'the warning again': '<form id="download-form" action="https://drive.usercontent.google.com/download" method="get"><input type="hidden" name="id" value="1Ab"><input type="hidden" name="confirm" value="t"></form>', 'a form to elsewhere': '<form id="download-form" action="https://www.example.com/x"><input type="hidden" name="id" value="1Ab"></form>' })) { await page(s); await go(`drive: ${l}`, 'https://drive.google.com/file/d/1AbCdEfGhIjKlMnOpQrStUvWxYz012345/view'); }
  for (const s of [401, 403, 404, 429, 500]) { await t.serve(DRIVE, 'x', 'text/plain', s); await go(`drive: status ${s}`, 'https://drive.google.com/file/d/1AbCdEfGhIjKlMnOpQrStUvWxYz012345/view'); }
  await go('mega: a link', 'https://mega.nz/file/abc#def');

  // An address that is over is asked for again, and the download goes on. Not
  // by a restart: a task that is taken up in the first moment after a start,
  // paused or not, may be given the link itself for an address
  const half = Buffer.alloc(3000000, 'again ');
  await t.serve('first.bin', half); await t.serve('second.bin', half);
  await say(`${FICHIER}/download/get_token.cgi`, { status: 'OK', url: 'http://files.example.com/s/first.bin?hold=1500000' });
  await say(`${FICHIER}/file/info.cgi`, {});
  const id = await t.add('admin', { source: 'https://1fichier.com/?klmnopqrst' });
  await t.until('half', async () => (await t.task(id)).done === 1500000, 30000);
  await t.call('POST', `/tasks/${id}/pause`, { json: {} });
  await t.state(id, 'paused');
  await t.serve('first.bin', 'over', 'text/plain', 403);
  await say(`${FICHIER}/download/get_token.cgi`, { status: 'OK', url: 'http://files.example.com/s/second.bin' });
  await t.world('GET', 'requests');
  await t.call('POST', `/tasks/${id}/resume`, { json: {} });
  const end = await t.state(id, 'done', 'error');
  t.note('an address that is over', { name: end.name, state: end.state, size: end.size, error: end.error, asked: [...new Set((await t.world('GET', 'requests')).filter((x) => /example|1fichier/.test(x.host)).map((x) => `${x.method} ${x.host}${x.url}`))], location: end.location, there: require('fs').readdirSync('/share/Download'), right: end.state === 'done' && require('fs').readFileSync(`/share/${end.location}`).equals(half) });

  // No way there: the message has the address that was asked for
  await t.call('PUT', '/settings', { json: { proxy: { profiles: [{ id: 'dead', name: 'Dead', type: 'http', host: '10.77.0.2', port: 9 }], url_default: 'dead' } } });
  for (const [kind, id] of Object.entries(ids)) { const r = await t.call('POST', `/accounts/${id}/verify`, { json: {} }); t.note(`${kind}: cannot be reached`, t.norm.value({ status: r.status, info: r.json.account ? r.json.account.info : r.json })); }
  await go('rapidgator link: cannot be reached', 'https://rapidgator.net/file/0123456789abcdef/x.rar.html');
  await t.call('PUT', '/settings', { json: { proxy: { url_default: '' } } });

  // An account that ends soon, or whose traffic is used up, is said once a day
  await say(`${REAL}/user`, { type: 'premium', expiration: new Date(Date.now() + 86400000).toISOString() });
  for (let i = 0; i < 2; i++) await t.call('POST', `/accounts/${ids.realdebrid}/verify`, { json: {} });
  await t.req('account events', 'GET', '/events?limit=500', { pick: (j) => j.events.filter((e) => e.type === 'account.expiring') });
};
