// Looking into files, complete ones and the part that is there already: what
// players and the preview window ask for. A URL task counts pieces of 1 MiB.
'use strict';
const fs = require('fs');
const { zip, tar } = require('../lib/archives');
exports.run = async (t) => {
  // Places for the downloads that are held in the middle
  await t.quiet({ http: { max_num: 10 } });
  const S = 'http://files.lan/s', MiB = 1 << 20;
  // Several parts come with a separator the server makes up
  const parts = (x) => { const b = (/boundary=(\S+)/.exec(x.headers['content-type'] || '') || [])[1]; if (b) { x.headers['content-type'] = x.headers['content-type'].replace(b, '<boundary>'); x.raw = Buffer.from(x.raw.toString('latin1').split(b).join('<boundary>'), 'latin1'); } };
  const look = (label, p, headers = {}, o = {}) => t.req(label, o.method || 'GET', p, { headers, length: !headers.Range || !headers.Range.includes(','), before: parts, ...o });
  const whole = async (name, body, opt = {}) => {
    await t.serve(name, body);
    const id = t.norm.bind(name, await t.add('admin', { source: `${S}/${encodeURIComponent(name)}`, ...opt }));
    await t.state(id, 'done');
    return id;
  };

  // A film of which the first 1.2 MiB are there
  const film = Buffer.concat([Buffer.from('0123456789'), t.torrents.data('film', 3 * MiB)]);
  await t.serve('film.mp4', film);
  const a = t.norm.bind('film', await t.add('admin', { source: `${S}/film.mp4?hold=${1.2 * MiB}`, name: '電影 "one" 100%;.mp4' }));
  await t.until('the first piece', async () => { const f = (await t.call('GET', `/tasks/${a}/preview-info`)).json.files[0]; return f.contiguous === MiB && f.downloaded >= 1.2 * MiB - 65536; });
  await t.req('partly: info', 'GET', `/tasks/${a}/preview-info`, { loose: ['downloaded'] });
  await look('partly: whole', `/tasks/${a}/preview?file=0`);
  t.note('partly: is the beginning', film.subarray(0, MiB).equals((await t.call('GET', `/tasks/${a}/preview`)).raw));
  await look('partly: HEAD', `/tasks/${a}/preview?file=0`, {}, { method: 'HEAD' });
  await look('partly: first bytes', `/tasks/${a}/preview?file=0`, { Range: 'bytes=0-9' }, { about: (x) => x });
  await look('partly: over its end', `/tasks/${a}/preview?file=0`, { Range: `bytes=${MiB - 10}-${MiB + 10}` });
  await look('partly: open end', `/tasks/${a}/preview?file=0`, { Range: `bytes=${MiB - 20}-` });
  await look('partly: suffix', `/tasks/${a}/preview?file=0`, { Range: 'bytes=-5' });
  await look('partly: what is not there', `/tasks/${a}/preview?file=0`, { Range: `bytes=${MiB}-` });
  await look('partly: download', `/tasks/${a}/preview?file=0&download=1`);
  await look('partly: another file', `/tasks/${a}/preview?file=1`);
  await look('partly: file x', `/tasks/${a}/preview?file=x`, { Range: 'bytes=0-0' });
  await t.req('partly: archive', 'GET', `/tasks/${a}/archive?file=0`);
  await t.req('partly: by alice', 'GET', `/tasks/${a}/preview?file=0`, { as: 'alice' });
  await t.req('partly: by a token', 'GET', `/tasks/${a}/preview?file=0`, { as: await t.token('admin', {}), headers: { Range: 'bytes=0-1' } });

  // Several ranges, and conditions that never hold: there is no date and no tag
  const T = 'line one\nline two\nline three\n';
  const b = await whole('notes.txt', T);
  const P = `/tasks/${b}/preview?file=0`;
  await look('text', P, {}, { length: true });
  await look('text: two ranges', P, { Range: 'bytes=0-3,9-12' }, { about: (x) => x });
  await look('text: three with one outside', P, { Range: 'bytes=0-0,100-,-2' }, { about: (x) => x });
  await look('text: overlapping', P, { Range: 'bytes=0-10,5-15' }, { about: (x) => x });
  await look('text: more than the file', P, { Range: `bytes=${Array(8).fill('0-').join(',')}` });
  await look('text: none inside', P, { Range: 'bytes=100-,200-300' });
  await look('text: spaces', P, { Range: 'bytes= 0-3 , 9-12 ' }, { about: (x) => x });
  await look('text: empty range', P, { Range: 'bytes=' });
  await look('text: other unit', P, { Range: 'lines=1-2' });
  for (const [l, h] of Object.entries({ 'If-Range tag': { 'If-Range': '"x"' }, 'If-Range date': { 'If-Range': 'Thu, 01 Jan 2026 00:00:00 GMT' }, 'If-None-Match *': { 'If-None-Match': '*' }, 'If-None-Match': { 'If-None-Match': '"x"' }, 'If-Match': { 'If-Match': '"x"' }, 'If-Match *': { 'If-Match': '*' },
    'If-Modified-Since': { 'If-Modified-Since': 'Thu, 01 Jan 2099 00:00:00 GMT' }, 'If-Unmodified-Since': { 'If-Unmodified-Since': 'Thu, 01 Jan 1998 00:00:00 GMT' } })) await look(`text: ${l}`, P, { Range: 'bytes=0-3', ...h });

  // What a file is and how it is sent, by its ending
  const names = 'mp4 M4V webm ogv mov mp3 m4a aac ogg oga opus flac wav png jpg JPEG gif webp avif txt nfo md srt vtt log sfv json csv html htm svg xml js pdf zip cbz tar rar 7z gz xz bz2 iso img dmg mkv avi wmv flv ts m2ts exe torrent'.split(' ');
  const kinds = t.torrents.make({ name: 'Kinds', files: [...names.map((n) => [`a.${n}`, 40]), ['none', 40], ['b.mp4.dsdownload', 40], ['.hidden', 40], ['ends.', 40]] });
  fs.mkdirSync('/share/Media/Kinds');
  for (const p of kinds.parts) fs.writeFileSync(`/share/Media/Kinds/${p.path}`, p.body);
  await t.addTorrent('admin', kinds.bytes, { folder: 'Media' });
  const k = t.norm.bind('kinds', kinds.infohash);
  await t.state(k, 'seeding');
  await t.req('kinds: info', 'GET', `/tasks/${k}/preview-info`, { pick: (j) => ({ ...j, files: j.files.map((f) => [f.path, f.type, f.playable]) }) });
  const sent = {};
  for (let i = 0; i < kinds.parts.length; i++) { const r = await t.call('GET', `/tasks/${k}/preview?file=${i}`); sent[kinds.parts[i].path] = [r.status, r.headers['content-type'], r.headers['content-disposition']]; }
  t.note('kinds: sent as', sent);
  const lists = {};
  for (let i = 0; i < kinds.parts.length; i++) { const r = await t.call('GET', `/tasks/${k}/archive?file=${i}`); lists[kinds.parts[i].path] = r.status === 200 ? r.json : [r.status, r.json.error.code]; }
  t.note('kinds: as archives', lists);

  // Archives: complete, and listed as far as they are there
  const Z = [['readme.txt', 'hello'], ['folder/', ''], ['folder/big.bin', t.torrents.data('big', 1.5 * MiB)], ['last.txt', 'bye']];
  await t.req('zip', 'GET', `/tasks/${await whole('all.zip', zip(Z))}/archive?file=0`);
  await t.serve('part.zip', zip(Z));
  const z = t.norm.bind('part.zip', await t.add('admin', { source: `${S}/part.zip?hold=${1.2 * MiB}` }));
  await t.until('the first piece', async () => (await t.call('GET', `/tasks/${z}/preview-info`)).json.files[0].contiguous === MiB);
  await t.req('zip: partly there', 'GET', `/tasks/${z}/archive?file=0`);
  await t.serve('part.tar', tar([['first.txt', 'one'], ['big.bin', t.torrents.data('big', 1.5 * MiB)], ['last.txt', 'bye']]));
  const y = t.norm.bind('part.tar', await t.add('admin', { source: `${S}/part.tar?hold=${1.2 * MiB}` }));
  await t.until('the first piece', async () => (await t.call('GET', `/tasks/${y}/preview-info`)).json.files[0].contiguous === MiB);
  await t.req('tar: partly there', 'GET', `/tasks/${y}/archive`);
  const long = `${'long folder name/'.repeat(8)}file.txt`;
  await t.req('tar', 'GET', `/tasks/${await whole('all.tar', tar([['a.txt', 'one'], ['dir/', '', '5'], [long, 'two'], [`pax ${long}`, 'three', 'pax'], ['link', '', '2'], ['中文.txt', 'four']]))}/archive`);
  await t.req('zip: names', 'GET', `/tasks/${await whole('names.zip', zip([[Buffer.from([0x81, 0x40, 0x2e, 0x74, 0x78, 0x74]), 'x'], ['a<b>&"\n.txt', 'x'], ['../../up', 'x'], ['中文.txt', 'x'], ['', 'x']]))}/archive`, { raw: true });
  // Sizes that follow the data: the list ends after the first of them
  await t.req('zip: sizes after the data', 'GET', `/tasks/${await whole('streamed.cbz', zip([['1.png', 'one', { stream: true }], ['2.png', 'two', { stream: true }]]))}/archive`);
  await t.req('zip: not one', 'GET', `/tasks/${await whole('fake.zip', 'not a zip file, but as long as a header')}/archive`);
  await t.req('zip: empty file', 'GET', `/tasks/${await whole('empty.zip', '')}/archive`);
  await t.req('zip: 5001 entries', 'GET', `/tasks/${await whole('many.zip', zip(Array.from({ length: 5001 }, (_, i) => [`${i}`, ''])))}/archive`, { pick: (j) => ({ ...j, entries: { count: j.entries.length, last: j.entries[j.entries.length - 1] } }) });
  await t.req('empty file: preview', 'GET', `/tasks/${(await t.call('GET', '/tasks?q=empty.zip')).json.tasks[0].id}/preview`);

  // Not even a piece, and files that are not what they were
  await t.serve('small.txt', 'x'.repeat(5000));
  const n = t.norm.bind('small.txt', await t.add('admin', { source: `${S}/small.txt?hold=2000` }));
  await t.until('some of it', async () => (await t.task(n)).done >= 2000);
  await t.req('not ready', 'GET', `/tasks/${n}/preview?file=0`);
  await t.req('not ready: archive', 'GET', `/tasks/${n}/archive`);
  fs.rmSync('/share/Download/notes.txt');
  await t.req('gone', 'GET', P);
  fs.symlinkSync('/etc/passwd', '/share/Download/notes.txt');
  await t.req('a link in its place', 'GET', P);
  fs.rmSync('/share/Download/notes.txt'); fs.mkdirSync('/share/Download/notes.txt');
  await t.req('a folder in its place', 'GET', P);
  fs.rmdirSync('/share/Download/notes.txt'); fs.writeFileSync('/share/Download/notes.txt', 'short');
  await t.req('a shorter file in its place', 'GET', P, { length: true });
  // Another account's file under the name of a regular user's download
  const h = t.norm.bind("alice's", await t.add('alice', { source: `${S}/notes.txt?hers` }));
  await t.state(h, 'done');
  const place = '/share/homes/alice/Download/notes.txt';
  fs.rmSync(place); fs.writeFileSync(place, 'the secret of bob', { mode: 0o600 }); fs.chownSync(place, 1003, 100);
  await t.req("bob's file in its place", 'GET', `/tasks/${h}/preview?file=0`, { as: 'alice', about: (x) => x });
  fs.linkSync(place, '/share/Public/its other name');
  await t.req("bob's file with two names in its place", 'GET', `/tasks/${h}/preview?file=0`, { as: 'alice', about: (x) => x });
};
