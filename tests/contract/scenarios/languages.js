// Messages in every language, old messages from the database included.
'use strict';
exports.bt = false;
exports.run = async (t) => {
  await t.quiet();
  const id = t.norm.bind('gone', await t.add('admin', { source: 'http://files.lan/f/1/gone.bin?status=404' }));
  await t.state(id, 'error');
  for (const l of ['ENG', 'TCH', 'SCH', 'JPN', 'KOR', 'GER', 'FRE', 'SPA', 'ESM', 'ITA', 'POR', 'RUS', 'DUT', 'THA', 'HUN', 'GRK', 'tch', 'zh-TW', 'de', '']) {
    const o = { headers: { 'X-DC-Lang': l } };
    t.note(`in ${l || 'nothing'}`, [
      (await t.call('GET', '/tasks/none', o)).json.error.message, (await t.call('POST', '/tasks', { json: {}, ...o })).json.error.message, (await t.call('GET', '/tasks', { as: 'nobody', ...o })).json.error.message,
      (await t.call('GET', `/tasks/${id}`, o)).json.task.error, (await t.call('GET', `/tasks/${id}`, o)).json.log.map((x) => x.msg),
      (await t.call('GET', '/tasks', { as: await t.token('admin', { scopes: ['stats:read'] }), ...o })).json.error.message,
      (await t.call('GET', '/accounts', o)).json.services.map((s) => s.title),
    ]);
  }
};
