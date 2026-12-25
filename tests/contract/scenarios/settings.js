// How PUT /settings joins what is sent with what is there: objects by field,
// arrays by index. Every answer is written down as what it changed.
'use strict';
const fs = require('fs');
exports.bt = false;

// flat turns the settings into path -> value; changes is what differs
const flat = (v, at = '', out = {}) => {
  if (v && typeof v === 'object' && Object.keys(v).length) for (const k of Object.keys(v)) flat(v[k], at ? `${at}.${k}` : k, out);
  else out[at] = v;
  return out;
};
const changes = (a, b) => {
  const was = flat(a), now = flat(b), out = {};
  for (const k of new Set([...Object.keys(was), ...Object.keys(now)])) if (JSON.stringify(was[k]) !== JSON.stringify(now[k])) out[k] = k in now ? now[k] : '(gone)';
  return out;
};

exports.prepare = async (t) => { t.nas.addShare('Archive', { readOnly: true }); };
exports.run = async (t) => {
  let now = (await t.call('GET', '/settings')).json.settings;
  const put = async (label, json, o = {}) => {
    const was = now;
    const r = await t.req(label, 'PUT', '/settings', { json, ...o, pick: (j) => (j.error ? j : { changed: changes(was, j.settings) }) });
    const after = (await t.call('GET', '/settings')).json.settings;
    if (r.json.settings && JSON.stringify(after) !== JSON.stringify(r.json.settings)) throw new Error(`${label}: GET answers something else than PUT`);
    if (!r.json.settings && Object.keys(changes(was, after)).length) t.note(`${label}: changed all the same`, changes(was, after));
    now = after;
  };

  // Objects
  await put('one field', { http: { max_down: 1000 } });
  await put('fields of two objects', { http: { max_up: 2000 }, ftp: { max_num: 7 }, history_days: 30 });
  await put('null for an object', { http: null, ftp: { max_num: null }, history_days: null });
  await put('other letter case', { HTTP: { Max_Down: 3 }, History_Days: 31 });
  await put('both cases', { http: { max_down: 4 }, HTTP: { max_down: 5 } });
  await put('unknown fields', { http: { x: 1 }, x: { y: 1 } });
  await put('a key twice', undefined, { body: '{"http":{"max_down":6},"http":{"max_up":7}}' });
  // The wrapper of what GET answers
  await put('wrapped', { settings: { http: { max_down: 8 } } });
  await put('wrapped, and fields beside it', { settings: { http: { max_down: 9 } }, http: { max_down: 10 }, ftp: { max_num: 8 } });
  await put('wrapper of another type', { settings: 5, ftp: { max_num: 9 } });
  await put('null in the wrapper', { settings: null, ftp: { max_num: 10 } });
  await put('all of what GET answered', now);

  // Values out of range are put right, not refused
  for (const [l, j] of Object.entries({
    'places: none': { http: { max_num: 0 }, ftp: { max_num: -1 }, bt: { max_num: 0 } },
    'places: too many': { http: { max_num: 51 }, ftp: { max_num: 1000 }, bt: { max_num: 50 } },
    'limits below zero': { http: { max_down: -1, max_up: -1 } },
    'auto_remove unknown': { auto_remove: 'never' }, 'auto_remove seeded': { auto_remove: 'seeded' }, 'auto_remove nothing': { auto_remove: '' },
    'history: none': { history_days: 0 }, 'disk below zero': { disk_low_mb: -5 }, 'disk': { disk_low_mb: 2048 },
    'ports turned round': { torrent: { lt_port_from: 27405, lt_port_to: 27401 } }, 'port 0': { torrent: { lt_port_from: 0 } }, 'port too high': { torrent: { lt_port_from: 65536 } }, 'last port too high': { torrent: { lt_port_from: 27401, lt_port_to: 99999 } },
    'seeding places': { torrent: { max_seeding: 51 } }, 'seeding places below zero': { torrent: { max_seeding: -1 } },
    'hours and days': { torrent: { no_sharing_hours: 0, likely_dead_days: 31, stall_minutes: 0 } }, 'hours and days, the other way': { torrent: { no_sharing_hours: 169, likely_dead_days: 0 } },
    'client names': { torrent: { peer_id: 'ABC', peer_version: ' 1\t2 ', peer_agent: `Agent\n${'x'.repeat(80)}` } }, 'two letters': { torrent: { peer_id: 'AB' } },
    'address with the page': { external_url: ' https://nas.example.com:8081/DownloadCenter/ ' }, 'address with the page, in small letters': { external_url: 'https://nas.example.com/downloadcenter' }, 'address of something else': { external_url: 'ftp://x' }, 'no address': { external_url: '' },
    'a fraction': { http: { max_num: 2.5 } }, 'a number as text': { http: { max_num: '2' } }, 'an object as text': { http: 'x' }, 'too big a number': { http: { max_down: 1e30 } },
  })) await put(l, j);

  // Arrays: element by element, onto what is there
  const px = (id, more) => ({ id, name: `Name ${id}`, type: 'http', host: `${id}.lan`, port: 3128, user: `u-${id}`, remote_dns: true, sites: `${id}.example.com`, no_proxy: 'x.lan', for_users: true, ...more });
  await put('three profiles', { proxy: { profiles: [px('a'), px('b', { type: 'socks5', port: 1080 }), px('c')], url_default: 'a', bt: 'b', notify_profile: 'c' }, proxy_passwords: { a: 'pa', b: 'pb', nobody: 'x' } });
  await put('the second of them', { proxy: { profiles: [{}, { name: 'Second' }, {}] } });
  await put('a password left as it is', { proxy_passwords: { a: '' } });
  await put('passwords in the wrapper', { settings: { proxy_passwords: { c: 'pc' } } });
  await put('passwords of a wrong type', { proxy_passwords: ['x'], http: { max_num: 4 } });
  await put('has_password is not for writing', { proxy: { profiles: [{ has_password: false }, {}, {}] } });
  await put('a list one shorter', { proxy: { profiles: [{}, {}] } });
  await put('a list one longer', { proxy: { profiles: [{}, {}, { id: 'd' }] } });
  await put('the second taken out', { proxy: { profiles: [{ id: 'a' }, { id: 'd', name: 'D' }] } });
  await put('back without its password', { proxy: { profiles: [{}, px('b')], bt: 'b' } });
  await put('no id, the same id, a long id', { proxy: { profiles: [{}, { id: '' }, px('a', { name: 'again' }), px('x'.repeat(33)), px('y'.repeat(32), { port: 0 }), px(' z\n', { type: 'socks5', port: 70000, name: '' }), px('w', { type: 'https' })] } });
  await put('defaults of missing profiles', { proxy: { url_default: 'nobody', bt: 'nobody', notify_profile: 'nobody' } });
  await put('null for the list', { proxy: { profiles: null } });
  const day = (c) => c.repeat(24);
  await put('seven days', { schedule: { enabled: true, days: ['0', '1', '2', '0', '1', '2', '1'].map(day) } });
  await put('two days', { schedule: { days: [day('2'), day('2')] } });
  await put('nine days', { schedule: { days: Array(9).fill(day('1')) } });
  await put('days that are none', { schedule: { days: [day('0'), 'x', day('3'), '', null, day('0'), day('0')] } });
  await put('a day of a wrong type', { schedule: { days: [1] } });
  await put('schedule off', { schedule: { enabled: false } });
  // The mode is that of this weekday and hour
  await t.req('schedule events', 'GET', '/events', { pick: (j) => j.events.filter((e) => e.type === 'schedule.changed').map((e) => ({ ...e.data, mode: ['full', 'limited', 'off'].includes(e.data.mode) })) });

  // Folders, and the order they are looked at
  await put('folders', { temp_dir: 'Media', move_dir: 'Download' });
  await put('a folder given with slashes', { temp_dir: '/Media/', move_dir: '' });
  await put('a folder by its path', { temp_dir: '/share/Public' });
  await put('no folder', { temp_dir: '' });
  await put('a folder that is not there', { temp_dir: 'Media/none', http: { max_num: 11 } });
  await put('a read-only folder', { temp_dir: 'Archive' });
  await put('a read-only folder to move to', { move_dir: 'Archive' });
  await put('the homes to move to', { move_dir: 'homes' });
  await put('a folder that is not there, to move to', { move_dir: 'Nowhere' });
  await put('both', { temp_dir: 'Nowhere', move_dir: 'Archive' });
  await put('to move out of the shares', { move_dir: '../etc' });

  // Bodies that are none
  for (const [l, body] of Object.entries({ empty: '', 'an array': '[]', 'not JSON': '{x', 'text behind it': '{} x', 'null': 'null', 'over 1 MiB': `{"x":"${'x'.repeat(1 << 20)}"}` })) await put(`body: ${l}`, undefined, { body });

  // What does not take part
  await put('fields only the answer has', { v4_takeover: true, torrent: { engine: 'x' } });
  await put('by a token', { http: { max_num: 12 } }, { as: await t.token('admin', { scopes: ['settings:write'] }) });
  await t.req('by a regular user', 'PUT', '/settings', { as: 'alice', json: {} });
  // A token that is limited to a folder
  await put('before a narrow token', { temp_dir: 'Download', move_dir: '' });
  const narrow = { as: await t.token('admin', { scopes: ['settings:write'], folders: ['Media'] }) };
  await put('a narrow token: something else', { http: { max_num: 13 } }, narrow);
  await put('a narrow token: its folder', { move_dir: 'Media' }, narrow);
  await put('a narrow token: the folder that is set', { temp_dir: 'Download', move_dir: 'Media' }, narrow);
  await put('a narrow token: another folder', { temp_dir: 'Public' }, narrow);
  await put('after a narrow token', { temp_dir: 'Media', move_dir: '' });
  await t.dcd.stop(); await t.dcd.start();
  t.note('after a restart: changed', changes(now, (await t.call('GET', '/settings')).json.settings));
  t.note('the file of secrets is closed', (fs.statSync(`${t.dcd.data}/dc.db`).mode & 0o777).toString(8));
  await t.req('make a folder in a read-only one', 'POST', '/folders', { json: { path: 'Archive', name: 'x' } });
  await t.req('add into a read-only folder', 'POST', '/tasks', { json: { source: 'http://files.lan/f/10/x.bin', folder: 'Archive' } });
  await t.req('add and move to a read-only folder', 'POST', '/tasks', { json: { source: 'http://files.lan/f/10/x.bin', move_to: 'Archive' } });
};
