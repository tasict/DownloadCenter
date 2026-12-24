// Downloads with data on the way: connections, limits, redirects, servers
// that break off or change the file, names, FTP.
'use strict';
const fs = require('fs');
exports.bt = false;
exports.run = async (t) => {
  await t.quiet({ http: { max_num: 10 }, ftp: { max_num: 10 } });
  const F = 'http://files.lan', MiB = 1 << 20, sha = (b) => t.torrents.sha1(b).toString('hex');
  const right = (file, body) => sha(fs.readFileSync(`/share/Download/${file}`)) === sha(body);
  const asked = async (re) => (await t.world('GET', 'requests')).filter((x) => re.test(x.url || ''));
  const start = async (label, source, more = {}) => t.norm.bind(label, await t.add('admin', { source, ...more }));
  const end = async (label, id) => { const x = await t.state(id, 'done', 'error'); t.note(`${label}: end`, { state: x.state, error: x.error, name: x.name, size: x.size, done: x.done, location: x.location }); return x; };
  const log = async (label, id) => t.note(`${label}: log`, (await t.call('GET', `/tasks/${id}/log`)).json.log.map((l) => l.msg).reverse());

  // Several connections, each with a part of its own
  const many = await start('many', `${F}/f/${16 * MiB}/many.bin?bps=${2 * MiB}`);
  await end('many', many);
  const reqs = await asked(/many/), first = reqs[0], more = reqs.slice(1);
  t.note('many: the first request', { method: first.method, headers: first.headers });
  t.note('many: the others', { together: Object.values(await t.world('GET', 'peak')), method: [...new Set(more.map((x) => x.method))], ranges: more.every((x) => /^bytes=\d+-\d+$/.test(x.headers.range)), headers: { ...more[0].headers, range: 'a part' } });
  t.note('many: the file is right', right('many.bin', t.torrents.data('many.bin', 16 * MiB)));

  // Limits, of a task and of all
  const timed = async (label, id) => { const t0 = Date.now(); await t.state(id, 'done'); const s = (Date.now() - t0) / 1000; t.note(label, s > 2 && s < 9 ? 'about four seconds' : s); };
  const slow = await start('limited', `${F}/f/${2 * MiB}/limited.bin`, { start: false });
  await t.req('limited: set', 'PATCH', `/tasks/${slow}`, { json: { max_download: 512 * 1024 } });
  await t.call('POST', `/tasks/${slow}/resume`);
  await timed('limited: takes', slow);
  await t.call('PUT', '/settings', { json: { http: { max_down: 512 } } });
  await timed('all limited: takes', await start('all limited', `${F}/f/${2 * MiB}/all.bin`));
  await t.call('PUT', '/settings', { json: { http: { max_down: 0 } } });

  // Redirects: what goes along, and to where
  const to = (u) => encodeURIComponent(u);
  const headers = ['X-Test: 1', 'Accept-Language: de', 'Cookie: a=b', 'Referer: http://x.lan/'];
  await t.world('GET', 'requests');
  const redirects = {
    'same host': [`http://me:pw@files.lan/r/302?to=${to(`${F}/f/60/same.bin`)}`],
    relative: [`http://me:pw@files.lan/r/301?to=${to('/f/61/relative.bin?a=b#part')}`],
    'another host': [`http://me:pw@files.lan/r/303?to=${to('http://www.example.com/f/62/other.bin')}`],
    'another port': [`http://me:pw@files.lan/r/307?to=${to('http://files.lan:8000/f/63/port.bin')}`],
    'http to https': [`http://me:pw@files.example.com/r/308?to=${to('https://files.example.com/f/64/up.bin')}`],
    'https to http': [`https://me:pw@files.example.com/r/302?to=${to('http://files.example.com/f/65/down.bin')}`],
    'with a login': [`${F}/r/302?to=${to('http://you:secret@files.lan/f/66/login.bin')}`],
    'two hops back': [`http://me:pw@files.lan/r/302?to=${to(`http://www.example.com/r/302?to=${to(`${F}/f/67/back.bin`)}`)}`],
    'to ftp': [`${F}/r/302?to=${to('ftp://ftp:secret@files.lan/10/x.bin')}`],
    'to a file': [`${F}/r/302?to=${to('file:///etc/passwd')}`],
    'in circles': [`${F}/r/302?to=${to('http://files.lan/s/loop')}`],
    'to nowhere': [`${F}/r/302?to=`],
    'a page': [`${F}/r/300?to=${to(`${F}/f/68/x.bin`)}`],
  };
  await t.world('PUT', 's/loop', '', { 'X-Status': '302', 'X-Location': `${F}/s/loop` });
  for (const [l, [u]] of Object.entries(redirects)) await end(`redirect ${l}`, await start(`redirect ${l}`, u, { headers }));
  const arrived = await asked(/^\/f\/6\d\//);
  t.note('redirects: what arrived', Object.fromEntries(arrived.map((x) => [`${x.scheme}://${x.host}${x.url}`, x.headers]).sort((a, b) => (a[0] < b[0] ? -1 : 1))));

  // The server breaks off in the middle: it goes on from there
  const cut = await start('cut off', `${F}/f/${3 * MiB}/cut.bin?hold=${1.5 * MiB}`);
  await t.until('half of it', async () => (await t.task(cut)).done >= 1.5 * MiB - 65536);
  await t.world('GET', 'requests');
  await t.world('PUT', 'open', '');
  await t.world('GET', 'release');
  await end('cut off', cut);
  await log('cut off', cut);
  t.note('cut off: asked again for', (await asked(/cut/)).map((x) => ({ range: /^bytes=[1-9]\d*-/.test(x.headers.range), 'if-range': x.headers['if-range'] }))[0]);
  t.note('cut off: the file is right', right('cut.bin', t.torrents.data('cut.bin', 3 * MiB)));
  await t.world('PUT', 'close', '');

  // Paused, and meanwhile the server has another file
  const one = Buffer.alloc(3 * MiB, 'one '), two = Buffer.alloc(3 * MiB, 'two!');
  await t.serve('changing.bin', one);
  const changed = await start('changed', `${F}/s/changing.bin?hold=${1.5 * MiB}`);
  await t.until('half of it', async () => (await t.task(changed)).done >= 1.5 * MiB - 65536);
  await t.call('POST', `/tasks/${changed}/pause`);
  await t.serve('changing.bin', two);
  await t.world('PUT', 'open', '');
  await t.call('POST', `/tasks/${changed}/resume`);
  await end('changed', changed);
  await log('changed', changed);
  t.note('changed: is the new file', right('changing.bin', two));
  await t.world('PUT', 'close', '');

  // Names: from the server, from the address, and when the name is taken
  const cds = { plain: 'attachment; filename=plain.bin', 'quoted; with more': 'attachment; filename="a;b, c.bin"; size=5', 'UTF-8': "attachment; filename=\"x.bin\"; filename*=UTF-8''%E9%9B%BB%E5%BD%B1.bin", 'raw UTF-8': 'attachment; filename="電影 raw.bin"', 'a path': 'attachment; filename="../../etc/passwd"',
    'a Windows path': 'attachment; filename="C:\\\\dir\\\\win.bin"', 'percent signs': 'attachment; filename="100%25%20sure.bin"', dots: 'attachment; filename=".."', empty: 'attachment; filename=""', broken: 'attachment; filename="open', inline: 'inline; filename=inline.bin', 'hidden file': 'attachment; filename=".hidden"', 'control characters': 'attachment; filename="a\tb.bin"', 'reserved characters': 'attachment; filename="a:b*c?d<e>f|g.bin"' };
  let n = 100;
  const names = {};
  for (const [l, cd] of Object.entries(cds)) names[l] = await t.add('admin', { source: `${F}/f/${++n}/fallback%20${n}.bin?cd=${to(cd)}` });
  for (const [l, p] of Object.entries({ 'address: escaped slash': 'a%2Fb.bin', 'address: folder': 'folder/', 'address: dots': 'x/%2e%2e', 'address: spaces': '%20spaces%20.bin%20', 'address: plus': 'a+b%2Bc.bin', 'address: not UTF-8': '%ff%fe.bin', 'address: long': `${'long'.repeat(80)}.bin`, 'address: long, in Chinese': `${encodeURIComponent('長'.repeat(120))}.bin`, 'address: trailing dot': 'dot.', 'address: semicolon': 'a;b=c.bin' })) names[l] = await t.add('admin', { source: `${F}/f/${++n}/${p}` });
  names['no path'] = await t.add('admin', { source: 'http://hooks.lan' });
  const got = {};
  for (const [l, id] of Object.entries(names)) { const x = await t.state(id, 'done', 'error'); got[l] = { name: x.name, location: x.location, ...(x.error ? { error: x.error } : {}) }; }
  t.note('names', got);
  for (let i = 1; i <= 3; i++) await end(`the same name ${i}`, await start(`the same name ${i}`, `${F}/f/${200 + i}/same%20name.tar.gz`));
  await end('a name of its own', await start('a name of its own', `${F}/f/210/x.bin`, { name: 'same name.tar.gz' }));

  // Logins
  await t.world('GET', 'requests');
  const manual = { account: { mode: 'manual', user: 'me', pass: 'p:w' } };
  await end('login typed in', await start('login typed in', `${F}/f/70/typed.bin?auth=me:p:w`, manual));
  await end('login wrong', await start('login wrong', `${F}/f/71/typed.bin?auth=me:other`, manual));
  await end('login in the address', await start('login in the address', 'http://m%40e:p%3Aw@files.lan/f/72/typed.bin?auth=m@e:p:w'));
  t.note('logins: what arrived', (await asked(/typed/)).map((x) => [x.url, x.headers.authorization]));

  // FTP: asks for the size, then for the file; a stopped one goes on
  for (const [l, u] of Object.entries({ ftp: 'ftp://ftp:secret@files.lan/70000/one%20file.bin', 'ftp wrong password': 'ftp://ftp:no@files.lan/70000/two.bin', 'ftp no such file': 'ftp://ftp:secret@files.lan/nothing.bin' })) { const id = await start(l, u); await end(l, id); await log(l, id); }
  t.note('ftp: the file is right', right('one file.bin', t.torrents.data('one file.bin', 70000)));

  // Servers that answer something else
  for (const [l, u] of Object.entries({ 'no such host': 'http://nothing.lan/x.bin', 'status 500': `${F}/f/1/e500.bin?status=500`, 'status 416': `${F}/f/1/e416.bin?status=416`, 'status 204': `${F}/f/1/e204.bin?status=204`, 'status 410': `${F}/f/1/e410.bin?status=410`, 'status 401': `${F}/f/1/e401.bin?status=401` })) {
    const id = await start(l, u);
    await t.until(`${l} settles`, async () => { const x = await t.task(id); return x.state === 'error' || (x.state === 'queued' && ((await t.call('GET', `/tasks/${id}/log`)).json.log || []).length > 1); }, 60000);
    await t.req(l, 'GET', `/tasks/${id}`, { pick: (j) => ({ state: j.task.state, error: j.task.error, name: j.task.name, log: j.log.map((x) => x.msg).reverse() }) });
  }
  t.note('left in the temporary folder', fs.readdirSync(`${t.nas.V1}/@DownloadCenterTemp`).length);
};
