// Back to 1.5.1 in the middle of everything, and forth again: what one build
// began the other ends, no file is lost, left behind or made twice. Once after
// an orderly stop and once after a crash. BEFORE names the 1.5.1 build.
'use strict';
const fs = require('fs');
const { staging, tree } = require('../lib/files');

const own = (what, ok, more) => { if (!ok) throw new Error(`${what}: ${JSON.stringify(more)}`); };
// The process of dcd's torrent engine
const engineOf = (daemon) => fs.readdirSync('/proc').filter((p) => /^\d+$/.test(p)).find((p) => {
  try { return /^(\S*\/)?dc-bt\0/.test(fs.readFileSync(`/proc/${p}/cmdline`, 'utf8')) && fs.readFileSync(`/proc/${p}/stat`, 'utf8').split(') ')[1].split(' ')[1] === String(daemon); } catch { return false; }
});

// 1.5.1 gives no torrent to a folder that is on another volume by now: the task
// fails, and this version gets on with it. Versions before 1.4 copied it there,
// file by file under the final names: what is left of a copy that was cut off is
// not taken for complete.
async function far(t, under, peer, announce) {
  const all = [];
  t.dcd.use(t.before);
  await t.dcd.stop(); await t.dcd.start();
  for (const name of ['Far', 'Far and cut off']) {
    const T = t.torrents.make({ name, files: [['a.bin', 300000], ['b.bin', 200000], ['sub/c.txt', 100]], piece: 16384, announce }), hash = T.infohash;
    all.push(T);
    await peer.seed(T, { up: 200000 });
    await t.addTorrent('admin', T.bytes);
    await t.until('it downloads', async () => (await t.task(hash)).done > 0);
    // As when somebody has moved a shared folder to another volume meanwhile
    await t.db((db) => db.prepare('UPDATE tasks SET move_dir = ? WHERE hash = ?').run(`${t.nas.V2}/Media`, hash));
    const x = await t.state(hash, 'error');
    own('it could not be moved', x.error.code === 'move' && x.done === x.size, x);
    await peer.remove(T);
    if (name === 'Far') continue;
    const away = `${t.nas.V2}/@DownloadCenterTemp/${hash}`;
    fs.mkdirSync(`${away}/${name}`, { recursive: true, mode: 0o700 });
    fs.writeFileSync(`${away}/${name}/a.bin`, Buffer.concat([T.parts[0].body.subarray(0, 100000), Buffer.alloc(200000)]));
    fs.writeFileSync(`${away}/${name}/b.bin`, T.parts[1].body.subarray(0, 70000));
  }
  await t.dcd.stop(); t.dcd.use(under); await t.dcd.start();
  for (const T of all) {
    const id = T.infohash;
    await t.call('POST', `/tasks/${id}/resume`, { json: {} });
    await t.until(async () => `all of it: ${JSON.stringify(await t.task(id))}`, async () => { const x = await t.task(id); return x.state === 'seeding' && x.done === x.size; }, 60000);
    const got = tree(`/share/Media/${T.name}`, T);
    own('it is whole', T.parts.every((p) => got[p.path] && got[p.path].right), got);
    own('nothing is left', !staging(t.nas.V1, T).length && staging(t.nas.V2, T).join() === '<hash>.seed', [staging(t.nas.V1, T), staging(t.nas.V2, T)]);
    await t.call('DELETE', `/tasks/${id}?delete_files=true`);
  }
}

// What 1.5.1 knows nothing of: a token that does not get at files, and
// removals the torrent engine had not heard of when the daemon was killed. One
// of the torrents is added again meanwhile: it stays, and the other one goes.
async function owed(t, under, peer, announce) {
  const token = await t.token('admin', { no_file_content: true });
  const asks = async () => (await t.call('GET', '/tasks', { as: token })).status;
  own('the token is taken', (await asks()) === 200);
  const make = async (name) => {
    const T = t.torrents.make({ name, files: [['a.bin', 300000], ['sub/b.bin', 200000]], piece: 16384, announce });
    await peer.seed(T, { up: 0 });
    return T;
  };
  const again = await make('Added again'), left = await make('Left');
  const seeds = async (T) => { await t.addTorrent('admin', T.bytes); await t.until('it seeds', async () => { const x = await t.task(T.infohash); return x && x.state === 'seeding' && x.done === 500000; }, 90000); };
  await seeds(again); await seeds(left);
  const engine = engineOf(t.dcd.proc.pid);
  own('its torrent engine was found', engine);
  process.kill(+engine, 'SIGSTOP');
  for (const T of [again, left]) { const r = await t.call('DELETE', `/tasks/${T.infohash}`); own('removed without the engine', r.status === 200, r.text); }
  await t.until('both are gone', async () => !(await t.call('GET', '/tasks?limit=200')).json.tasks.length);
  await t.dcd.kill();
  process.kill(+engine, 'SIGKILL');
  own('they are still there', staging(t.nas.V1, left).length);
  t.dcd.use(t.before); await t.dcd.start();
  own('1.5.1 does not take the token', (await asks()) === 401);
  await t.addTorrent('admin', again.bytes);
  await t.until('it seeds again', async () => (await t.task(again.infohash)).state === 'seeding', 90000);
  await t.dcd.stop(); t.dcd.use(under); await t.dcd.start();
  own('the token is taken again', (await asks()) === 200);
  await t.until('the other one is gone', async () => !staging(t.nas.V1, left).length, 60000);
  await t.sleep(3000);
  const x = await t.task(again.infohash);
  own('it still seeds', x.state === 'seeding' && x.done === 500000, x);
  const got = await peer.remove(again).then(() => peer.fetch(again));
  own('to others as well', got, got);
  await t.call('DELETE', `/tasks/${again.infohash}?delete_files=true`);
  await t.until('that one is gone', async () => !staging(t.nas.V1, again).length);
  own('what was delivered of the other one stays', fs.existsSync('/share/Download/Left/a.bin'));
}

exports.run = async (t) => {
  const under = t.dcd.bundle, announce = 'http://tracker.lan:8000/swarm/announce', D = '/share/Download';
  const now = async (id) => t.task(id), list = async () => (await t.call('GET', '/tasks?limit=200')).json.tasks;
  const temp = (T) => staging(t.nas.V1, T);
  await t.quiet({ http: { max_num: 6 }, bt: { max_num: 10 } });
  const peer = await t.peer();
  for (const how of ['stop', 'kill']) {
    const turn = async (bundle, between = () => {}) => { await t.dcd[how](); await between(); t.dcd.use(bundle); await t.dcd.start(); };
    const T = {}, id = {}, small = [['a.bin', 300000], ['sub/b.bin', 200000], ['sub/deep/c.txt', 100]], large = [['a.bin', 900000], ['sub/b.bin', 700000], ['sub/deep/c.txt', 100]];
    const add = async (name, files, up, more = {}) => {
      T[name] = t.torrents.make({ name: `${name} ${how}`, files, piece: 16384, announce });
      id[name] = t.norm.bind(`${name} ${how}`, T[name].infohash);
      await peer.seed(T[name], { up });
      await t.addTorrent('admin', T[name].bytes, more);
    };
    const at = (name) => `${D}/${T[name].name}`;
    const files = (label, names) => t.note(`${how}, ${label}`, Object.fromEntries(names.map((n) => [n, { delivered: tree(at(n), T[n]), staging: temp(T[n]) }])));
    const seeding = (what, ...names) => t.until(async () => `${how}, ${what}: ${JSON.stringify(await list())}`, async () => {
      for (const n of names) { const x = await now(id[n]), s = T[n].parts.reduce((a, p) => a + p.body.length, 0); if (x.state !== 'seeding' || x.done !== s) return false; }
      return true;
    }, 90000);

    // The build under test begins
    await add('kept', small, 0); await add('dropped', small, 0); await add('gone', small, 0); await add('back', small, 0);
    await add('chosen', small, 0, { files: '0' });
    await add('half', large, 120000); await add('rests', large, 120000);
    const url = (n, size, hold) => t.add('admin', { source: `http://files.lan/f/${size}/${n}?hold=${hold}` });
    // The control file of the second has no room for its name
    const long = `${'n'.repeat(243)}.bin`;
    id.url = t.norm.bind(`url ${how}`, await url(`url-${how}.bin`, 4000000, 2500000));
    id.long = t.norm.bind(`long ${how}`, await url(long, 3000000, 1500000));
    await seeding('the first', 'kept', 'dropped', 'gone', 'back');
    await t.until('the one that was chosen', async () => (await now(id.chosen)).state === 'seeding', 60000);
    await t.call('DELETE', `/tasks/${id.gone}`);
    await t.until('the rest has begun', async () => { for (const [n, least] of [['half', 400000], ['rests', 400000], ['url', 2097152], ['long', 1048576]]) if ((await now(id[n])).done < least) return false; return true; }, 60000);
    await t.call('POST', `/tasks/${id.rests}/pause`);
    await t.until('one rests', async () => (await now(id.rests)).state === 'paused');
    files('delivered at first', ['kept', 'chosen', 'gone']);

    // 1.5.1 goes on
    const had = Object.fromEntries((await list()).map((x) => [x.id, x.done]));
    await turn(t.before, () => t.world('PUT', 'open', ''));
    await t.until(async () => `${how}: it goes on: ${JSON.stringify([had, await list()])}`, async () => (await list()).every((x) => how === 'kill' || x.id === id.long || x.done >= had[x.id]), 60000);
    await t.call('DELETE', `/tasks/${id.dropped}?delete_files=true`);
    await t.call('PATCH', `/tasks/${id.chosen}`, { json: { files: [0, 1, 2] } });
    await t.call('POST', `/tasks/${id.rests}/resume`);
    await t.addTorrent('admin', T.gone.bytes);
    for (const n of ['chosen', 'half', 'rests']) await t.call('POST', `/tasks/${id[n]}/find-peers`, { json: {} });
    for (const n of ['url', 'long']) await t.state(id[n], 'done');
    await seeding('all of it', 'kept', 'gone', 'back', 'chosen', 'half', 'rests');
    await t.until('its last file', async () => fs.existsSync(`${at('chosen')}/sub/deep/c.txt`));
    files('1.5.1 has gone on', ['kept', 'dropped', 'gone', 'back', 'chosen', 'half', 'rests']);
    const right = (n, size) => fs.readFileSync(`${D}/${n}`).equals(t.torrents.data(n, size));
    t.note(`${how}, links`, { url: right(`url-${how}.bin`, 4000000), long: right(long, 3000000) });
    await t.call('DELETE', `/tasks/${id.back}`);
    await add('later', small, 0);
    await seeding('a new one', 'later');

    // And forth again
    await turn(under);
    await t.addTorrent('admin', T.back.bytes);
    const all = ['kept', 'gone', 'back', 'chosen', 'half', 'rests', 'later'];
    await seeding('all of it again', ...all);
    files('back again', all);
    await t.req(`${how}, tasks`, 'GET', '/tasks', { pick: (j) => j.tasks.map((x) => [x.name, x.state, x.location, x.error]).sort() });
    for (const n of ['kept', 'half', 'chosen']) { await peer.remove(T[n]); t.note(`${how}, ${n}: seeded to somebody`, await peer.fetch(T[n])); }
    for (const x of await list()) await t.call('DELETE', `/tasks/${x.id}?delete_files=true`);
    await t.until('everything is gone', async () => !(await list()).length && all.every((n) => !temp(T[n]).length));
    t.note(`${how}, left`, { delivered: fs.readdirSync(D).sort(), staging: fs.readdirSync(`${t.nas.V1}/@DownloadCenterTemp`).sort() });
    for (const n of Object.keys(T)) await peer.remove(T[n]).catch(() => {});
    await t.world('PUT', 'close', '');
  }
  if (under !== t.before) { await owed(t, under, peer, announce); await far(t, under, peer, announce); }
  t.note('the log says nothing of a panic', !/panicked|panic:/.test(t.dcd.log()));
};
