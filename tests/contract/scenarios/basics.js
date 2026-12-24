// The door: static files, unknown paths, methods, headers.
'use strict';
const contract = require('../contract.json');
exports.bt = false;
exports.run = async (t) => {
  const html = (s) => ({ app: /<div id="app"|js\/app\.js|js\/dom\.js/.test(s) });
  await t.req('healthz', 'GET', '/DownloadCenter/healthz', { as: 'nobody', loose: ['time'] });
  await t.req('healthz HEAD', 'HEAD', '/DownloadCenter/healthz', { as: 'nobody' });
  await t.req('no slash', 'GET', '/DownloadCenter', { as: 'nobody' });
  for (const p of ['/DownloadCenter/', '/DownloadCenter/index.html', '/DownloadCenter/tasks/x', '/DownloadCenter/api/v1/nothing', '/DownloadCenter/api/v1/tasks/']) {
    await t.req(`page ${p}`, 'GET', p, { as: 'nobody', about: html });
  }
  await t.req('script', 'GET', '/DownloadCenter/js/dom.js', { as: 'nobody', about: () => 'script' });
  for (const p of ['/DownloadCenter/nothing.js', '/DownloadCenter/api/v1/nothing.x', '/DownloadCenter/../data/dc.db', '/DownloadCenter/%2e%2e/data/dc.db', '/DownloadCenter/js/', '/DownloadCenter/js',
    '/DownloadCenter/downloadstation', '/DownloadCenter/downloadstation/V4/Misc/Login', '/', '/other', '/DownloadCenter//healthz', '/DownloadCenter/js/../healthz', '/DownloadCenterX']) {
    await t.req(`GET ${p}`, 'GET', p, { as: 'nobody', absolute: true, about: html });
  }
  // What a browser or a client may ask for besides: compressed answers, and
  // only what changed
  for (const [l, h] of Object.entries({ 'compressed': { 'Accept-Encoding': 'gzip, deflate, br' }, 'with a tag': { 'If-None-Match': '"x"' }, 'any tag': { 'If-None-Match': '*' }, 'changed since 2099': { 'If-Modified-Since': 'Thu, 01 Jan 2099 00:00:00 GMT' } })) {
    for (const p of ['/DownloadCenter/', '/DownloadCenter/js/dom.js', '/tasks']) await t.req(`${p} ${l}`, 'GET', p, { headers: h, about: (s) => (s ? 'the whole of it' : 'nothing') });
  }
  // Characters that belong escaped in an address, and a byte that is no UTF-8
  for (const q of ['"', '<', '>', '\u00ff']) await t.req(`query with ${q === '\u00ff' ? 'the byte ff' : q}`, 'GET', `/tasks?q=${q}`);
  await t.req('POST downloadstation', 'POST', '/DownloadCenter/downloadstation/V4/Task/Query', { as: 'nobody', body: '' });
  await t.req('POST page', 'POST', '/DownloadCenter/', { as: 'nobody', body: '' });
  // The methods of every path, and what other methods are told
  const paths = [...new Set(contract.routes.map((r) => r.route.split(' ')[1]))].sort(), at = (p) => p.replace(/\{\w+\}/g, 'x');
  const methods = {};
  for (const p of paths) {
    const r = await t.call('PROPFIND', at(p));
    methods[p] = `${r.status} ${r.headers.allow}`;
  }
  t.note('methods', methods);
  for (const [m, p] of [['DELETE', '/tasks'], ['PUT', '/tasks/0000'], ['POST', '/nothing'], ['OPTIONS', '/tasks'], ['PATCH', '/me'], ['HEAD', '/me'], ['HEAD', '/tasks'], ['GET', '/tasks/bulk'], ['GET', '/events/ticket'], ['POST', '/widget/queue']]) {
    await t.req(`${m} ${p}`, m, p, { body: m === 'POST' ? '' : undefined });
  }
  // HEAD is GET without the body. (Not of the event stream, which never ends.)
  const heads = {};
  for (const r of contract.routes.filter((x) => x.route.startsWith('GET ') && !x.public)) {
    const p = at(r.route.slice(4)), [g, h] = [await t.call('GET', p), await t.call('HEAD', p)];
    heads[r.route] = `${h.status}${h.status === g.status ? '' : `, GET ${g.status}`}, ${h.raw.length} bytes, ${h.headers['content-type']}`;
  }
  t.note('HEAD', heads);
  for (const m of ['HEAD', 'GET']) await t.req(`${m} without signing in`, m, '/tasks', { as: 'nobody' });
};
