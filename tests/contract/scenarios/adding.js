// The ways into the list besides one plain address: links found in a text or
// a page, uploaded torrents that are only looked at, links that turn out to
// be torrents, the same content twice, logins, several at once.
'use strict';
exports.run = async (t) => {
  await t.quiet({ http: { max_num: 10 } });
  const F = 'http://files.lan';
  const torrent = (n, more) => t.torrents.make({ name: n, files: [['a.bin', 40000], ['sub/b.txt', 3000]], announce: 'http://tracker.lan/announce', ...more });

  // --- links in a text
  const text = (label, s, o = {}) => t.req(`text: ${label}`, 'POST', '/tasks/extract', { json: { text: s }, ...o });
  await text('nothing', '');
  await text('no links', 'see files.lan/a.zip, mailto:a@b.c or file:///etc/passwd');
  await text('one of each', `${F}/a.zip HTTPS://Files.LAN/B.TAR.GZ ftp://u:p@files.lan/c.iso sftp://files.lan/d ftps://files.lan/e.bin scp://files.lan/f magnet:?xt=urn:btih:${'a'.repeat(40)}&dn=A%20Name thunder://${Buffer.from(`AA${F}/g.mp4ZZ`).toString('base64')}`);
  await text('what follows a link', `(${F}/a.zip), "${F}/b.zip"; <${F}/c.zip> ${F}/d.zip... ${F}/e.zip?x=1&y=2! ${F}/f_(1).zip 看${F}/g.zip。${F}/h.zip、完`);
  await text('names', [`${F}/`, F, `${F}/page`, `${F}/a%20b%2Fc.zip`, `${F}/x.html`, `${F}/x.php?id=1`, `${F}/x.torrent?a=b`, `${F}/%E9%9B%BB.mkv`, `${F}/%zz.zip`, `${F}/a.zip#part`].join('\n'));
  await text('twice', `${F}/a.zip ${F}/a.zip ${F}/a.zip#x`);
  await text('a file hoster', 'https://mega.nz/file/abc#key https://www.mediafire.com/file/x/y.zip/file https://drive.google.com/file/d/abc/view');
  await text('2001 links', Array.from({ length: 2001 }, (_, i) => `${F}/${i}.zip`).join(' '), { pick: (j) => ({ links: j.links.length, last: j.links[j.links.length - 1].name }) });
  await t.req('text: of a wrong type', 'POST', '/tasks/extract', { json: { text: 5 } });

  // --- links in a page
  const page = (label, name, html, o = {}) => t.serve(name, html, 'text/html').then(() => t.req(`page: ${label}`, 'POST', '/tasks/extract', { json: { url: `http://www.example.com/s/${encodeURIComponent(name)}`, ...o.more }, ...o }));
  await t.world('GET', 'requests');
  await page('links of all kinds', 'links.html', `<html><a href="a.zip">a</a> <a HREF='/b.iso'>b</a> <a href="../c.tar.gz#x">c</a> <a href="${F}/d.mkv?x=1&amp;y=2">d</a> <a href="page.html">p</a> <a href="noext">n</a>
    <a href="x.xyz">x</a> <img src="i.jpg"> <video data-url="v.mp4"></video> <a href="magnet:?xt=urn:btih:${'b'.repeat(40)}&amp;dn=B">m</a> <a href="javascript:alert(1)">j</a> <a href="mailto:a@b.c">m</a> <a href=unquoted.zip>u</a>
    <script>var s = "${F}/script.exe";</script> <a href="t.torrent">t</a> <a href="a.zip">again</a> <a href="//files.lan/s.7z">s</a> ${F}/bare.zip ${F}/bare.html</html>`);
  t.note('page: how it was asked for', (await t.world('GET', 'requests')).map((x) => ({ method: x.method, host: x.host, url: x.url, headers: x.headers })));
  await page('nothing', 'none.html', '<html></html>');
  await t.req('page: after a redirect', 'POST', '/tasks/extract', { json: { url: `${F}/r/302?to=${encodeURIComponent('http://www.example.com/s/none.html')}` } });
  await t.req('page: spaces around the address', 'POST', '/tasks/extract', { json: { url: ' http://www.example.com/s/none.html ' } });
  await t.req('page: address and text', 'POST', '/tasks/extract', { json: { url: 'http://www.example.com/s/none.html', text: `${F}/a.zip` } });
  for (const [l, url] of Object.entries({ ftp: 'ftp://files.lan/x', 'no address': 'x', 'not there': `${F}/none`, 'no such name': 'http://nowhere.lan/', refused: 'http://files.lan:9/', 'wrong certificate': 'https://selfsigned.example.com/' })) await t.req(`page: ${l}`, 'POST', '/tasks/extract', { json: { url } });

  // --- torrents that are only looked at
  const A = torrent('Album', { comment: 'A comment', tiers: [['http://tracker.lan/a'], ['http://tracker.lan/b']] }), P = torrent('Private', { isPrivate: true }), one = t.torrents.make({ name: 'one.bin', files: [['', 100]] });
  const look = (label, form, o = {}) => t.req(`look at: ${label}`, 'POST', '/tasks/probe', { form, ...o });
  await look('a folder', [['file', A.bytes, 'a.torrent']]);
  await look('a private one', [['file', P.bytes, 'p.torrent']]);
  await look('a single file, as file[]', [['file[]', one.bytes, 'one.torrent'], ['folder', 'Media'], ['move_to', '']]);
  await look('two: the first counts', [['file', A.bytes, 'a.torrent'], ['file', P.bytes, 'p.torrent']], { pick: (j) => j.torrent.name });
  await look('garbage', [['file', 'x', 'x.torrent']]);
  await look('no file', [['folder', 'Media']]);
  await look('by a token without torrents', [['file', A.bytes, 'a.torrent']], { as: await t.token('admin', { scopes: ['tasks:add'], sources: ['url', 'magnet'] }) });
  await t.req('look at: no form', 'POST', '/tasks/probe', { body: 'x', headers: { 'Content-Type': 'multipart/form-data; boundary=x' } });
  await t.req('look at: a form without a boundary', 'POST', '/tasks/probe', { body: 'x', headers: { 'Content-Type': 'multipart/form-data' } });
  await t.addTorrent('admin', A.bytes, { start: 'false' });
  t.norm.bind('album', A.infohash);
  const check = (label, form, o = {}) => t.req(`check: ${label}`, 'POST', '/tasks/check', { form, ...o });
  const again = torrent('Album', { source: 'x' }), other = torrent('Album', { files: [['a.bin', 40001], ['sub/b.txt', 3000]] });
  await check('the same, other content, garbage', [['file', A.bytes, 'a.torrent'], ['file[]', P.bytes, 'p.torrent'], ['file', 'x', 'x.torrent']]);
  await check('the same content in another torrent', [['file', again.bytes, 'again.torrent'], ['file', other.bytes, 'other.torrent'], ['folder', 'Media']]);
  await check('the same content, by alice', [['file', again.bytes, 'again.torrent']], { as: 'alice' });
  await check('no file', [['folder', 'Media']]);
  await check('by a token without torrents', [['file', A.bytes, 'a.torrent']], { as: await t.token('admin', { scopes: ['tasks:add'], sources: ['url'] }) });

  // --- the same content as another source of a task
  const merge = (label, bytes, of, o = {}) => t.req(`merge: ${label}`, 'POST', '/tasks/torrent', { form: [['file', bytes, 'x.torrent'], ['content_of', of]], ...o });
  await merge('other files', other.bytes, A.infohash);
  await merge('no such task', again.bytes, 'f'.repeat(40));
  await merge('by alice', again.bytes, A.infohash, { as: 'alice' });
  await merge('the same torrent', A.bytes, A.infohash);
  await merge('a private one', torrent('Album', { isPrivate: true }).bytes, A.infohash);
  t.norm.bind('again', again.infohash);
  await merge('added', again.bytes, A.infohash);
  await merge('added again', again.bytes, A.infohash);
  await t.req('merge: what the task shows', 'GET', `/tasks/${A.infohash}`, { pick: (j) => ({ sources: j.sources, log: j.log.map((l) => l.msg).sort() }) });
  await t.req('merge: the source as a task of its own', 'POST', '/tasks/torrent', { form: [['file', again.bytes, 'x.torrent']] });
  await t.req('merge: with a missing task, as an address', 'POST', '/tasks', { json: { source: `${F}/f/5/content.bin`, content_of: 'x', start: false }, pick: (j) => j.error || Object.keys(j) });

  // --- an address that turns out to be a torrent
  const L = t.torrents.make({ name: 'linked.bin', files: [['', 100]] });
  t.norm.bind('linked', L.infohash);
  await t.serve('linked.torrent', L.bytes, 'application/x-bittorrent');
  await t.serve('page.torrent', '<html>log in</html>', 'text/html');
  await t.req('torrent by address: by a token without torrents', 'POST', '/tasks', { as: await t.token('admin', { scopes: ['tasks:add'], sources: ['url'] }), json: { source: `${F}/s/linked.torrent`, start: false } });
  await t.req('torrent by address', 'POST', '/tasks', { json: { source: `${F}/s/linked.torrent`, start: false } });
  await t.req('torrent by address: shown as', 'GET', `/tasks/${L.infohash}`, { pick: (j) => ({ kind: j.task.kind, source: j.task.source, name: j.task.name }) });
  await t.req('torrent by address: no torrent there', 'POST', '/tasks', { json: { source: `${F}/s/page.torrent`, start: false } });
  await t.req('torrent by address: on the NAS, by alice', 'POST', '/tasks', { as: 'alice', json: { source: 'http://10.77.0.1:8899/x.torrent', start: false } });

  // --- what a token may add
  const url = await t.token('admin', { scopes: ['tasks:add'], sources: ['magnet'] });
  await t.req('token for magnet links: an address', 'POST', '/tasks', { as: url, json: { source: `${F}/f/5/token.bin` } });
  await t.req('token for magnet links: both', 'POST', '/tasks', { as: url, json: { sources: [`${F}/f/5/token.bin`, `magnet:?xt=urn:btih:${'d'.repeat(40)}`], start: false } });
  await t.req('token for addresses: a magnet link', 'POST', '/tasks', { as: await t.token('admin', { scopes: ['tasks:add'], sources: ['url'] }), json: { source: `magnet:?xt=urn:btih:${'e'.repeat(40)}` } });
  const bound = await t.token('admin', { scopes: ['tasks:add'], folders: ['Media'] }), small = t.torrents.make({ name: 'Looked at', files: [['a.bin', 10]] });
  for (const folder of ['Media', 'Download']) {
    const form = [['file', small.bytes, 'a.torrent'], ['folder', folder]];
    await t.req(`token for a folder: check with ${folder}`, 'POST', '/tasks/check', { as: bound, form });
    await t.req(`token for a folder: probe with ${folder}`, 'POST', '/tasks/probe', { as: bound, form });
  }
  await t.req('token for a folder: another', 'POST', '/tasks', { as: await t.token('admin', { scopes: ['tasks:add'], folders: ['Media'] }), json: { source: `${F}/f/5/token.bin` } });
  await t.req('token for a folder', 'POST', '/tasks', { as: await t.token('admin', { scopes: ['tasks:add'], folders: ['Media'] }), json: { source: `${F}/f/5/token.bin`, folder: 'Media', start: false } });

  // --- logins, and who a task came from
  const login = async (label, as, account, source = `${F}/f/30/${label.replace(/\W/g, '')}.bin?auth=hal:p%3Aw%2Fd`) => {
    const r = await t.call('POST', '/tasks', { as, json: { source, account } });
    if (r.status !== 200) { t.note(`login: ${label}`, r.json); return; }
    const x = await t.until(label, async () => { const y = await t.task(r.json.id); return ['done', 'error'].includes(y.state) && y; });
    t.note(`login: ${label}`, { state: x.state, error: x.error });
  };
  await login('none given', 'admin', undefined);
  await login('given', 'admin', { mode: 'manual', user: 'hal', pass: 'p:w/d' });
  await login('given, by alice', 'alice', { mode: 'manual', user: 'hal', pass: 'p:w/d' });
  await login('given, wrong', 'admin', { mode: 'manual', user: 'hal', pass: 'x' });
  const acc = (await t.call('POST', '/accounts', { json: { kind: 'site', host: 'files.lan', username: 'hal', secret: 'p:w/d' } })).json.account.id;
  await login('of the site, by itself', 'admin', undefined);
  await login('of the site, not wanted', 'admin', { mode: 'none' });
  await login('of the site, chosen', 'admin', { mode: 'id', id: String(acc) });
  await login('of the site, one that is not there', 'admin', { mode: 'id', id: '999' });
  await login("of the site, another account's", 'alice', { mode: 'id', id: String(acc) });
  for (const via of ['webmcp', 'link', 'widget', 'x']) {
    const id = await t.add('admin', { source: `${F}/f/5/via-${via}.bin`, start: false }, { headers: { 'X-DC-Via': via } });
    t.note(`added via ${via}`, { caller: (await t.task(id)).caller });
  }
  // The widget sends its files in one request, with whether to start them
  const two = ['via-widget-1', 'via-widget-2'].map((name) => ['file', t.torrents.make({ name, files: [['a.bin', 20000]] }).bytes, `${name}.torrent`]);
  const up = await t.req('files from the widget', 'POST', '/tasks/torrent', { form: [...two, ['file', 'x', 'x.torrent'], ['start', '0']], headers: { 'X-DC-Via': 'widget', 'X-DC-Lang': 'TCH' } });
  t.note('files from the widget: their caller', await Promise.all(up.json.results.filter((x) => x.id).map(async (x) => { const y = await t.task(x.id); return [y.name, y.caller, y.state]; })));
  const tok = await t.add(await t.token('admin', { name: 'My <app>', scopes: ['tasks:add'] }), { source: `${F}/f/5/via-token.bin`, start: false }, { headers: { 'X-DC-Via': 'webmcp' } });
  t.note('added by a token', { caller: (await t.task(tok)).caller });

  // --- several at once
  const list = async () => Object.fromEntries((await t.call('GET', '/tasks')).json.tasks.filter((x) => /^bulk/.test(x.name)).map((x) => [x.name, x.state]).sort());
  await t.req('several: added', 'POST', '/tasks', { json: { source: `${F}/f/9/bulk1.bin`, sources: [`${F}/f/9/bulk2.bin`, `${F}/f/9/bulk1.bin`, 'x', `${F}/f/9/bulk3.bin?status=404`], start: false } });
  const ids = (await t.call('GET', '/tasks')).json.tasks.filter((x) => /^bulk/.test(x.name)).map((x) => x.id);
  const bulk = (label, json) => t.req(`several: ${label}`, 'POST', '/tasks/bulk', { json: { ids, ...json } });
  await bulk('start', { action: 'start' });
  await t.until('they end', async () => Object.values(await list()).every((s) => s === 'done' || s === 'error'));
  t.note('several: after that', await list());
  await bulk('retry, of which one failed', { action: 'retry' });
  await t.until('it fails again', async () => (await list())['bulk3.bin'] === 'error');
  await bulk('pause, of which none runs', { action: 'pause' });
  // One that failed can be paused, and is no longer failed
  const failed = t.norm.bind('failed', await t.add('admin', { source: `${F}/f/5/failed.bin?status=404` }));
  await t.state(failed, 'error');
  await t.req('failed: pause', 'POST', `/tasks/${failed}/pause`, { json: {} });
  await t.sleep(2500);
  t.note('failed: after it', await t.task(failed).then((x) => ({ state: x.state, user_paused: x.user_paused, error: x.error })));
  t.note('failed: its events', (await t.call('GET', '/events?limit=500')).json.events.filter((x) => x.task && x.task.name === 'failed.bin').map((x) => x.type));
  await t.call('DELETE', `/tasks/${failed}?delete_files=true`);
  const slow = [];
  for (const n of [1, 2]) slow.push(await t.add('admin', { source: `${F}/f/2000000/slow${n}.bin?hold=1000000` }));
  for (const id of slow) await t.state(id, 'downloading');
  const said = Date.now() / 1000;
  await bulk('pause for a time', { action: 'pause', ids: slow, minutes: 30 });
  for (const [i, id] of slow.entries()) { const x = await t.state(id, 'paused'); t.note(`several: paused ${i + 1}`, { user_paused: x.user_paused, until: Math.abs(x.wake_time - said - 1800) <= 2 }); }
  await bulk('resume', { action: 'resume', ids: slow });
  for (const [i, id] of slow.entries()) { const x = await t.state(id, 'downloading'); t.note(`several: resumed ${i + 1}`, { user_paused: x.user_paused, wake_time: x.wake_time }); }
  await bulk('remove completed', { action: 'remove', ids: 'all', completed: true });
  t.note('several: left', await list());
};
