// Proxy servers: which profile a download goes through, who may choose, and
// what a proxy is asked for. The world's proxies write down every request.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  const F = 'http://files.lan', px = (id, more) => ({ id, name: id.toUpperCase(), type: 'http', host: t.LAN, port: 3128, user: '', remote_dns: false, sites: '', no_proxy: '', for_users: false, ...more });
  const profiles = [px('web', { user: 'hal', for_users: true, no_proxy: 'direct.example.com,10.77.0.2,.lan.example.com' }), px('sock', { type: 'socks5', port: 1080, user: 'sue' }), px('sockdns', { type: 'socks5', port: 1080, remote_dns: true }), px('site', { user: 'site', sites: 'www.example.com' }), px('dead', { port: 9 }), px('wrong', { user: 'wrong' }), px('deadsock', { type: 'socks5', port: 9 }), px('wrongsock', { type: 'socks5', port: 1080, user: 'wrong' })];
  const set = (proxy, more) => t.call('PUT', '/settings', { json: { proxy, ...more } }).then((r) => { if (r.status !== 200) throw new Error(r.text); });
  await t.quiet({ http: { max_num: 10 }, proxy: { profiles }, proxy_passwords: { web: 'p:w/d@', sock: 'sesame' } });
  // Each kind of request once: how many parts a file is taken in depends on the
  // moment, as does the port an FTP server answers a transfer on
  const asked = async () => [...new Set((await t.world('GET', 'requests')).filter((x) => x.proxy).map((x) => `${x.proxy} ${x.method} ${x.target.replace(/^(10\.77\.0\.2):\d{5}$/, '$1:<port>')} ${x.auth}`))];
  const ends = async (id) => { const x = await t.state(id, 'done', 'error'); return { state: x.state, error: x.error, proxy: x.proxy, proxy_name: x.proxy_name }; };
  // ?close: a connection kept for the next download would hide what it asks
  let n = 0;
  // One download, and what the proxies were asked for on the way
  const get = async (label, as, proxy, url) => {
    const r = await t.call('POST', '/tasks', { as, json: { source: `${(url || `${F}/f/2000/`)}p${++n}.bin${/^ftp/.test(url) ? '' : '?close'}`, proxy } });
    if (r.status !== 200) { t.note(label, { status: r.status, json: r.json }); return; }
    t.note(label, { ...await ends(r.json.id), asked: await asked() });
  };

  // An administrator chooses freely
  await get('nothing chosen, no default', 'admin', undefined);
  await get('http', 'admin', 'web');
  await get('http, https', 'admin', 'web', 'https://files.example.com/f/2000/');
  await get('http, a big file', 'admin', 'web', `${F}/f/9000000/`);
  await get('http, FTP', 'admin', 'web', 'ftp://ftp:secret@files.lan/2000/');
  await get('socks5', 'admin', 'sock');
  await get('socks5, https', 'admin', 'sock', 'https://files.example.com/f/2000/');
  await get('socks5, FTP', 'admin', 'sock', 'ftp://ftp:secret@files.lan/2000/');
  await get('socks5, names sent along', 'admin', 'sockdns');
  await get('socks5, the names of the world', 'admin', 'sockdns', 'http://nowhere.example.com/f/2000/');
  await get('a redirect', 'admin', 'web', `${F}/r/302?to=${encodeURIComponent('https://files.example.com/f/2000/')}`);
  await get('none', 'admin', 'none');
  await get('the profile of a site', 'admin', 'auto', 'http://www.example.com/f/2000/');
  await get('none for a site with a profile', 'admin', 'none', 'http://www.example.com/f/2000/');
  await get('one that is not there', 'admin', 'nobody');
  await get('refuses the connection', 'admin', 'dead');
  await get('refuses the name', 'admin', 'wrong');
  await get('refuses the name, https', 'admin', 'wrong', 'https://files.example.com/f/2000/');
  await get('socks5 refuses the connection', 'admin', 'deadsock');
  await get('socks5 refuses the name', 'admin', 'wrongsock');
  await get('host on the no-proxy list', 'admin', 'web', 'http://10.77.0.2/f/2000/');

  // A regular user: only what is meant for users
  await t.req('choices of admin', 'GET', '/proxies');
  await t.req('choices of alice', 'GET', '/proxies', { as: 'alice' });
  await get('alice: http', 'alice', 'web');
  await get('alice: not for users', 'alice', 'sock');
  await get('alice: the profile of a site', 'alice', 'auto', 'http://www.example.com/f/2000/');
  await get('alice: none', 'alice', 'none');
  await get('alice: to the NAS through a proxy', 'alice', 'web', 'http://nas.lan:8899/');
  await get('alice: to the NAS through a proxy, by a redirect', 'alice', 'web', `${F}/r/302?to=${encodeURIComponent('http://nas.lan:8899/')}`);
  await set({ require_for_users: true });
  await get('alice, a proxy required: none', 'alice', 'none');
  await get('alice, a proxy required: no default', 'alice', undefined);
  await get('alice, a proxy required: on the no-proxy list', 'alice', 'web', 'http://10.77.0.2/f/2000/');
  await get('alice, a proxy required: http', 'alice', 'web');
  await get('admin, a proxy required: none', 'admin', 'none');
  await t.req('choices of alice, a proxy required', 'GET', '/proxies', { as: 'alice' });
  await t.req('check by alice, a proxy required', 'POST', '/tasks/check', { as: 'alice', json: { sources: [`${F}/f/10/c.bin`] } });
  await t.req('page links by alice, a proxy required', 'POST', '/tasks/extract', { as: 'alice', json: { url: 'http://www.example.com/s/page.html' } });
  await t.req('page links by alice, a proxy required and none for the page', 'POST', '/tasks/extract', { as: 'alice', json: { url: 'http://files.lan/s/page.html' } });
  await set({ url_default: 'sock' });
  await get('alice, the default is not for users to choose', 'alice', undefined);
  await get('admin, the default', 'admin', undefined);
  await t.req('choices of alice, with a default', 'GET', '/proxies', { as: 'alice' });

  // Changing it while a download runs
  await set({ url_default: '', require_for_users: false });
  const id = t.norm.bind('held', await t.add('alice', { source: `${F}/f/3000000/held.bin?hold=2000000`, proxy: 'web' }));
  await t.until('most of it', async () => { const x = await t.task(id); return x.done >= 1048576 && x; });
  await t.world('GET', 'requests');
  const patch = (label, proxy, o = {}) => t.req(`change: ${label}`, 'PATCH', `/tasks/${id}`, { as: 'alice', json: { proxy }, pick: (j) => (j.error ? j : { ok: j.ok, proxy: j.task.proxy }), ...o });
  await patch('not for users', 'sock');
  await patch('not there', 'nobody');
  await patch('the same', 'web');
  t.note('change: the same asks nothing', await asked());
  await set({ require_for_users: true });
  await patch('none, a proxy required', 'none');
  await set({ require_for_users: false });
  await t.world('GET', 'open');
  await patch('none', 'none');
  t.note('changed: goes on without a proxy', { ...await ends(id), asked: await asked() });
  t.note('changed: the log', (await t.call('GET', `/tasks/${id}/log`)).json.log.map((l) => l.msg).reverse());
  // The profile goes away
  const gone = t.norm.bind('gone', await t.add('admin', { source: `${F}/f/2000/gone.bin`, proxy: 'web', start: false }));
  await set({ profiles: [{}] });
  await set({ profiles: [px('other')] });
  await t.req('a task whose profile is gone', 'GET', `/tasks/${gone}`, { pick: (j) => ({ proxy: j.task.proxy, proxy_name: j.task.proxy_name, proxy_error: j.task.proxy_error }) });
  await t.call('POST', '/tasks/bulk', { json: { action: 'start', ids: [gone] } });
  t.note('a task whose profile is gone: started', await ends(gone));

  // The test
  const test = (label, json, o = {}) => t.req(`test: ${label}`, 'POST', '/settings/proxy-test', { json, loose: ['ms'], ...o });
  await set({ profiles }); await t.call('PUT', '/settings', { json: { proxy_passwords: { web: 'p:w/d@', sock: 'sesame' } } });
  await t.serve('api.ipify.org/', ' 198.51.100.7\n', 'text/plain');
  await t.world('GET', 'requests');
  await test('http', { type: 'http', host: t.LAN, port: 3128 });
  await test('socks5', { type: 'socks5', host: t.LAN, port: 1080 });
  await test('a saved one', { profile: 'web', type: 'http', host: t.LAN, port: 3128, user: 'hal' });
  await test('a saved one, another password', { profile: 'web', type: 'http', host: t.LAN, port: 3128, user: 'hal', password: 'x' });
  await test('a saved one, an empty password', { profile: 'sock', type: 'socks5', host: t.LAN, port: 1080, user: 'sue', password: '' });
  await test('a saved one, another name: its password stays here', { profile: 'web', type: 'http', host: t.LAN, port: 3128, user: 'eve' });
  t.note('test: what the proxies were asked', await asked());
  await test('refuses the name', { type: 'http', host: t.LAN, port: 3128, user: 'wrong', password: 'x' });
  await test('socks5 refuses the name', { type: 'socks5', host: t.LAN, port: 1080, user: 'wrong', password: 'x' });
  await test('refuses the connection', { type: 'http', host: t.LAN, port: 9 });
  await test('socks5 refuses the connection', { type: 'socks5', host: t.LAN, port: 9 });
  await test('a name that is not there', { type: 'http', host: 'nowhere.lan', port: 80 });
  await test('port too high', { type: 'http', host: t.LAN, port: 65536 });
  await test('no JSON', undefined, { body: '{' });

  // Messages go through the profile chosen for them
  const hook = await t.call('POST', '/webhooks', { json: { name: 'Hook', url: 'https://www.example.com/hook/a', events: ['task.added'] } });
  if (hook.status !== 200) throw new Error(hook.text);
  await set({ notify_profile: 'sock' });
  await t.world('GET', 'requests');
  await t.add('admin', { source: `${F}/f/10/told.bin`, start: false });
  t.note('messages', (await t.asked('the message', (x) => x.proxy || /hook/.test(x.url))).filter((x) => x.proxy).map((x) => `${x.proxy} ${x.method} ${x.target} ${x.auth}`));
};
