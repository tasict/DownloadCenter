# Fixtures

What 1.5.1 is and does, recorded so that another implementation of the daemon
and later versions of the package can be compared with it. Everything runs in
the container of `tests/contract` (image `dc-contract:1`), never on the NAS
itself. `DOCKER`, `GO` and `GIT` name the programs when they are not on the
PATH.

| | What | How to compare |
| --- | --- | --- |
| `package-1.5.1.txt` | what the published packages hold | `list.js`, below |
| `service/` | what `shared/DownloadCenter.sh` does and writes | `sh tests/fixtures/service/run.sh [<script>]` |
| `data/` | data of older versions and what 1.5.1 makes of it | `sh tests/fixtures/data/run.sh <bundle>` |

## The package

`package/list.js` lists a `.qpkg` without running or unpacking it: part, type,
mode, owner, size and path of every entry. `package-1.5.1.txt` holds the
x86_64 and the arm_64 package of 1.5.1 as released.

    node tests/fixtures/package/list.js build/DownloadCenter_<ver>_<arch>.qpkg ...

A `.qpkg` is a shell script (part `head`), a tar with QDK's scripts
(`control`), the files that are installed (`data`) and what QDK adds at the
end (`tail`).

## The service script

`service/service.js` runs the script step by step (start, stop, restart,
status and the watchdog, with dcd well, gone, slow, hanging or missing) with
stand-ins for dcd and for the QTS programs. `service/expected.txt` has for
every step the exit code, what was printed, the programs called and the files
changed, the Apache configuration included, word by word.

What 2.0 does differently there: the watchdog asks dcd whether it is well and
starts it again when it has not answered three times in a row; it waits longer
from the fourth restart in a row on; the lock knows who holds it; `bin/` and
`deskpane/` are root's as `web/` and `certs/` are. `run.sh <script>` shows it
for the script of 1.5.1.

## Data of older versions

`data/data-<set>.tar.gz` is what was left on the volumes when an old version was
stopped in the middle of its work: `data/` of the package, the shared folders,
QTS's application privileges and `set.json` (which servers and torrents there
were). The accounts and names are made up.

| Set | |
| --- | --- |
| 0.9.1, 1.3.0, 1.4.5, 1.5.1 | used by an administrator, a second one and two other accounts: tasks downloading, seeding, finished, failed and paused, tokens, a file-hosting account, channels, settings, a search source (from 1.4.0 on; earlier versions have no search) |
| official | an installation of Download Station without Download Center: `ds.db`, the `.torrent` files, temporary folders, `ds.conf` |

`run.sh` restores a set, moves all its times to the present, starts a build on it
and prints what became of it into `<set>.txt`: the answers of the API, every
table of the database, every file (type, mode, owner, size, content, hard
links), what QTS was asked to change. It does this twice: first with the
world as it was (servers that stop half way, nobody who has the torrents), so
that only taking over is seen, for `official` with the import; then again with
everything there, paused tasks resumed and failed ones retried, until nothing
moves any more. Of the second round only the differences to the first are
printed. `<set>.log` has dcd's own lines, each once, those of what runs
beside the start sorted at the end; `--log` compares them too, which only makes
sense for a build with the same messages.

What depends on the moment is written as `<now>`, `<some>` and the like; see
`MOMENT`, `LOOSE`, `LEFT_OUT` and `whole` in `run.js`. The version of the build
that runs is `<version>`. Recording was followed by at least two more runs of
every set, all with the same result.

`build.sh` makes the sets again. A set made again has other times, ids and keys,
so the ones stored here are the reference; the results have to be recorded
again (`run.sh --record`, with 1.5.1) when a set is replaced.

- `dcd` of each set is built from its tag; `dc-dl` and `dc-bt` are those of the
  package released for it (dc-bt 1.0 for 0.9.1, 1.4 for 1.3.0, 1.8 for 1.4.5 and
  1.5.1), checked with its SHA256SUMS.
- The certificate files dcd puts together at every start are left out, they are
  most of the size.

### Which set takes which path

What 1.5.1 still does with older data (its `internal/core` unless it says
otherwise), and where the results show it. The quoted texts are rows of
`task_log`, or lines of dcd's log (`<set>.log`). `migrateWork` and
`stageInPlace` say the same and `adoptOfficialTemp` says nothing: which one it was
follows from the row in the set (`work_dir` an old folder for the first, empty for
the second, empty with the option `official` for the third).

| Path | Set, tasks | Seen |
| --- | --- | --- |
| `migrateWork`: from a temporary folder inside the shares into the private one | 0.9.1, 1.3.0: `url-down*`, `url-pause*`, `bt-down*` (1.3.0) | "Moved the partly downloaded files to a private temporary folder"; `work_dir` |
| … only regular files of root with one name (`carry`) | 0.9.1, 1.3.0: `url-down-alice.bin`, `bt-down-alice` | `hers.txt` and a link go with the old folder; `a.txt`, which has a second name, is not taken and comes again. In 0.9.1 it stays in her folder, so the torrent ends as `bt-down-alice (1)` |
| … refused: the folder is a link | 0.9.1, 1.3.0: `url-linked-alice.bin` | "The temporary folder of this task was replaced by a link …", again after a retry |
| … fails: the private folder is on another volume | 0.9.1, 1.3.0: `url-down-move.bin`, `url-old-move.bin` | "The partly downloaded files could not be moved …"; `url-down-move.bin` never gets past it |
| `stageInPlace`: a torrent without a temporary folder | 0.9.1: every unfinished one but `official-half`; 1.3.0: `bt-found-part` | the same line; what was there counts from the start |
| torrents that seed in place end | 0.9.1: `bt-seed*`, `bt-found` | only "Done" and the event `task.seeding_finished`; moved when there is a `move_to`. Their rows have no `data_path`, so they are not taken over again as those of 1.3.0 are |
| finished torrents taken over again (`stageTorrent`, dc-bt `adopt`) | 1.3.0: `bt-seed*`, `bt-found` | "Checking the files already in the destination folder"; seeding from the private folder, hard links |
| … changed, or with a second name | 1.3.0: `bt-seed-changed`, `bt-seed-linked` | "Seeding ended: …" |
| … a file is missing | 1.3.0: `bt-seed-gone` | downloads it again |
| finished torrents handed over before | 1.4.5, 1.5.1: `bt-seed*` | nothing is checked, the `.seed` folder goes on |
| `adoptOfficialTemp`: a torrent 0.9.x imported into the official temporary folder | 0.9.1: `official-half` | no message; `work_dir` is the official folder, finished in round 2 |
| `removeAria2` (`cmd/dcd`) | 0.9.1 | "stopping aria2c (pid …) left by an earlier version"; its files are gone |
| progress of an `.aria2` control file (`engine/dl`) | 0.9.1: `url-aria2.bin` | "Continuing from the progress aria2 had saved" |
| rows of the engine `aria2`; its error codes | 0.9.1: `url-aria2.bin`, `bt-aria2`, `aria2-failed.bin` | `engine` becomes `builtin` and `libtorrent`; the failed one keeps `aria2` and `aria2_3` until the retry |
| the URL engine's own control file | all: `url-down*`, `url-pause*` | what was there counts from the start (`done`, whole MiB) |
| moves interrupted (`resumeMove`): under way, done, lost, and from before they were written down | all: `url-moving.bin`, `url-moved.bin`, `url-lost.bin`, `url-old-move.bin` | "Done"; "Download Center restarted while moving files; the files being moved cannot be found" |
| the single proxy becomes a profile (`migrateProxy`) | 0.9.1 | `config` with the profile `px1`, the secret `proxy:px1` |
| schema 1 becomes 2, new tables and columns (`store`) | 0.9.1 | `schema_version = 2` |
| `KeepAppPrivilege` (`auth`): the first grants | 0.9.1 | `appriv --register_app`, `-A` for the old list and the official package's users |
| `seeding_default` | 0.9.1, 1.3.0 | `unlimited` |
| messages stored in Traditional Chinese (`i18n`) | 0.9.1 | `url-missing.bin`: Chinese in the event, English in the answer |
| `/downloadstation` given back (`dropV4Takeover`, `cmd/dcd`) | 1.4.5 (link and folder), 0.9.1, 1.3.0 (folder) | "removed /home/httpd/cgi-bin/Qdownload …"; `v4_removed` |
| result of an update (`update`) | 1.4.5 | "update 1.4.5 -> <version>: ok=true" (the version that is started); `update_last` |
| `.parts` files left by versions up to 1.0.2 | 0.9.1: `bt-ended` | gone from the files |
| history, events, access records past their time; temporary folders without a task | all | `url-forgotten.bin` and the old rows are gone; the folder `aaaa…` (ten days old) is gone, `bbbb…` (one day) stays |
| the import (`importer`): settings, accounts, history, tasks with and without data, what it skips | official | the answer to `POST /import`, `task_log`, and every table after it |

### Not made by the old versions themselves

0.9.1 already downloads with dc-dl and libtorrent; what versions before it
left behind is written by hand from what 1.5.1 reads, as is what cannot be
timed in a test (`moving`, `tamper`, `old`, `aria2`, `partFile` in `build.js`):

- aria2: its pid and files, a download with an `.aria2` control file, two more
  rows with the engine `aria2`, the single proxy before profiles (0.9.1)
- tasks whose data was being moved when the NAS went down (all sets)
- a finished task of 41 days, events, access records and temporary folders past
  their time (all sets), a `.parts` file (0.9.1)
- what the owner of a home folder did to the temporary folders in it: a file,
  a link and a second name inside, a folder replaced by a link (0.9.1, 1.3.0)
- files at the destination changed, deleted or given a second name (1.2.0 on)
- `updates/state.json` of an update (1.4.5)
- everything of Download Station: `official.js` writes the tables and columns
  the import reads; the official package itself was not used

### Where 1.5.1 fails

The results hold what 1.5.1 does, also where that is hardly meant. A build that
does better differs here:

- An unfinished task whose old temporary folder is on another volume than its
  destination cannot be taken over: `carry` only renames. It ends with "The
  partly downloaded files could not be moved to the private temporary folder",
  and a retry says so again (0.9.1, 1.3.0: `url-down-move.bin`).
- Imported tasks without data in the official temporary folder never start
  (official: `official-new.bin`, `official-thunder.bin`, `official-fresh`,
  `official-magnet`, `official-seeding`). Nobody makes their private folder:
  `prepareWork` takes it for the official one. Downloads by address end with
  "Cannot create folder …", torrents with "The torrent engine does not use
  folders that users can change …", after a retry too.
- A torrent whose temporary folder is on another volume than its destination is
  not handed over: dc-bt links the files, also into the temporary folder of the
  other volume that should be the way there (official: `official-picked`, "Failed
  to move files: the temporary folder is on another volume than …").
- The stored file list of a download by address stays at what it was up to five
  seconds before the end (`task_files`, therefore `<some>` in the results), and
  `GET /tasks/{id}/files` answers with that for good.
- What happens right after the start (a move taken up again, a task that cannot
  be taken over) may be missed by the channels and the statistics: the queue runs
  before they listen (`cmd/dcd/main.go`). One run of the same set had a delivery
  more than another, so equal rows of `deliveries` are printed once.
- Telegram: dcd asks for new messages with an answer after up to 50 seconds, but
  gives up after 10 without one ("timeout awaiting response headers" in every
  log with a Telegram channel).

### What 2.0 does differently

`<set>.txt` holds the results of 1.5.1, so `run.sh` shows these for 2.0:

- The tasks named under "Where 1.5.1 fails" go on: unfinished data is copied
  between volumes, imported tasks get their private folder and are downloaded,
  a torrent is handed over between volumes, the list of files is complete.
- Only files of the task leave an old temporary folder. What somebody else put
  there (`hers.txt` and a link of `url-down-alice.bin`) stays where it is; 1.5.1
  deleted it with the folder.
- A move that had ended when the NAS went down is told: the events
  `task.completed` and `task.moved` of `url-moved.bin`.
- Imported tasks are guarded, and those of regular users go to their home folder.
- An address in an error is cut to its host (`/accounts`).
- A failed download is out of its engine (`engine_ref` is empty).
- "Moved the partly downloaded files to a private temporary folder" is written
  only for unfinished tasks that had some.
- "The downloaded file was not deleted: something else has its name now" is not
  written: the task is removed at that moment, so nobody sees its log.
- `tz_offset` is that of the NAS here as well: 1.5.1 does not know `TZ=UTC-8`.
- `dc-bt.json` says the same, with its keys in another order.
- The empty folder of a torrent in the temporary folder of the official package
  stays once its data has left it: nothing there is deleted but the task's files.
- The torrent imported into the official temporary folder finds its sources in
  the first round already, and is complete then (0.9.1: `official-half`).
- An empty `health` in the options of a task stays there; it says nothing.
- New: the table `task_extra`, the keys `events_cleaned`, `task_log_cleaned` and
  `schema_minor`, the secret `diag_key`; no `data/import` when it is empty; other
  words in the lines about the start.

### Not covered

- `unstage` (a torrent goes back to being downloaded in place) needs dc-bt
  before 1.1 together with dcd 1.5.1. No package has both.
- An official `.fastresume` that libtorrent accepts: the one here is refused.
