// Differences from 1.5.1 that were decided, by scenario and label:
//   'scenario': { 'label': at('why', '/json/error/message', …) }
// at '*' accepts everything under the label. without(…) is for an entry of a list
// of 1.5.1 that no longer comes: the others are compared as if it was not there.
// Keep this list short: whatever is here is a change integrators see, and
// belongs in CHANGELOG.md.
'use strict';

const at = (why, ...places) => places.map((place) => ({ at: place, why }));
const without = (why, ...places) => places.map((place) => ({ at: place, why, without: true }));

const TEXT = 'the same code, but the reason without the words of a library';
const FAILED = 'pausing a failed task leaves it as it is';
const SOURCE = 'one torrent, one task: a source of another task is in the list already';
const AGENT = 'the name of the program that asks';
const STRICT = 'only the address and the token that failed are held up';
const STREAMS = 'at most 8 streams for one token or session';
const CHECKED = 'an open stream ends when its token could not open it any more';
const TICKET = 'a ticket is as good as its token is when it is used';
const CURSOR = 'last_id is the last event that was looked at, so that asking on misses none';
const HERE = 'data that is still in its destination is used again';
const QUERY = 'an address with characters that no address may have is refused';
const REASON = 'which host, and why, but not the whole address';
const KEYS = 'keys and links are not sent in addresses, and only to who needs them';
const LENGTH = 'names and limits of tokens have an upper bound';
const ANSWER = 'what a host inside the network answers is not passed on';
const NUMBER = 'tests and digests have a number of their own';
const FOLDER = 'the tasks of a regular user go to their home, wherever they were before';
const AGAIN = 'who asks for compressed answers, or only for what changed, gets them';
const VERSION = 'the programs that do the downloads are newer';
const PINNED = 'a proxy hears the address that was checked, not the name';
const POLICY = 'the page may not load styles from its own markup, nor write markup';
const PAGE = '/headers/content-security-policy';
const SEEDS = 'a private folder that is only seeded from always has the same ending';
const COPIED = 'the engine is not root: it gets a copy of files that it cannot read, or that have pieces missing';
const ANEW = '1.5.1 checks delivered data anew when its engine has no notes about it, in a second private folder; one that is not needed any more goes after a week';
const NARROW = 'a token cannot get more out of a channel or the settings than it may do itself';
const twice = (n, ...files) => at(ANEW, ...files.map((f) => `/${n}/delivered/${f}/names`), `/${n}/staging/0`, `/${n}/staging/1`);
const back = (how, left) => ({
  [`${how}, 1.5.1 has gone on`]: [...['kept', 'back'].flatMap((n) => twice(n, 'a.bin', 'sub/b.bin', 'sub/deep/c.txt')), ...twice('chosen', 'a.bin'), ...twice('dropped')],
  [`${how}, back again`]: at(ANEW, '/back/staging/0', '/chosen/staging/0'),
  [`${how}, left`]: at(ANEW, ...left.map((n) => `/staging/${n}`)),
});
const WAITED = 'a task that only waited in the official package is downloaded';

module.exports = {
  'accounts-and-settings': {
    settings: at(VERSION, '/json/engine_versions/builtin'),
    'proxy test refused': at(TEXT, '/json/error'),
    'token huge limit': at(LENGTH, '/json/token/rate_limit'),
    'token long name': at(LENGTH, '/status', '/json/token', '/json/value', '/json/error'),
  },
  adding: {
    'page: no such name': at(TEXT, '/json/error/message'),
    'page: refused': at(TEXT, '/json/error/message'),
    'page: wrong certificate': at(TEXT, '/json/error/message'),
    'merge: the source as a task of its own': at(SOURCE, '/status', '/json/id', '/json/merged', '/json/name', '/json/results', '/json/error'),
    'token for a folder: probe with Download': at('nothing is said about folders the token may not use', '/json/free'),
    'failed: pause': [...at(FAILED, '/json/task/state', '/json/task/user_paused', '/json/task/error'), ...at(SOURCE, '/json/task/position')],
    'failed: after it': at(FAILED, '/user_paused'),
    'failed: its events': at(FAILED, '/2', '/3'),
  },
  queue: {
    'list q=Pa55w0rd, in an address with a password': at('a search looks at what is shown, not at passwords', '/json/0'),
  },
  torrents: {
    'the engines': at(VERSION, '/json/engine_versions/builtin', '/json/engine_versions/libtorrent', '/json/bt_identity/peer_id', '/json/bt_identity/user_agent'),
    'upload with a field of 5 MiB': at('the fields of a form that are no files have a limit', '/status', '/json/id', '/json/merged', '/json/name', '/json/results', '/json/error'),
  },
  basics: {
    '/tasks compressed': at(AGAIN, '/headers/etag', '/headers/vary'),
    '/tasks with a tag': at(AGAIN, '/headers/etag', '/headers/vary'),
    '/tasks any tag': at(AGAIN, '/headers/etag', '/headers/vary'),
    'query with "': at(QUERY, '*'),
    'query with <': at(QUERY, '*'),
    'query with >': at(QUERY, '*'),
    'query with the byte ff': at(QUERY, '*'),
    'page /DownloadCenter/': at(POLICY, PAGE),
    'page /DownloadCenter/index.html': at(POLICY, PAGE),
    'page /DownloadCenter/tasks/x': at(POLICY, PAGE),
    'page /DownloadCenter/api/v1/nothing': at(POLICY, PAGE),
    'page /DownloadCenter/api/v1/tasks/': at(POLICY, PAGE),
    'GET /DownloadCenter/js/': at(POLICY, PAGE),
    'GET /DownloadCenter/js': at(POLICY, PAGE),
    '/DownloadCenter/ compressed': at(POLICY, PAGE),
    '/DownloadCenter/ with a tag': at(POLICY, PAGE),
    '/DownloadCenter/ any tag': at(POLICY, PAGE),
    '/DownloadCenter/ changed since 2099': at(POLICY, PAGE),
    'GET /events/ticket': at(POLICY, PAGE),
  },
  auth: {
    'what the sign-in program was asked': at(AGENT, '/0/agent', '/1/agent', '/2/agent'),
    'a good token from the same address': at(STRICT, '/'),
    'events of the refusals': at('refusals from one address are told once a minute', '/count'),
  },
  'event-stream': {
    'list ?after=2&limit=2': at(CURSOR, '/json/last_id'),
    'list ?after=-1&limit=1': at(CURSOR, '/json/last_id'),
    'list ?after=1.5&limit=1': at(CURSOR, '/json/last_id'),
    'list of alice, three at a time': at(CURSOR, '/json/last_id'),
    'with a ticket from before': at(TICKET, '/revoked', '/good elsewhere only'),
    'open before two minutes': at(STREAMS, '/ten of one token'),
    'open after two minutes': [...at(STREAMS, '/ten of one token'), ...at(CHECKED, '/another secret', '/good elsewhere only')],
  },
  downgrade: { ...back('stop', [0, 1]), ...back('kill', [0, 1, 2, 3]) },
  swarm: {
    'complete: after undo': at(HERE, '/json/state', '/json/error'),
    history: at(HERE, '/json/3/1'),
    events: without(HERE, '/json/9'),
    'changed: preview': at('the file of the task, not one beside it', '/about'),
    'shared: without its last file': at('the last file of a task cannot be left out', '/status', '/json/ok', '/json/error'),
    'shared: files after it': at('the last file of a task cannot be left out', '/json/files/2/priority'),
    'changed: remove while it is moved': at('a delivery on the same volume is over before anybody looks', '/'),
    'complete: files': at(SEEDS, '/staging/0'),
    'partly: files': [...at(SEEDS, '/staging/0'), ...at(COPIED, '/delivered/a.bin/names')],
    'private files: files': [...at(SEEDS, '/staging/0'), ...at(COPIED, '/delivered/a.bin/names', '/delivered/b.bin/names', '/delivered/sub/c.txt/names')],
  },
  updates: {
    'after status 500': at(REASON, '/json/check_error'),
    'the list from before stays': at(REASON, '/json/check_error'),
    'settings: nothing': at(REASON, '/json/check_error'),
    'settings: with test versions': at(REASON, '/json/check_error'),
    'settings: skip the newest': at(REASON, '/json/check_error'),
    'settings: skip anything': at(REASON, '/json/check_error'),
    'install: newer': at(REASON, '/json/check_error'),
    'install: files that are not there': at(REASON, '/json/check_error'),
    'job: no files': at(REASON, '/json/detail'),
    'with a backup that is empty': at('an empty file is no backup', '/json/0/backup_at'),
  },
  channels: {
    'scope: all, by a token': at(NARROW, '/json/scope'),
    'list: all, by a token': without(NARROW, '/json/1'),
    'change: where everything goes, by a token for its own tasks': at(NARROW, '/json/scope'),
    'operate: by a token': without(NARROW, '/json/keys/1'),
    'deliveries: failed once': at(ANSWER, '/json/deliveries/0/error'),
    'does not arrive: not found': at(ANSWER, '/json/error'),
    'off: the deliveries': at(ANSWER, '/cancelled 1 500 HTTP 500 no', '/cancelled 1 500 HTTP 500'),
    'off: the event': at(ANSWER, '/json/0/data/error'),
    'off: the other channel of the account is told, whatever it asked for': at(ANSWER, '/0/error'),
    'off: a test does not turn it on': at(ANSWER, '/json/error'),
    'digest: as a webhook': at(NUMBER, '/keys/1', '/keys/2', '/keys/3', '/keys/4'),
    'to the NAS itself: by alice': at(TEXT, '/json/error'),
    'to the NAS itself: by alice: written down': at(TEXT, '/json/deliveries/0/error'),
    'does not arrive: refused': at(TEXT, '/json/error'),
    'does not arrive: refused, in German': at(TEXT, '/json/error'),
    'does not arrive: no such name': at(TEXT, '/json/error'),
    'does not arrive: wrong certificate': at(TEXT, '/json/error'),
  },
  chat: {
    'line secret by a token': at(NARROW, '/json/linked'),
    'line links after that': without(NARROW, '/json/0'),
    'line answers': without('an event of LINE that is older than ten minutes is not done', '/2'),
  },
  settings: {
    'a narrow token: another folder': at(NARROW, '*'),
  },
  'events-and-webhooks': {
    'webhook test: what arrives': at(NUMBER, '/0/body/id'),
    'webhook test that fails': at(ANSWER, '/json/error'),
  },
  isolation: {
    "an administrator's token, own tasks: lists": without(NARROW, '//channels?all=1/1', '//channels?all=1/2', '//webhooks?all=1/0'),
    "an administrator's token, all tasks: lists": without(NARROW, '//channels?all=1/1', '//channels?all=1/2', '//webhooks?all=1/0'),
  },
  'every-event': {
    'while it is down: a torrent': at('without its engine a task has no speed', '/has a speed'),
    'engine.down': at(TEXT, '/event/data/error', '/webhook/body/error'),
    'a message that waited': at('whoever may no longer use the program gets no messages', '/status', '/http_status', '/attempt'),
    'what alice is told about the room': at('only the owner and administrators see where a folder is', '/0'),
  },
  proxies: {
    'alice: http': at(PINNED, '/asked/0'),
    'alice: the profile of a site': at(PINNED, '/asked/0'),
    'alice: to the NAS through a proxy, by a redirect': at(PINNED, '/asked/0'),
    'alice, a proxy required: http': at(PINNED, '/asked/0'),
    'test: refuses the name': at(TEXT, '/json/error'),
    'test: socks5 refuses the name': at(TEXT, '/json/error'),
    'test: refuses the connection': at(TEXT, '/json/error'),
    'test: socks5 refuses the connection': at(TEXT, '/json/error'),
    'test: a name that is not there': at(TEXT, '/json/error'),
  },
  'url-tasks': {
    'a space in the address': at(TEXT, '/error/message'),
    history: at(TEXT, '/json/tasks/1/error/message'),
  },
  'update-and-import': {
    'imported tasks': [
      ...at(FOLDER, '/json/tasks/0/folder', '/json/tasks/0/location'),
      ...at(WAITED, '/json/counts/done', '/json/counts/error', ...['name', 'state', 'done', 'progress', 'finished_at', 'error', 'in_temp', 'files_total', 'files_chosen'].map((key) => `/json/tasks/0/${key}`)),
    ],
  },
  hosters: {
    'alldebrid: what it was asked': at(KEYS, '/0/url'),
    'alldebrid link: what was asked': at(KEYS, '/0/method', '/0/url', '/0/body', '/0/type'),
    '1fichier link: what was asked': at(KEYS, '/1/url', '/1/authorization'),
    'an account of another kind by its id: rapidgator: what was asked': at(KEYS, '/0/authorization'),
    '1fichier: cannot be reached': at(REASON, '/info/error'),
    'rapidgator: cannot be reached': at(REASON, '/info/error'),
    'realdebrid: cannot be reached': at(REASON, '/info/error'),
    'alldebrid: cannot be reached': at(REASON, '/info/error'),
    'rapidgator link: cannot be reached': at(REASON, '/answer/error/message'),
  },
  limits: {
    'public list: not there': at(REASON, '/json/error'),
  },
  previews: {
    "bob's file in its place": at("the files of a regular user's task have to be theirs", '*'),
  },
  'regular-users': {
    'extract from the NAS, alice': at(TEXT, '/json/message'),
    'extract from the NAS, token': at(TEXT, '/json/message'),
  },
};
