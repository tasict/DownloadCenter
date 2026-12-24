# Contract tests

These tests write down how Download Center 1.5.1 behaves towards everything
outside it (REST API, event stream, webhooks, chat, files on the shared
folders) and compare another build with that. They talk to the program over
HTTP and look at the files it leaves; what it is written in does not matter to
them.

What 1.5.1 answers is the contract, whether it is documented or not: programs
of others rely on it. The recorded answers are in `golden/`, one file per
scenario.

## Running

```sh
sh tests/contract/run.sh <bundle> [options]
```

`<bundle>` is a folder with `bin/` (`dcd`, `dc-dl`, `dc-bt`, `arch`) and
`shared/` (`web`, `certs`, `deskpane`) for the machine the tests run on. It
needs Docker and nothing else; the image `dc-contract:1` is built on first use.
A complete run takes five to ten minutes.

| Option | Meaning |
|---|---|
| `--only a,b` | Only these scenarios |
| `--all` | Print every difference (else 40 per scenario) |
| `--record` | Write the golden files instead of comparing. Only with the build that defines the behaviour, and read the diff afterwards: a line that changed without a reason is a mistake |
| `--trace` | Also write what was asked to `.trace/`, for `coverage.js` |

| Variable | Meaning |
|---|---|
| `JOBS` | Containers side by side (default 3) |
| `BEFORE` | A bundle of 1.5.1: the `upgrade` scenario starts from its data and goes back to it, `downgrade` goes back to it in the middle of everything, and the torrent client in `swarm` is its `dc-bt`. Set it whenever another build is tested |
| `DOCKER` | The docker program when it is not on the `PATH` |

The exit code is 0 when every answer agrees. A difference is printed as
`<label> <path>: expected …, got …`.

`node coverage.js` (after a complete run with `--trace`) lists what no
scenario touches of the routes, error codes and events in `contract.json`.
For every route it wants a success, a refusal of its own and each refusal of
the gate in front of it. What cannot be produced is in `uncovered.json` with
the reason; a reason for something that is covered by now is an error too.

`node lib/widgets.js <widgets.json>` checks a widget manifest against
Deskpane's rules, without Docker.

## What is where

| Path | Content |
|---|---|
| `scenarios/` | The cases. Each file is one scenario: a fresh NAS, a fresh data folder, one running daemon |
| `golden/` | What 1.5.1 answered |
| `exceptions.js` | Differences that were decided, by scenario and label |
| `contract.json` | Routes with their scopes, error codes with their statuses, events |
| `main.js` | Runs the scenarios and compares; the class `Run` is what a scenario gets as `t` |
| `lib/nas.js` | The NAS: accounts, shared folders, command line tools, sign-in |
| `lib/world.js` | Everything else: file servers, file hosting services, trackers, proxies, chat services, search sites, in a network namespace of its own |
| `lib/peer.js` | A torrent client out in the world |
| `lib/dcd.js` | Installs, starts, stops and kills the daemon |
| `lib/norm.js` | What is not compared, and why |
| `lib/torrents.js`, `lib/archives.js` | Make torrents, zip and tar files |
| `lib/files.js` | What a torrent left on the shared folders |
| `lib/widgets.js` | Deskpane's rules for a manifest and for what a widget is answered |

The container has no network. The daemon runs as it does on a NAS (as root,
without the development switch), the requests carry the headers the NAS's web
server adds.

Accounts: `admin` and `carol` are administrators, `alice` and `bob` may use
Download Center (`bob` has no home folder), `mallory` may not. The session of
an account is `sid-<name>`.

## Adding a case

```js
exports.run = async (t) => {
  await t.quiet();                                             // no peers from the world
  await t.req('a missing task', 'GET', '/tasks/x');            // asks and keeps the answer
  const id = await t.add('alice', { source: 'http://files.lan/f/5000/a.bin' });
  await t.state(id, 'done');                                   // waits
  t.note('where it is', (await t.task(id)).location);          // keeps something else
};
```

- `t.req(label, method, path, options)` keeps status, headers and body.
  Options: `as` (an account, a token or `nobody`; default `admin`), `json`,
  `form`, `body`, `headers`, `raw` (the bytes too), `bytes` (length and hash),
  `pick` (only a part of the answer). `t.call` is the same without keeping.
- Labels are unique in a scenario and say what is asked, not what is answered.
- Files of the world: `http://files.lan/f/<bytes>/<name>`, with `?hold=<bytes>`
  (stops there until `t.world('GET', 'release')`), `?bps=`, `?status=` and
  others, listed at the top of `lib/world.js`. `t.serve` puts content of your
  own there, also under another name (`api.example.com/path`).
- A new name of the world goes into `NAMES` in `lib/world.js` and, for https,
  into the certificate in `lib/net.sh`.
- `exports.prepare` runs before the daemon starts, `exports.bt = false` leaves
  the torrent engine out (faster).

A good case shows the exact answer (values, `null` or `[]`, missing keys, the
order of the checks) and fails when a port gets it wrong. Wait for a settled
state, never for a time. When a case is flaky, find out what differs: hiding
the value (`loose`) is right only for what depends on the moment. Something
1.5.1 does by chance is no contract; make the scenario wait until it is over.

Times are kept in whole seconds: `t.nextSecond()` between two things whose
order in a list matters.

A task added with `start: false` is queued for a moment before it is paused;
adding one waits for that. A scenario has to come to its end with a build that
differs on purpose too: where a difference is decided, wait for what either of
them ends in, or nothing after it is compared. A case another build may refuse
comes last of its kind: a thing that is not made shifts the placeholders and
the lists of all that follow.

The rate of a download that stands still falls to 0 within seconds, that of a
torrent that is complete takes most of a minute.

Then record the scenario, read the golden file, and run it a few more times,
next to others.

Values that differ between two runs become placeholders: random ids and tokens
(the same id gets the same placeholder), times of the run, rates, free space.
Everything else is compared, numbers of a task that is at rest and times put
there by a scenario included. `lib/norm.js` has the list.

## The NAS that is played

Compared with QTS 5.2.10 by looking at it, without changing anything:

| Part | In the tests | On a NAS |
|---|---|---|
| `authLogin.cgi?sid=`, refused | Status 200, `text/xml`, only `authPassed` 0 | The same |
| `authLogin.cgi?sid=`, accepted | The elements the daemon reads (`authPassed`, `authSid`, `isAdmin`, `username`, `groupname`, `doQuick`, `is_booting`) | More elements. Taken from the documentation of the sign-in, not compared with an answer |
| Signing in with a password | Not played: the page asks QTS itself, the daemon never does | |
| Profile picture (`userConfig.cgi`) | The picture, or nothing | Not compared |
| QTS not answering, or busy | The connection is closed, or an HTML page comes | Seen while a NAS starts |
| `appriv` | Rows and exit codes as on a NAS: 255 for an unknown application, 0 and 254 with `Permission Allow` and `Permission Deny`, the header of a list only when it has rows | A database, domain accounts, more options |
| `getcfg` | 250 for a missing key, with the default printed all the same | The same |
| `setcfg` | Only keys that exist | Creates keys and sections |
| `qpkg_service`, `log_tool` | Write down how they were called; `stop` runs the package's script | |
| `smb.conf` | `Public`, `Download`, `Media`, `Web`, `homes`, `home` (`path = %H`), with a few keys | About thirty keys per folder |
| Shared folders | Two volumes, `/share/<name>` are relative links, mode 0777 | The same; volumes are ext4 or ZFS, here they are in memory |
| Home folders | 0777, the account's uid, gid 100 | The same |
| Accounts | gid 100, administrators in the group `administrators` too | The same |
| `qpkg.conf` | The keys that are read | About twenty per package |
| File hosting services, chat services | Answer the fields the daemon reads | Not compared: that needs accounts there |
| Time zone | `/etc/localtime` for UTC+8, no `TZ` | The same way, whatever zone is set |
| Web server | Its headers are added by the tests | Apache with the package's configuration; that configuration is not tested here |

Not played at all, so not covered here: PHP (search plugins written in it are
installed and refused, never run), SFTP and SCP servers, UPnP, DHT and local
peer discovery, packages signed with the project's key (updates end at the
signature), processors other than the one the tests run on.
