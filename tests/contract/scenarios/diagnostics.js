// The logs for a bug report, and finding a task by the code in them.
'use strict';
const { names } = require('../lib/archives');
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const id = t.norm.bind('film', await t.add('admin', { source: 'http://files.lan/f/10/secret%20name.bin', start: false }));
  const gone = t.norm.bind('removed', await t.add('alice', { source: 'http://files.lan/f/11/other%20name.bin', start: false }));
  const codeOf = async (h) => (await t.task(h)).diag_code;
  const a = await codeOf(id), b = await codeOf(gone);
  t.note('codes', [/^[0-9a-f]{8}$/.test(a), /^[0-9a-f]{8}$/.test(b), a !== b]);
  const detail = (label, o) => t.req(label, 'GET', `/tasks/${id}`, { pick: (j) => ({ diag_code: j.task.diag_code }), ...o });
  await detail('a task shows its code');
  await detail('not to a tool of the page', { headers: { 'X-DC-Via': 'webmcp' } });
  await detail('not to a token', { as: await t.token('admin', {}) });
  await t.req('not in the list', 'GET', '/tasks', { pick: (j) => j.tasks.map((x) => x.diag_code || null) });
  await t.req('find a task', 'GET', `/diagnostics/code/${a}`);
  await t.call('DELETE', `/tasks/${gone}`);
  await t.req('find a removed task', 'GET', `/diagnostics/code/${b}`);
  await t.req('in capitals', 'GET', `/diagnostics/code/${a.toUpperCase()}`);
  await t.req('unknown code', 'GET', '/diagnostics/code/00000000');
  await t.req('no code', 'GET', '/diagnostics/code/x%20y');
  for (const via of ['webmcp', 'link', 'widget']) {
    await t.req(`find a task via ${via}`, 'GET', `/diagnostics/code/${a}`, { headers: { 'X-DC-Via': via } });
    await t.req(`logs via ${via}`, 'GET', '/diagnostics/logs', { headers: { 'X-DC-Via': via }, bytes: true, before: (r) => { if (r.status === 200) { r.raw = Buffer.alloc(0); delete r.headers['content-length']; } } });
  }
  const zip = await t.call('GET', '/diagnostics/logs');
  t.note('logs: how they are sent', { status: zip.status, type: zip.headers['content-type'], name: zip.headers['content-disposition'].replace(/-\d{8}-\d{4}\.zip/, '-<when>.zip') });
  t.note('logs: the files', names(zip.raw).sort());
};
