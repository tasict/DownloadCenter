// A URL task from adding to removing, with everything a client can ask.
'use strict';
const fs = require('fs');
exports.bt = false;
exports.run = async (t) => {
  const F = 'http://files.lan';
  await t.quiet();
  // Paused first: nothing moves while the shapes are looked at
  let r = await t.req('add', 'POST', '/tasks', { json: { source: `${F}/f/300000/movie%20one.mp4`, start: false } });
  const id = t.norm.bind('movie', r.json.id);
  await t.req('add again', 'POST', '/tasks', { json: { source: `${F}/f/300000/movie%20one.mp4` } });
  await t.req('detail', 'GET', `/tasks/${id}`);
  await t.req('list', 'GET', '/tasks', { raw: true });
  for (const p of ['files', 'peers', 'folder', 'log', 'torrent', 'preview-info', 'preview', 'preview?file=0', 'preview?file=9', 'archive?file=0']) await t.req(p, 'GET', `/tasks/${id}/${p}`);
  await t.req('find-peers', 'POST', `/tasks/${id}/find-peers`, { json: {} });
  await t.req('trackers', 'POST', `/tasks/${id}/trackers`, { json: { trackers: ['http://tracker.lan/announce'] } });
  await t.req('resume', 'POST', `/tasks/${id}/resume`, { pick: (j) => ({ ok: j.ok, keys: Object.keys(j.task) }) });
  await t.state(id, 'done');
  // Over within a second: whether it was ever seen running is chance
  const quick = { loose: ['started_at', 'active_secs'] };
  await t.req('done detail', 'GET', `/tasks/${id}`, quick);
  await t.req('done files', 'GET', `/tasks/${id}/files`);
  await t.req('done folder', 'GET', `/tasks/${id}/folder`);
  await t.req('done log', 'GET', `/tasks/${id}/log`);
  await t.req('done preview-info', 'GET', `/tasks/${id}/preview-info`);
  const st = fs.statSync('/share/Download/movie one.mp4');
  t.note('the file', { uid: st.uid, gid: st.gid, mode: (st.mode & 0o7777).toString(8), size: st.size });
  // Ranges, as players ask for them
  const P = `/tasks/${id}/preview?file=0`;
  for (const [l, h] of [['whole', {}], ['first bytes', { Range: 'bytes=0-99' }], ['open end', { Range: 'bytes=299990-' }], ['suffix', { Range: 'bytes=-10' }], ['past the end', { Range: 'bytes=300000-' }],
    ['garbage', { Range: 'bytes=x' }], ['if-range', { Range: 'bytes=0-1', 'If-Range': '"x"' }], ['reversed', { Range: 'bytes=9-1' }]]) {
    await t.req(`preview ${l}`, 'GET', P, { headers: h, length: true, bytes: true });
  }
  await t.req('preview HEAD', 'HEAD', P, { length: true });
  await t.req('preview download', 'GET', `${P}&download=1`, { length: true });
  for (const a of ['pause', 'resume', 'retry']) await t.req(`${a} when done`, 'POST', `/tasks/${id}/${a}`, quick);

  // Adding: every way to say it
  const add = (label, json, o = {}) => t.req(`add ${label}`, 'POST', '/tasks', { json, ...o });
  await add('several', { sources: [`${F}/f/10/a.bin`, 'nonsense', `${F}/f/300000/movie%20one.mp4`, 'gopher://x/y', 'magnet:?xt=urn:btih:zz'], start: false });
  await add('source before sources', { source: `${F}/f/11/s.bin`, sources: [`${F}/f/12/t.bin`], start: false });
  await add('nothing', {});
  await add('empty list', { sources: [] });
  await add('501', { sources: Array(501).fill('x') });
  await add('with options', { source: `${F}/f/20/named.bin`, start: false, name: 'a/b .txt', folder: 'Download', move_to: 'Media', auto_remove: 'completed', skip_cert_check: true, proxy: 'none' });
  await add('folder with a slash', { source: `${F}/f/21/x.bin`, start: false, folder: '/Media', move_to: '' });
  await add('missing folder', { source: `${F}/f/22/x.bin`, folder: 'Download/none' });
  await add('folder outside', { source: `${F}/f/23/x.bin`, folder: '../etc' });
  await add('unknown proxy', { source: `${F}/f/24/x.bin`, proxy: 'px_none' });
  await add('wrapped link', { source: 'thunder://' + Buffer.from(`AA${F}/f/25/thunder.binZZ`).toString('base64'), start: false });
  await add('ftp', { source: 'ftp://ftp:secret@files.lan/30000/ftp.bin', start: false });
  await add('sftp', { source: 'sftp://user:pw@files.lan/x.bin', start: false });
  await add('file', { source: 'file:///etc/passwd' });
  await add('no scheme', { source: 'files.lan/x' });
  await add('credentials', { source: 'http://user:p%40ss@files.lan/f/26/secret.bin', start: false });
  await add('headers', { source: `${F}/f/27/headers.bin`, start: false, headers: ['X-Test: 1'] });
  // An engine takes what was added a moment later
  await t.until('the engine to take them all', async () => (await t.call('GET', '/tasks')).json.tasks.every((x) => x.engine));
  await t.req('list after adding', 'GET', '/tasks', quick);

  // Downloads that end differently
  await t.world('GET', 'requests');
  const ends = { 'not found': '/f/10/gone.bin?status=404', forbidden: '/f/10/no.bin?status=403', redirect: '/r/302?to=http%3A%2F%2Ffiles.lan%2Ff%2F40%2Fmoved.bin', disposition: '/f/41/x?disp=named%20by%20server.zip', 'no ranges': '/f/200000/plain.bin?norange=1', empty: '/f/0/empty.bin' };
  const ids = {};
  for (const [l, p] of Object.entries(ends)) ids[l] = t.norm.bind(l, (await t.call('POST', '/tasks', { json: { source: F + p } })).json.id);
  const tls = { 'good certificate': 'files.example.com', 'incomplete chain': 'chain.example.com', 'self-signed': 'selfsigned.example.com', expired: 'expired.example.com', 'other name': 'other.example.com' };
  for (const [l, h] of Object.entries(tls)) ids[l] = t.norm.bind(l, (await t.call('POST', '/tasks', { json: { source: `https://${h}/f/50/${h.split('.')[0]}.bin` } })).json.id);
  ids['skipped check'] = (await t.call('POST', '/tasks', { json: { source: 'https://selfsigned.example.com/f/51/skipped.bin', skip_cert_check: true } })).json.id;
  for (const [l, i] of Object.entries(ids)) {
    const x = await t.state(i, 'done', 'error');
    t.note(`end: ${l}`, { state: x.state, error: x.error, name: x.name, size: x.size, done: x.done, progress: x.progress, location: x.location });
  }
  for (const lang of ['TCH', 'GER', 'xx']) await t.req(`certificate error in ${lang}`, 'GET', `/tasks/${ids['self-signed']}`, { headers: { 'X-DC-Lang': lang }, pick: (j) => ({ error: j.task.error, log: j.log.map((x) => x.msg) }) });
  const asked = (await t.world('GET', 'requests')).filter((x) => /moved|disp=|status=404/.test(x.url));
  t.note('what the servers were asked', asked.map((x) => ({ host: x.host, method: x.method, url: x.url, headers: x.headers })).sort((a, b) => (a.url < b.url ? -1 : 1)));

  // Changing
  const patch = (label, json, o = {}) => t.req(`patch ${label}`, 'PATCH', `/tasks/${id}`, { json, pick: (j) => (j.task ? { ...j, task: { max_download: j.task.max_download, position: j.task.position, proxy: j.task.proxy, auto_remove: j.task.auto_remove, skip_cert_check: j.task.skip_cert_check, sequential: j.task.sequential } } : j), ...o });
  for (const [l, j] of Object.entries({ nothing: {}, limits: { max_download: 1000 }, 'both limits': { max_download: 5, max_upload: 6 }, top: { position: 'top' }, number: { position: 3.7 }, 'number as text': { position: '3' }, both: { position: { before: id, after: id } },
    'upper case anchor': { position: { Before: id } }, 'unknown anchor': { position: { before: 'f'.repeat(40) } }, sequential: { sequential: true }, 'auto_remove': { auto_remove: 'seeded' }, 'bad auto_remove': { auto_remove: 'x' }, proxy: { proxy: 'none' }, 'bad proxy': { proxy: 'px_none' }, certificate: { skip_cert_check: true }, files: { files: [0] } })) await patch(l, j);

  // A name of 250 letters: what is shown while it downloads and after
  const long = `${'n'.repeat(246)}.bin`, l = t.norm.bind('long name', await t.add('admin', { source: `http://files.lan/f/5000/${long}?hold=2000` }));
  await t.until('its first bytes', async () => (await t.task(l)).done >= 2000);
  await t.req('long name: while it downloads', 'GET', `/tasks/${l}`, { pick: (j) => ({ name: j.task.name, state: j.task.state, location: j.task.location, in_temp: j.task.in_temp }) });
  await t.req('long name: its folder', 'GET', `/tasks/${l}/folder`);
  await t.world('PUT', 'open', ''); await t.world('GET', 'release');
  await t.state(l, 'done');
  await t.req('long name: after', 'GET', `/tasks/${l}`, { pick: (j) => ({ name: j.task.name, location: j.task.location, in_temp: j.task.in_temp }) });
  await t.call('DELETE', `/tasks/${l}?delete_files=true`);

  // An address with a space in it is asked for as it is
  const space = t.norm.bind('space', await t.add('admin', { source: 'http://files.lan/f/5/a b.bin' }));
  t.note('a space in the address', await t.state(space, 'done', 'error').then((x) => ({ name: x.name, state: x.state, error: x.error })));
  await t.nextSecond();
  await t.call('DELETE', `/tasks/${space}?delete_files=true`);
  await t.nextSecond();

  // Removing, and the history
  await t.req('remove', 'DELETE', `/tasks/${id}`);
  await t.req('remove again', 'DELETE', `/tasks/${id}`);
  await t.req('history', 'GET', '/history?limit=5', quick);
  await t.req('undo', 'POST', `/tasks/${id}/undo`, { json: {} });
  await t.req('undo again', 'POST', `/tasks/${id}/undo`, { json: {} });
  await t.req('remove with its data', 'DELETE', `/tasks/${id}?delete_files=true`);
  t.note('left in Download', fs.readdirSync('/share/Download').sort());
  t.note('staging', fs.readdirSync(`${t.nas.V1}/@DownloadCenterTemp`).length > 0);
};
