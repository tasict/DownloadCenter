// The official Download Station is installed and running: what Download
// Center leaves alone then, and how it is stopped.
'use strict';
const fs = require('fs');
exports.bt = false;
exports.prepare = async (t) => {
  t.nas.official({ running: true, stoppable: false });
  fs.writeFileSync('/etc/config/ds.conf', '[global]\nschedule_enable = false\ndown_folder = Download\n[http]\nmax_num = 4\n');
};
exports.run = async (t) => {
  const calls = () => t.nas.calls('calls').filter((l) => /^(qpkg_service|dsd\.sh)/.test(l));
  await t.req('import offered', 'GET', '/me', { pick: (j) => ({ import_available: j.import_available }) });
  await t.req('found', 'GET', '/import');
  await t.req('import', 'POST', '/import', { json: { settings: true } });
  await t.req('import with an unknown field', 'POST', '/import', { json: { nothing: 1 } });
  await t.req('import no JSON', 'POST', '/import', { body: '[1' });
  // Its BitTorrent ports are taken as long as it may start
  const port = (label, a, b) => t.req(label, 'PUT', '/settings', { json: { torrent: { lt_port_from: a, lt_port_to: b } }, pick: (j) => (j.error ? j : { from: j.settings.torrent.lt_port_from, to: j.settings.torrent.lt_port_to }) });
  await port('its ports', 6881, 6889);
  await port('ports that touch them', 6880, 6885);
  await port('the last of them', 6889, 6899);
  await port('ports beside them', 6890, 6899);

  await t.req('stop it: no script', 'POST', '/import/stop-official', { json: {} });
  t.note('stop it: no script: what was run', calls());
  await t.req('found after that', 'GET', '/import', { pick: (j) => (j.official) });
  t.nas.official({ running: false, stoppable: true });
  await t.req('stop it', 'POST', '/import/stop-official', { json: {} });
  t.note('stop it: what was run', calls());
  await t.req('found once it is stopped', 'GET', '/import');
  await port('its ports once it is stopped', 6881, 6889);
  await t.req('import once it is stopped', 'POST', '/import', { json: { settings: true } });
  await t.req('stop it again', 'POST', '/import/stop-official', { json: {} });
};
