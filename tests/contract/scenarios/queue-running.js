// What runs when: places, limits, pausing, the schedule, retries, a restart.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  await t.quiet({ http: { max_num: 2 }, bt: { max_num: 2 } });
  const slow = (n) => `http://files.lan/f/4000000/${n}.bin?hold=1500000`;
  const ids = {};
  for (const n of ['a', 'b', 'c', 'd']) { ids[n] = t.norm.bind(n, await t.add('admin', { source: slow(n) })); }
  const states = async () => Object.fromEntries((await t.call('GET', '/tasks')).json.tasks.map((x) => [x.name, x.state]));
  const settled = async (label, want) => { await t.until(async () => `${label}: ${JSON.stringify(await states())}`, async () => JSON.stringify(Object.values(await states())) === JSON.stringify(want)); t.note(label, await states()); };
  await settled('two places', ['downloading', 'downloading', 'queued', 'queued']);
  await t.req('queue ranks', 'GET', '/tasks', { pick: (j) => ({ counts: j.counts, ranks: j.tasks.map((x) => [x.name, x.queue_rank, x.position]) }) });
  await t.req('pause the first', 'POST', `/tasks/${ids.a}/pause`, { pick: (j) => ({ ok: j.ok, state: j.task.state }) });
  await settled('the next one runs', ['paused', 'downloading', 'downloading', 'queued']);
  await t.req('move the last up', 'POST', '/tasks/bulk', { json: { action: 'move', ids: [ids.d], before: ids.b } });
  await settled('order decides', ['paused', 'downloading', 'downloading', 'queued']);
  await t.req('resume the first', 'POST', `/tasks/${ids.a}/resume`, { pick: (j) => ({ ok: j.ok }) });
  await settled('after resuming', ['downloading', 'downloading', 'queued', 'queued']);
  await t.call('PUT', '/settings', { json: { http: { max_num: 4 } } });
  await settled('four places', ['downloading', 'downloading', 'downloading', 'downloading']);
  await t.call('PUT', '/schedule', { json: { enabled: true, days: Array(7).fill('0'.repeat(24)) } });
  const off = await t.until('schedule', async () => { const s = await states(); return !Object.values(s).includes('downloading') && s; });
  t.note('schedule off', off);
  await t.req('stats while off', 'GET', '/stats', { loose: ['free', 'next_change'] });
  await t.req('a task while off', 'GET', `/tasks/${ids.a}`, { loose: ['done', 'progress', 'size', 'bitfield', 'pieces', 'started_at'], pick: (j) => j.task });
  await t.call('PUT', '/schedule', { json: { enabled: false } });
  await settled('schedule over', ['downloading', 'downloading', 'downloading', 'downloading']);
  await t.until('some data', async () => (await t.call('GET', '/tasks')).json.tasks.every((x) => x.done >= 1048576));
  // Stopped and started: what was there goes on where it was
  await t.world('GET', 'requests');
  await t.dcd.stop(); await t.dcd.start();
  await settled('after a restart', ['downloading', 'downloading', 'downloading', 'downloading']);
  const cont = await t.asked('ranges', (x) => /^bytes=[1-9]/.test(x.headers.range || ''));
  t.note('goes on with a range', { ifRange: cont.every((x) => !!x.headers['if-range']) });
  await t.dcd.kill(); await t.dcd.start();
  await settled('after a crash', ['downloading', 'downloading', 'downloading', 'downloading']);
  await t.call('POST', '/tasks/bulk', { json: { action: 'pause', ids: 'all' } });
  await settled('all paused', ['paused', 'paused', 'paused', 'paused']);
  await t.dcd.stop(); await t.dcd.start();
  await t.sleep(1500);
  t.note('paused stays paused', await states());
  t.note('files are where they were', require('fs').readdirSync(`${t.nas.V1}/@DownloadCenterTemp/${ids.a}`).sort());
  // A server that is away for a moment
  const gone = t.norm.bind('away', await t.add('admin', { source: 'http://files.lan/f/2000/away.bin?status=503' }));
  await t.until('it waits', async () => { const x = await t.task(gone); return ['queued', 'error'].includes(x.state); });
  await t.sleep(1500);
  await t.req('a server error', 'GET', `/tasks/${gone}`, { pick: (j) => ({ state: j.task.state, error: j.task.error, log: j.log }), loose: ['position'] });
  await t.call('POST', '/tasks/bulk', { json: { action: 'remove', ids: 'all' } });
  t.note('nothing is left', require('fs').readdirSync(`${t.nas.V1}/@DownloadCenterTemp`));
  t.note('and nothing was delivered', require('fs').readdirSync('/share/Download'));
};
