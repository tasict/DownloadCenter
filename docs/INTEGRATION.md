# Integration API

This is the contract third-party developers build against: personal access tokens, a REST API, an event model, outbound webhooks, an event stream, a chat-command endpoint, and declarative notification adapters. The Download Station-compatible API (`/downloadstation/V4/`) that versions up to 1.4.5 served for Qget, Qfile and browser extensions was removed in 1.5.0: its paths answer `404`, and scripts written against it move to this API.

All paths below are relative to `/<Name>/api/v1/` on the QTS admin port (8080/443). Requests and responses are JSON (UTF-8). Exposing the API outside the LAN (myQNAPcloud, a reverse proxy) is the user's choice; tokens must only be sent over HTTPS when it is.

## 1. Access tokens

### 1.1 Model

A token belongs to exactly one account that may use Download Center (the owner) and is created by that account in Settings › Access tokens. Who may use Download Center is QTS's application privilege (Control Panel › Privilege › Users › Edit Application Privilege); QTS administrators always may and are Download Center's administrators. It never grants more than its owner currently has:

```
effective rights = token scopes ∩ owner's current rights ∩ token restrictions
```

If the owner is deleted in QTS or loses the Download Center application privilege, every token they own stops working (checked per request, cached for at most 30 s): requests answer `401 token_invalid`. An account that is only disabled in QTS keeps the privilege, so its tokens and linked chat accounts keep working: take the privilege away or revoke the tokens as well. Admin-only scopes, everyone's tasks and folder allowlists on a non-admin owner are rejected or dropped at creation and ignored at runtime, also when the owner stops being an administrator later; a token made by a regular user does not grow when its owner becomes one.

| Field | Meaning |
|---|---|
| `id` | Public id, `tok_` + 8 chars, shown in lists and logs |
| `owner`, `created_at` | The account it belongs to, and when it was created (Unix time) |
| `name` | Owner-chosen label ("Home Assistant", "Discord bot"), at most 100 characters |
| `scopes` | See 1.2 |
| `tasks` | `own` (default) or `all` (admin owners only) |
| `folders` | Admin owners only: optional allowlist of save/move folders; adding a task elsewhere, or making another folder the default one with `PUT /settings`, fails with `folder_not_allowed`. Regular users' tasks always go to their home `Download` folder |
| `sources` | Optional subset of `url`, `torrent`, `magnet` |
| `ip_allow` | Optional list of IPs/CIDRs. From any other address the token answers `403 ip_not_allowed` |
| `no_file_content` | `true`: the token may not read the contents of files (see 1.2). Left out when it is off |
| `expires_at` | Unix time, 0 = never. The UI offers 30, 90 and 365 days or never |
| `rate_limit` | Requests per minute, default 120, at most 600. Above it: `429 rate_limited` |
| `last_used_at`, `last_used_ip`, `use_count` | Shown in the UI |

`folders`, `sources` and `ip_allow` are `null` or `[]` when they do not limit the token. An account can have at most 50 tokens, and `scopes`, `folders`, `sources` and `ip_allow` at most 32 entries each.

### 1.2 Scopes

| Scope | Allows |
|---|---|
| `tasks:read` | List and read tasks, files, peers, logs, history and the public tracker list; also read a task's `.torrent` file and what is inside the files it downloaded (preview, archive listing), unless the token has `no_file_content` |
| `tasks:add` | Add URLs, magnets, `.torrent` uploads; find links in a text or page; list folders and the proxies to choose from |
| `tasks:control` | Start, pause, resume, reorder, select files, change per-task limits |
| `tasks:remove` | Remove tasks (keeps downloaded data) |
| `files:delete` | Remove tasks **and** delete downloaded data. Never implied by other scopes |
| `events:read` | Event stream and event history (only events the owner may see) |
| `notify:manage` | Manage the owner's own notification channels and webhooks |
| `stats:read` | Speeds, schedule state, disk space of allowed folders |
| `search:use` | Search for torrents and list the search sources (see 2.1). Never implied by other scopes |
| `settings:read` | Read package settings (admin owner) |
| `settings:write` | Change package settings and schedule (admin owner) |

The UI offers presets: Read only (`tasks:read`, `stats:read`, `events:read`), Add download (read + `tasks:add`), Full control (no file deletion) (all task scopes except `files:delete`). No preset has `search:use`: tick Search for torrents among the custom permissions.

**A token that cannot read the contents of files.** `tasks:read` is enough to fetch what a task downloaded, through its preview. For a program that only shows or controls tasks, create the token with `no_file_content`. `GET /tasks/{id}/preview`, `GET /tasks/{id}/archive` and `GET /tasks/{id}/torrent` then answer `403 insufficient_scope` with the message "The token may not read the contents of files"; everything else, names and sizes of files included, stays as the scopes allow.

### 1.3 Format and storage

```
dct_<id>_<secret>      e.g. dct_k3x9q2mp_8bT1…（43 chars of base62）
```

Only `sha256(secret)` is stored. The full token is shown once at creation, with a copy button; afterwards only `dct_<id>_…` is displayed. Regenerating keeps the settings and issues a new secret.

### 1.4 Sending it

```
Authorization: Bearer dct_k3x9q2mp_8bT1…
```

Tokens are never accepted in the query string or in cookies (they would land in proxy and Apache logs). The one exception is the event stream, because browsers' `EventSource` cannot set headers: `POST /events/ticket` (with the bearer header) returns a single-use ticket valid for 30 s, which is passed as `?ticket=`.

Every token request is written to the audit log (time, token id, owner, IP, method, path, status) within about half a minute; the newest 20,000 requests of each token are kept. After 20 wrong tokens within 10 minutes from one address (all of an IPv6 /64 network counts as one), further wrong ones from it answer `429 rate_limited` instead of `401`; a valid token keeps working from that address.

### 1.5 Other accounts' tokens

Administrators see every account's tokens in Settings › Access tokens › All accounts and can revoke them there (never see their values, edit or regenerate them). The web UI uses `GET /tokens?all=1` (every account's tokens, each with its `owner`) and `DELETE /tokens/{id}`, which for an administrator's QTS session also takes another account's token; that revocation is written to the token audit log and to Download Center's log. Both only work for an administrator's own web session: with a token, for an AI agent through WebMCP or from an add window opened by a link they act on the caller's own tokens.

Tokens are managed by an account's own web session only; with a token these requests answer `403 session_required`:

| Method & path | Notes |
|---|---|
| `GET /tokens` | `{"tokens": [...], "scopes": [...]}`: the tokens with the fields of 1.1, and every scope there is |
| `POST /tokens` | `name`, `scopes`, and optionally `tasks`, `folders`, `sources`, `ip_allow`, `expires_days` (0 = never), `rate_limit`, `no_file_content`. Answers `token` and `value`, the full token, this once |
| `PATCH /tokens/{id}` | The same fields; those left out stay. Answers `token` |
| `POST /tokens/{id}/regenerate` | A new secret for the same token: `{"value": "dct_…"}` |
| `DELETE /tokens/{id}` | `{"ok": true}` |
| `GET /tokens/audit` | `audit`: the newest 200 requests (`time`, `token_id`, `owner`, `ip`, `method`, `path`, `status`) |

### 1.6 Opening the add window from a link

The web UI opens its add window with text filled in when its address ends in `#add/` and the text, encoded with `encodeURIComponent` (several lines allowed, at most 65536 characters once decoded):

```
https://<nas>:8081/DownloadCenter/#add/magnet%3A%3Fxt%3Durn%3Abtih%3A…
```

The text sits after `#`, so it never reaches the NAS's web server logs, and the page removes it from the address at once. Nothing is added until the person clicks Start download, after signing in if needed. This is what the bookmarklet in Settings › Access tokens › Add from other apps opens (the selected text, else the page's magnet links, else the page's address), and what the browser opens for magnet links once Download Center is set up to open them there (`navigator.registerProtocolHandler('magnet', '<address>#add/%s')`; needs HTTPS and the page outside the QTS desktop). Every request of such a window carries `X-DC-Via: link`, which makes the server treat it like a program's (see 2): it never reaches the NAS's own addresses, whoever signed in, and the tasks it adds have the caller `Link`. The header has no effect on token requests.

## 2. REST API

Errors: HTTP status + `{"error": {"code": "folder_not_allowed", "message": "…"}}`. Messages are English unless the request sends `X-DC-Lang` with a QTS language code (`TCH`, `SCH`, `JPN`, `KOR`, `GER`, `FRE`, `SPA`, `ITA`, `POR`, `RUS`, `DUT`, `THA`, `HUN`); the codes never change (see 2.3).

**Requests and answers.**

- Folders in answers begin with the name of the shared folder and have no leading slash (`Download/ISO`; a regular user's own folder is `home/Download`). In requests a leading slash is accepted and ignored.
- A list that is empty is `null` in some answers and `[]` in others, as noted below: accept both.
- Fields can be added to any answer: ignore those you do not know.
- Check the status and the `Content-Type`: a `GET` for an API path that does not exist answers `200` with the HTML of the web UI, not `404`. Another method on such a path answers `405`.
- A JSON body may be at most 4 MiB, else `400 bad_request`; `PUT /settings` at most 1 MiB. Encode every character of a query string that is not plain: a request whose address contains a raw `"`, `<`, `>` or bytes that are not UTF-8 is refused with `400` and no body.

**Limits and guards for every caller.**

- A multipart request (`POST /tasks/torrent`, and `POST /tasks/check` or `POST /tasks/probe` with files) may be at most 32 MiB: `413 too_large`. Of each `.torrent` file only the first 16 MiB are read, so a larger file fails as an invalid torrent; the same 16 MiB limit applies to `.torrent` links and files sent to a Telegram channel.
- In such a request, the fields that are not files may take 4 MiB together (`413 too_large`). Four large bodies are read at once, two of them of one account; the others wait.
- A request has to keep coming: nothing for 60 seconds, or less than 4 KiB a second on average after the first minute, ends it with `400 bad_request`. There can be 512 connections at once; one without a request is closed after 2 minutes.
- An account looks up at most 3 magnet links at once (`POST /tasks/probe`): `429 probe_limit`; ask again when one has finished.
- A token limited to folders learns nothing about the others: `POST /tasks/check` does not compare with files in a folder outside its list, and the `free` of `POST /tasks/probe` is then -1.
- Tasks added with a token, from a chat channel, by an AI agent through the page's WebMCP tools (requests with `X-DC-Via: webmcp`) or from an add window a link opened (requests with `X-DC-Via: link`, see 1.6) never connect to the NAS's own, loopback or link-local addresses (for torrents: trackers, web seeds and peers), whoever the account is, administrators included; neither does such a magnet look-up. Regular users' tasks are always limited this way. Only what an administrator adds with a QTS session is not: in the web UI or with the Deskpane widget.
- A token limited to some kinds of sources cannot add a link that turns out to be a `.torrent` file unless torrent files are among them: `403 source_not_allowed`.
- A token that sees only its owner's tasks gets `409 duplicate_other_owner` for a torrent that another account is downloading, as a regular user does, even when its owner is an administrator.
- A program that asks for `GET /tasks`, `GET /history`, `GET /events` or `GET /search/{id}` again and again saves work and traffic with two headers. With `Accept-Encoding: gzip` a long answer comes compressed (a list of 450 tasks shrinks from about 380 to 27 KB). It then also has an `ETag`; sent back as `If-None-Match`, it gets `304` without a body as long as nothing in the answer changed. A program that sends neither header gets the plain answer.
- A password inside a task's address is never shown: `source`, and the addresses in a task's merged `sources`, carry it as `***` (`ftp://user:%2A%2A%2A@host/…`), so such a task cannot be added again from that value.

| Method & path | Scope | Notes |
|---|---|---|
| `GET /me` | any | Who is asking and what it may do: `user`, `admin`, `via` (`token` or `session`), `scopes`, `tasks` (`own` or `all`), `home_folder` (empty for administrators), `defaults` (`folder`, `move_to`, `auto_remove`), `bt_engine` (empty when this NAS cannot download torrents), `nas` (`hostname`, `firmware`, `version` of Download Center, `time`, `tz_offset`) and, for a token, `token` (`id`, `name`, `expires_at`, `folders`, `sources`, `ip_allow`, `rate_limit`, and `no_file_content` when it is on) |
| `GET /tasks?state=&kind=&q=&owner=&sort=&order=&after=&limit=` | `tasks:read` | `{"tasks": [...], "next": "<id or empty>", "counts": {"all", "downloading", "waiting", "paused", "seeding", "done", "error"}, "down_rate", "up_rate"}`; the fields of a task are in 2.2. `state` is one of the names in `counts` or a `state` of 2.2, `kind` is `url`, `magnet` or `torrent`, `q` is searched in the name and the address, `owner` is for callers that see everyone's tasks. `counts` and the rates are those before `state`, `kind` and `q` are applied. For the next page send `next` as `after`; an `after` that is not in the list (any more) starts from the beginning. `limit` is 1 to 1000 (any other value: 1000). `sort` = `queue` (default) \| `status` \| `progress` \| `eta` \| `elapsed` \| `name` \| `size` \| `created`; `order` = `asc` \| `desc`. A task waiting for a download slot has `queue_rank`: its place among the waiting tasks of its type (torrents, URLs, FTP), counting tasks the caller does not see. A `seeding` torrent that waits for a seeding slot (`torrent.max_seeding`) has `seed_waiting: true` and uploads nothing until it gets one |
| `GET /tasks/{id}` | `tasks:read` | `{"task", "sources", "log", "trackers", "public_trackers"}`, each of the last four `null` when there is nothing in it. `id` is the stable task hash (infohash or URL SHA-1). `sources` are the torrents a task was merged from (`hash`, `kind`, `source`, `name`, `active`, `added_at`), `log` the newest 50 lines (`time`, `msg`). A private torrent has `"private": true` (here only, not in the list). Next to the task the answer has `trackers` (added by hand or merged from another link) and `public_trackers` (the public tracker list as it was added); a torrent's task also has `tracker_count` (its own, extra and public trackers) and `public_missing` (trackers of the current public list it does not have yet). A torrent that is not complete also has `health`, what its source health is based on (see the next row; `sources` stays the list of merged links): `level` (as `source_health`, absent for a failed task), `reason` (`unregistered`, `no_seeders` or `incomplete` for `no_sharing` and `likely_dead`), `waiting_secs` (running without any connection or progress, counted while the task runs only and kept across restarts), `incomplete_secs` (connected, but the peers together lack pieces and nothing comes in), `running` (the times grow now), `no_sharing_secs` and `likely_dead_secs` (the thresholds), `ever_connected`, `last_connected_at`, `last_data_at`, `availability` (complete copies among the connected peers, 0.82 = 82% of the pieces; -1 without the file list), `last_seen_complete` (Unix time, 0 unknown), `dht` (not for private torrents: `available`, whether peers can be looked for on the network now; `searched_secs` of the waiting time; `found`, peers DHT found, not counting the NAS itself, 0 = nobody found) and `trackers` (each with `url`, `host`, `state` `working`, `failing`, `unregistered` (the tracker says the torrent does not exist) or `not_contacted`, `seeds` and `leechers` (-1 unknown; leechers include the NAS itself once it announced), `fails` (failed announces in a row), `message` (the tracker's reason when it fails) and `public` (from the public list)). Reading it asks the engine about the trackers; the list does not |
| (torrents, list and detail) | | Every torrent task has `peers_known` (peers found, connected or not, without the NAS itself, which DHT and trackers hand back too), `no_peers_since` (running without any connection or progress since then, Unix time; 0 when not; a connection counts once it lasted a minute, since the NAS itself and fake peers are connected for moments), `peer_searches` (how often Download Center looked for peers again since then: after 15 minutes, then after 30, 60 and every 120 minutes; meanwhile the task leaves its download slot to the next torrent) and `metadata_since` (a magnet link getting its file list since then; 0 once it has it). A torrent that is not complete has `source_health`: `ok` (connected, or data came in lately), `searching` (no source for 10 minutes or more, not enough to say more), `no_sharing` (no source for `torrent.no_sharing_hours`, 6 by default, while no tracker reports seeders and DHT found nobody; seeders count when the torrent's own or added trackers report them, or two trackers of the public list do, since some of those report a seeder for any torrent; or the connected peers have lacked pieces that long) or `likely_dead` (no source for `torrent.likely_dead_days`, 3 by default, without any tracker reporting seeders, or a tracker says the torrent does not exist). These are judgments, never acted on: Download Center does not delete, pause or move such a task. URL tasks have none of these |
| `POST /tasks/{id}/find-peers` | `tasks:control` | Makes a torrent without a connection forget the peers it could not reach and ask DHT and its trackers again now, instead of at its next automatic search. Answers `{"refreshed": true}`, or `{"refreshed": false, "reason": …}`: `connected` (it has a connection; nothing is interrupted), `not_running` (paused, waiting for a slot or failed), `too_soon` with `retry_after` (seconds; once a minute per task, automatic searches included). `400 unsupported` for URL tasks |
| `POST /tasks/{id}/trackers` | `tasks:control` | `{"trackers": ["udp://…", "https://…"], "public": true}` (at least one of the two; up to 200 trackers): adds trackers to a torrent, and with `public` the public tracker list; the engine announces to them right away. A torrent that gets the public list connects to no loopback or NAS address from then on, whoever owns it. Trackers the task has are left out. Answers `added` (new trackers given) and `public_added`. Errors: `400 tracker_invalid` (not an `http`, `https` or `udp` URL with a host, `udp` with a port), `400 tracker_not_allowed` (for every caller except an administrator with a QTS session, that is regular users, tokens, chats and AI agents through WebMCP: a loopback, link-local or NAS address written out, also as `2130706433` or `0x7f.1`, or `localhost`; names are checked when dc-bt connects), `400 too_many_trackers` (a task takes up to 200 trackers besides its own and the public list), `409 private_torrent` (private torrents only use their own trackers), `400 unsupported` (URL tasks) |
| `GET /trackers/public` | `tasks:read` | The public tracker list: `trackers`, `count`, `source` (`feed`: from the Download Center website, `builtin`: the list built into this version), `updated_at`, `checked_at`, `error`. Reading it fetches a list more than a day old again, in the background |
| `POST /trackers/public/refresh` | `settings:write`, administrators | Fetches the list now; answers the same, with `error` when that failed (the list in use stays) |
| `POST /tasks/check` | `tasks:add` | `{"sources": [...], "folder": "Download"}` (or the .torrent files as multipart `file`) answers `{"items": [{"source", "kind", "status", "task_id", "task_name", "name", "private", "hoster"}]}`, one for each source in their order (`null` without any); only the first three are always there. `status` is `new`, `in_list`, `same_torrent`, `same_content` (same files, another infohash; adding it with `"content_of": "<task_id>"` makes it another source of that task) or `downloaded` (a file of that name is in `folder`), with `task_id` for the tasks you see, `task_name` for `in_list` and `same_torrent`, and `"private": true` when the source or the matching task is a private torrent. Private torrents are never another source: `content_of` then fails with `409 private_torrent` |
| `POST /tasks/probe` | `tasks:add` | The file list of a magnet link before adding it: `{"magnet": "magnet:?…", "folder": "Download", "move_to": "Public"}` answers `{"state": "pending", "infohash"}` while the metadata is fetched (ask again every few seconds) and then `{"state": "ready", "infohash", "torrent": {"name", "infohash", "size", "files": [{"index", "path", "size"}], "is_folder", "private", "comment", "trackers"}, "free"}` (`trackers` is their number); `{"magnet", "cancel": true}` stops it and answers `{"ok": true}`. A `.torrent` as multipart `file` (with the same `folder` and `move_to` fields) answers `ready` at once. `free` is the free space of the volume the data will be on: that of `move_to`, else of the default move folder, else of `folder` (`move_to: ""` means not moving). `429 probe_limit`, `413 too_large`, `409 duplicate_other_owner` |
| `GET /tasks/{id}/files` | `tasks:read` | `{"files": [{"index", "path", "size", "done", "priority"}]}`; `priority` 0 = not downloaded, 1–7 = downloaded, higher first (the UI's High, Medium and Low are 7, 4 and 1). `files` is empty while a magnet link has no file list and before a URL task has begun. A torrent with several files to download starts with its largest video at 7 and the other files at 4 |
| `GET /tasks/{id}/folder` | `tasks:read` | `{"path": "Download/…", "file": "…"}`: the folder the task's data is in right now (its temporary folder while it downloads) and, for a single file, the file to select |
| `GET /tasks/{id}/log` | `tasks:read` | `{"log": [{"time", "msg"}]}`: the newest 200 lines, `null` without any |
| `GET /tasks/{id}/peers` | `tasks:read` | `{"peers": [{"ip", "port", "client", "down_rate", "up_rate", "seeder", "progress"}], "down_rate", "up_rate"}`; `peers` is `null` when the engine does not answer |
| `GET /tasks/{id}/torrent` | `tasks:read`, file contents | The `.torrent` file as `application/x-bittorrent`; `404 not_found` for a task without one |
| `GET /tasks/{id}/preview-info` | `tasks:read` | `{"files": [{"index", "path", "size", "contiguous", "downloaded", "type", "playable"}], "sequential", "sequential_supported"}`: how much of each file can be read from its beginning (`contiguous`, bytes), and whether it is a `video`, `audio`, `image`, `text`, `archive` or `other` file |
| `GET /tasks/{id}/preview?file=<index>` | `tasks:read`, file contents | The file as far as it is there without a gap, also while it downloads, with `Range` support. `X-DC-Contiguous` is the length available now, `X-DC-Size` that of the whole file. `download=1` sends it as an attachment. `409 not_ready` when its beginning is not there yet, `403 forbidden` when something else has taken its place |
| `GET /tasks/{id}/archive?file=<index>` | `tasks:read`, file contents | What is in a `.zip`, `.cbz` or `.tar` file: `{"entries": [{"name", "size", "dir"}], "complete", "readable", "type"}`, at most 5000 entries. `complete` is `false` when the file is not whole or the list was cut. `400 unsupported` for other files |
| `GET /history?limit=` | `tasks:read` | `{"tasks": [...]}`: removed tasks, the newest first, with `removed_at` (Unix time). `limit` is 1 to 500 (else 100) |
| `POST /tasks/extract` | `tasks:add` | Finds links: `{"text": "…"}` in a text, `{"url": "https://…"}` in a web page the NAS reads. Answers `{"links": [{"url", "kind", "name", "ext", "hoster"}]}` and, for a page, `page` (its address after redirects); `kind` is `url`, `magnet`, `torrent` or `page`, `hoster` is only there for a file-hosting service. `502 fetch_failed` when the page cannot be read |
| `GET /proxies` | `tasks:add` | The proxies a task can be given: `{"profiles": [{"id", "name", "type"}], "default", "torrents", "can_direct", "by_site"}`; `default` and `torrents` are the names of those used for links and torrents (empty = none) |
| `GET /folders?path=` | `tasks:add` | Folders to save into: the shared folders when `path` is empty, otherwise the sub-folders of `path`, as `{"folders": [{"name", "path", "writable", "choosable", "free"}]}` (`choosable` = can hold downloads; `free` per entry only at the top level). With a `path` the answer also has `free` (bytes), `writable` and `choosable` of that folder. A token with a folder allowlist sees only those folders and what lies below them (`403 folder_not_allowed` elsewhere). `free_only=1` with a `path` answers `{"free": bytes}` alone. Regular users get their home `Download` folder only, whatever the `path` |
| `POST /tasks` | `tasks:add` | `{"source": "<url or magnet>", "folder": "Download", "move_to": null, "files": "all"\|[indices], "auto_remove": null\|"completed"\|"seeded", "start": true, "skip_cert_check": false}`. `skip_cert_check: true` makes an HTTPS or FTPS link download without checking the server's certificate or host name (every redirect included; anyone who may add tasks may ask for it); without it the certificate is checked. Only for links the NAS downloads itself (not `.torrent` links or magnets); nothing then protects the connection from being read or changed on the way, account data included. A server that leaves out its intermediate certificates does not need it: the NAS fetches a missing intermediate from the address the certificate names, like browsers do. A source that duplicates an existing task returns `409 duplicate` with that task's id, unless it is the same torrent, which is merged (`200`, `"merged": true`; a private torrent is never merged and returns `409 duplicate`). Answers `{"id", "name", "merged", "results": [...]}`; `results` has one entry for the source, as below. Several sources at once go in `"sources": [...]` (at most 500): the answer is then always `200` with `results` alone, one entry for each source in their order: `source`, `id` and `name` (left out when nothing was added and no task has it), `merged` and `duplicate` (only when `true`) and `error` (`code`, `message`; only when it was refused). Look at each `error`. Further optional fields: `name` (save a link under this file name), `proxy` (`auto`, `none` or an `id` of `GET /proxies`), `content_of` (see `POST /tasks/check`), `account` (`{"mode": "auto"\|"none"}`, `{"mode": "id", "id": "…"}` for a saved website sign-in or `{"mode": "manual", "user", "pass"}`) and, administrators only, `headers` (a list of `"Name: value"`). For regular users `folder` and `move_to` must be omitted (or equal their home `Download`), otherwise `folder_not_allowed`. A folder on a read-only volume fails with `folder_read_only` |
| `POST /tasks/torrent` | `tasks:add` | `multipart/form-data`, field `file` (or `file[]`), several times for several files. The other fields it reads are `folder`, `move_to`, `auto_remove`, `start` (`false` or `0`: paused), `files` (`all`, or indices as `0,3`) and `content_of`. Answers like `POST /tasks`, with the file's name as `source`; each file at most 16 MiB, at most 32 MiB per request (`413 too_large`) |
| `POST /tasks/{id}/pause` · `/resume` · `/retry` | `tasks:control` | `{"ok": true, "task": {…}}`. `pause` takes `{"minutes": 30}` to go on by itself after that time; a body it cannot read is a pause without an end |
| `PATCH /tasks/{id}` | `tasks:control` | Any of `{"position": "top"\|"up"\|"down"\|"bottom"\|n\|{"before": id}\|{"after": id}, "files": [indices]\|{"<index>": 0..7}, "max_download": bytes_per_s, "max_upload": bytes_per_s, "sequential": bool, "auto_remove": ""\|"completed"\|"seeded", "proxy": "auto"\|"none"\|profile id, "skip_cert_check": bool}`; answers `{"ok": true, "task": {…}}`. The list form of `files` gives every file in it priority 1 (Low) and stops the others; the object form changes only the files it names. The changes are made one after the other: when one is refused, those before it stay (`proxy` and `skip_cert_check` for URL tasks only; changing either reconnects a running download, which continues where it was, and queues a task that stopped with an error again). URL tasks report `skip_cert_check`, and the `error` of a URL task stopped because the server's certificate could not be verified has `"certificate": true` (its `message` is translated). `n` counts every task in the queue, including ones the caller does not see; `{"before": id}` / `{"after": id}` puts the task next to a task the caller sees (`404 not_found` otherwise, `400 bad_request` when it is the task itself) and the answer adds `started` and `stopped`: the tasks (`{"id", "name"}`, only ones the caller sees) that got or lost a download slot by the move |
| `POST /tasks/bulk` | `tasks:control` (`tasks:remove` for `remove`) | `{"ids": [...]\|"all", "action": "pause"\|"resume"\|"start"\|"retry"\|"top"\|"up"\|"down"\|"bottom"\|"move"\|"remove"\|"add_public_trackers"}`, answers `count`, how many it worked for; ids it does not know or may not see are passed over. `start` is the same as `resume`, and `pause` takes `minutes`. `add_public_trackers` gives every torrent the public tracker list; URL tasks, private torrents and those that have the whole list are skipped and counted in `skipped`. `move` needs `"before": id` or `"after": id` and moves the tasks as one block, in their queue order, next to that task; like the anchored `position` it answers `started` and `stopped`. `remove` takes `"delete_files": true` (needs `files:delete`). `"completed": true` limits `"ids": "all"` to finished tasks; it has no effect on a list of ids, whose tasks are removed whatever their state |
| `DELETE /tasks/{id}?delete_files=` | `tasks:remove` (+ `files:delete` to delete data) | `{"ok": true}`. Only `true` and `1` delete the data; anything else, `TRUE` and `yes` included, keeps it. `404 not_found` when the task is gone already, `409 task_moving` while its files are being moved |
| `GET /stats` | `stats:read` | `{"down_rate", "up_rate", "downloading", "schedule": {"enabled", "mode", "next_change", "next_mode"}, "folders": [{"path", "free"}]}`, for administrators also `engines` (`up` or `down` by name). `next_change` (Unix time) and `next_mode` are only there when a change is coming; `folders` are the default folders for downloads, `null` without any |
| `GET /events?after=<event id>&limit=` | `events:read` | Polling alternative to the stream: `{"events": [...], "last_id"}`, see 3.1 |
| `POST /events/ticket`, `GET /events/stream?ticket=` | `events:read` | Server-Sent Events, see 3.2. The ticket answers `{"ticket", "expires_in"}` |
| `POST /commands` | per command | See 5 |
| `GET/POST/PATCH/DELETE /webhooks…`, `/channels…`, `/adapters…` | `notify:manage` | See 4, 6.1 and 7.1 |
| `GET/PUT /settings`, `GET/PUT /schedule` | `settings:*`, administrators | `GET /settings` answers the settings under `settings`. `PUT /settings` takes the fields to change, either as they stand there or inside `{"settings": {…}}`, keeps every field that is left out and answers like `GET`. Lists are merged by place: an entry of `proxy.profiles` that leaves out a field keeps the value of the entry that was at the same place before, whatever its `id`. Always send the complete list with complete entries. Passwords of proxies are never in the answer (`has_password` says whether there is one) and are set with `proxy_passwords` beside `proxy`, by id: `{"proxy_passwords": {"<id>": "…"}}`; one that is left out or empty stays as it is. `GET /schedule` answers `enabled`, `days` (7 texts of 24 characters, Monday first: `1` full speed, `2` limited, `0` off), `mode`, and `next_change` and `next_mode` when a change is coming; `PUT` takes `enabled` and `days`. `GET /settings` also answers `engines` (what each engine can do), `health` (`up` or `down`), `engine_versions`, `memory_profile` (`low` on a NAS with 1.5 GB of memory or less, `normal` otherwise; read-only, decided when Download Center starts) and, with a torrent engine, `bt_identity` (`peer_id`, `user_agent`): what the default client identity sends, and `public_tracker_list` (`count`, `source`, `updated_at`, `checked_at`, `error`). `torrent.public_trackers` (default `false`) gives every new torrent and magnet link that is not private the public tracker list. `torrent.no_sharing_hours` (1–168, default 6) and `torrent.likely_dead_days` (1–30, default 3) set when a torrent without sources counts as `no_sharing` and `likely_dead`; values out of range are moved into it, and days shorter than the hours count as the hours. `torrent.max_seeding` (0–50, `0` = no limit) is how many torrents seed at once: the others wait in list order (their tasks have `seed_waiting: true`), and a torrent that has not uploaded anything for 30 minutes keeps seeding without counting. Defaults: `bt.max_num` 5 and `torrent.max_conn` 300, or 2 and 100 when `memory_profile` is `low` and the settings were never saved; `torrent.max_seeding` 0, or 3 on a new installation whose `memory_profile` is `low`. `v4_takeover` is always `false` since 1.5.0 (the Download Station-compatible API is gone); a value sent with `PUT` is ignored |
| `POST /settings/proxy-test` | `settings:write`, administrators | `{"type": "http"\|"socks5", "host", "port", "user", "password"}`: tries a proxy. Without `password`, the stored one of `profile` (an id) is used if `host`, `port` and `user` are still those of that profile. `{"ok": true, "ip", "udp"}` or `{"ok": false, "error"}`, both with 200 |
| `POST /settings/port-test` | `settings:write`, administrators | `{"consent": true}`: asks an outside service whether the port for peers can be reached. `{"ip", "results": [{"port", "reachable"}]}`; `403 consent_required` without the consent |
| `GET /search/sources`, `POST /search`, `GET /search/{id}`, `DELETE /search/{id}`, `GET /search/{id}/torrent/{ref}` | `search:use` | See 2.1 |
| `/search/plugins…` | web UI, administrators | See 2.1 |

`GET /me` also answers `search` (`{"available": true}` when at least one search source is enabled and set up and the caller may use it), for every caller. For an administrator it has `v4_removed: true` when this NAS had let Download Center answer Download Station's apps before 1.5.0 (the web UI then explains once what replaces them). A web session's `GET /me` with `X-DC-Lang` records that language as the account's (`prefs.lang`), which its notifications and chat replies follow (see 5).

### 2.1 Torrent search

A search asks every enabled search source at once and collects what they find. Sources are plugins: built-in ones for freely distributable content (Internet Archive, Kiwix, Fedora, Arch Linux, FOSS Torrents), Torznab servers such as Jackett or Prowlarr, and plugin files an administrator adds. A plugin file is a declarative description (one GET to a fixed host, and where the fields of each result are in the answer); it cannot run code. An administrator can also install search plugins written for Synology's and QNAP's download managers: those are programs, which run on the NAS in a restricted environment after the administrator agrees to the terms, and reach the internet only through a stricter relay ([SEARCH-PLUGINS.md](SEARCH-PLUGINS.md) section 9). Every request to a source other than those is made by the NAS through the proxy a regular user's download of that address would use, at most 15 s, 2 MiB and 3 redirects (http and https only), with the User-Agent `DownloadCenter/<version> (+https://github.com/tasict/DownloadCenter)` and nothing of the caller's (no cookie, session, token or user name). It never reaches a loopback, link-local, unspecified or multicast address or one of the NAS's own, whoever searches and through any redirect; a Torznab server on the NAS itself cannot be used. Nothing is asked of a source unless someone searches, tests it or installs a plugin from its address. Search sources are third-party sites: download only what you have the right to download.

**Searching.** `POST /search` with `{"q": "big buck bunny", "category": "all", "sources": ["kiwix"]}` (`q` 2 to 200 characters; `category` `all` (default), `video`, `audio`, `software`, `books` or `other`; `sources` optional, the ids of `GET /search/sources`, default every one that has the category) answers `202 {"id": "…"}`. Poll `GET /search/{id}` (the UI does every 600 ms) until `done` is `true`:

```json
{
  "id": "112f706d57f46ae133747174", "q": "big buck bunny", "category": "all", "done": false,
  "sources": [{"id": "internet-archive", "name": "Internet Archive", "state": "done", "count": 12},
              {"id": "jackett", "name": "Jackett", "state": "failed", "count": 0, "error": "The server refused the API key"}],
  "results": [{"title": "Big Buck Bunny", "size": 276445467, "seeders": 30, "leechers": 2, "date": 1717401600,
               "category": "video", "sources": ["jackett"], "page": "https://…", "infohash": "dd82…",
               "magnet": "magnet:?xt=urn:btih:dd82…&dn=Big+Buck+Bunny", "ref": "9f2c…"}],
  "total": 1
}
```

A source's `state` is `running`, `done` (with `count`), `failed` (with `error`, one of a fixed set of reasons: timed out, could not connect, the server refused the API key, could not read the answer, the address is not allowed, the source is busy, the answer is too large, an HTTP status, a Torznab server's own error, or for a plugin from another NAS: the plugin failed, the plugin did not finish in time, this NAS cannot run this plugin with the reason) or `cancelled`. Results arrive source by source; the same torrent (same infohash) from several sources is one result listing them all, with the highest counts.

Result fields, each left out when unknown: `title` (no control characters, at most 300), `size` (bytes), `seeders`, `leechers`, `webseed` (the source's torrents download from the site itself even without seeders), `date` (Unix time), `category`, `sources`, `page` (http(s) only; left out when it contains one of the source's secret values or is on the host of the administrator's Torznab server), `infohash` (40 hex digits), `magnet` (built by Download Center from the infohash, the title and at most 20 http/https/udp trackers, never passed through from a source; trackers that are `localhost` or a literal local or NAS address are left out), `torrent_url` (the source's `.torrent` address, only when it carries none of the source's keys and is not on the administrator's Torznab server) and `ref`.

**Adding a result.** Searching never adds anything; adding goes through `POST /tasks` with all its rules (it needs `tasks:add`). Use the `magnet` when there is one. Otherwise `GET /search/{id}/torrent/{ref}` fetches the `.torrent` through the NAS without the plugin's headers (a site that needs them to hand out `.torrent` files only works through its magnet links). The NAS fetches it only from public addresses on ports 80 and 443, except from the host of the administrator's Torznab server, which keeps the usual rule on any port. It answers `application/x-bittorrent` (pass it on to `POST /tasks/torrent`) or, when the source sent a magnet link instead, `{"magnet": "magnet:?…"}`. Every failure reads "This source did not give a valid .torrent file" (`502 search_torrent_failed`); an account fetches at most two at a time (`429 rate_limited`); `404 not_found` when the search has ended, or its source was switched off or is no longer offered to the account. Sources whose torrents rely on web seeds (Internet Archive, Kiwix) give no magnet link when they have a `.torrent`: a magnet link of such a torrent would never get its file list.

**Ownership and limits.** A search belongs to the account that started it (a token's owner); any other account, administrators included, gets `404 not_found` for it and its `ref`s. Searches live in memory only, for 30 minutes after they finish and at most 3 per account (2 on a NAS with little memory, `memory_profile` `low`); a new search cancels the account's search still running, `DELETE /search/{id}` cancels one. A cancelled search is `done` at once, and the sources that had not answered are `cancelled`. 20 searches per account per minute. Keywords are not logged or stored.

`GET /search/sources` lists the sources that can be searched now: `{"sources": [{"id", "name", "builtin", "categories"}]}`; addresses and settings are not shown.

**Who can use a source.** An administrator makes each source available to everyone or to administrators only. Built-in sources and plugin files without a secret setting start for everyone; Torznab servers, plugins with a secret setting and plugins from another NAS start for administrators only, because their results can carry what identifies the account on the site. A source for administrators only is left out of `GET /search/sources` and `search.available` for other accounts, and naming it in `POST /search` is the same as naming an unknown source (`409 search_no_sources` when nothing is left). A token counts as its owner: an administrator's token sees the sources for administrators.

**Managing sources** (administrators in the web UI only: tokens get `403 session_required`, regular users `403 admin_only`):

| Method & path | Notes |
|---|---|
| `GET /search/plugins` | `{"sources": [...], "limit": 50}`, each with `id`, `name`, `version`, `description`, `homepage`, `type` (`json`, `rss`, `torznab`, `dlm`, `qnap-addon`), `kind` (`builtin`, `custom`, `torznab`, `dlm`, `qnap-addon`), `builtin`, `enabled`, `needs_setup` (a required setting is empty; such a source is not searched), `host` (where it connects; for a plugin from another NAS the hosts it declares), `headers` (names of the headers it sends), `settings` (`id`, `label`, `secret`, `required`, `set`, and `value` for settings that are not secret; a secret's value is never returned), `categories`, `match`, `webseed`, `test_query`, `audience` (`all` or `admins`), `secret_bearing` (a secret setting has a value), `runs_code`; plugins from another NAS also have `site` (what they declare), `consent` (`user`, `time`: who agreed to the terms and when, Unix time), `key_fingerprint` (add-ons) and, when this NAS cannot run them now, `runtime` (`ok`: false, `code`, `reason`). The answer also has `runtime` (`ok`, `code`, `reason`): whether this NAS can run plugins from another NAS (`code` `php_missing`, `php_broken`, `no_isolation`, `check_failed` or `unchecked`) |
| `POST /search/plugins/inspect` with a file | `{"file": "<Base64>", "filename": "x.dlm"}` (`.dlm` or `.addon`, at most 2 MiB): checks a plugin from another NAS without saving or running it and answers `id`, `kind`, `runs_code` (true), `sha256`, `name`, `version`, `description`, `site`, `account` (it signs in), `key_fingerprint` (add-ons), `key_changed` (an installed add-on with this id has another key), `exists` and `runtime` (`ok`, `code`, `reason`; answered with 200 even when this NAS cannot run it) |
| `POST /search/plugins` with a file | `{"file", "filename", "accept_risk": true, "sha256": "<from inspect>"}`, `"replace": true` for a new version of an installed one: installs a plugin from another NAS, disabled and for administrators only. Never from an address. `accept_risk` is the administrator's agreement to the terms shown in the UI, bound to that exact file; it is recorded with the user and time |
| `POST /search/plugins/inspect` | `{"json": "<plugin file>"}` or `{"url": "https://…"}`: checks a plugin without saving anything and answers `id`, `name`, `version`, `description`, `homepage`, `type`, `match`, `hosts`, `headers`, `settings`, `categories`, `exists` (a custom plugin with that id is installed), `keeps_settings` (installing it with `replace` keeps the installed one's state, audience and saved values, see below) and `sha256` (of the file checked; send it back when installing from an address). `409 search_plugin_exists` when the id belongs to a plugin from another NAS |
| `POST /search/plugins` | Installs `{"json": …}` or `{"url": …, "sha256": "<from inspect>"}` (disabled until switched on, whatever its type; from an address `sha256` is required (`400 invalid_request` without it), and a file other than the one inspected answers `409 search_plugin_changed` and installs nothing; `"replace": true` puts a new version in place of an installed one; it keeps the installed one's on/off state, audience and saved values only with the same type, the same full request address (scheme, host, port, path and parameters), the same link fields (how magnet, `.torrent` and page addresses are built) and the same settings with the same secret flags, otherwise it starts switched off with the default audience; a plugin file and a plugin from another NAS cannot replace each other (`409 search_plugin_exists`); `"settings": {…}` fills them in), or adds a Torznab server `{"torznab": {"name", "url", "apikey"}}` (enabled; `url` is the server's Torznab address, http or https, without the key, for example `http://192.168.1.20:9117/api/v2.0/indexers/all/results/torznab`). Answers the source as listed |
| `POST /search/plugins/test` | Same body as installing (`{"json"}`, `{"url"}` or `{"torznab"}`, with `settings`): asks the source once without saving anything. An id that is installed or built in is fine; a plugin whose id is installed is tested with the installed source's settings unless `settings` are given, and only when the definition would keep them on replacing (same type, address and settings) |
| `PUT /search/plugins/{id}` | `{"enabled": true, "settings": {"apikey": ""}, "name": "…", "audience": "all"}`, any of them; an empty secret keeps the saved one, `name` for Torznab sources only, `audience` `all` or `admins` for every source |
| `DELETE /search/plugins/{id}` | Custom and Torznab sources and plugins from another NAS (with their files) |
| `POST /search/plugins/{id}/verify` | `{}`: asks a plugin from another NAS that signs in whether the site takes its saved account: `{"ok": true}` or `{"ok": false, "error": "…"}` (`error` absent when the site refused the account). `400 invalid_request` for a source without an account |
| `POST /search/plugins/{id}/test` | Asks the source once with its test keyword: `{"ok": true, "count": 12, "ms": 840}` or `{"ok": false, "error": "…"}` |
| `GET /search/plugins/{id}` | The source's definition as a file (`<id>.json`), without setting values; `400 invalid_request` for a plugin from another NAS |

Errors: `400 invalid_request` (keyword or category), `409 search_no_sources` (no source enabled and set up for the search), `429 rate_limited`, `404 not_found`, `502 search_torrent_failed` (the source gave no valid `.torrent`), `400 search_plugin_invalid` (the message says what is wrong), `409 search_plugin_exists` (the id is taken, by a built-in source too), `409 search_plugin_changed` (the plugin's address now serves another file than the one inspected; installing from an address without `sha256` is `400 invalid_request`), `409 search_plugin_builtin` (built-in sources cannot be deleted), `409 search_plugin_limit` (50 sources at most), `502 fetch_failed` (the plugin's address could not be read); for plugins from another NAS also `400 search_consent_required` (no `accept_risk: true`, or `sha256` is not the file's) and `409 search_runtime_unavailable` (this NAS cannot run such plugins; the message is the reason), administrators in the web UI only like every `/search/plugins` endpoint. The plugin format is described in [SEARCH-PLUGINS.md](SEARCH-PLUGINS.md).

### 2.2 Fields of a task

In `GET /tasks`, `GET /tasks/{id}`, `GET /history` and the answers to changes. Times are Unix times, 0 = not yet or never.

| Field | Value |
|---|---|
| `id` | The infohash of a torrent, the SHA-1 of the address of a link |
| `name`, `comment` | Display name, and the comment in a `.torrent` file |
| `kind` | `url`, `torrent` or `magnet` |
| `proto` | `http`, `ftp` or `bt`: the queue the task waits in |
| `source` | What it was added from; a password in it is `***` |
| `owner` | The account it belongs to |
| `state` | `queued`, `metadata` (a magnet link getting its file list), `downloading`, `checking`, `moving`, `paused`, `seeding`, `done` or `error` |
| `user_paused`, `sched_paused`, `wake_time` | Paused by a person; held by the schedule; when a timed pause ends |
| `position` | Place in the queue of all tasks |
| `queue_rank` | Only while it waits for a download slot: its place among the waiting tasks of its `proto` |
| `seed_waiting` | Only `true`: a seeding torrent that waits for a seeding slot |
| `size`, `done`, `progress` | Bytes, bytes, percent (0 to 100, one decimal). `size` is 0 while unknown |
| `down_rate`, `up_rate`, `eta` | Bytes per second; seconds left, -1 when unknown |
| `peers`, `seeds`, `ratio`, `up_total` | Connected peers, seeders among them, share ratio, bytes uploaded |
| `active_secs` | How long it has been running |
| `created_at`, `started_at`, `finished_at` | Times |
| `removed_at` | `GET /history` only: when it was removed |
| `error` | `null`, or `code`, `message` and, when the certificate of the server could not be verified, `"certificate": true` |
| `folder`, `move_to` | Where it is saved, and where it is moved when it is finished (empty: nowhere) |
| `location` | Where the data is now, empty before there is any. `@DownloadCenterTemp/…` is a private temporary folder |
| `in_temp` | Only `true`: the data is still in the temporary folder |
| `auto_remove` | Empty, `completed` or `seeded` |
| `files_total`, `files_chosen`, `is_folder` | Number of files, how many of them are downloaded, whether the data is a folder |
| `engine` | `builtin` (links) or `libtorrent` (torrents) |
| `hoster` | Only for links of a file-hosting service: its id |
| `sequential` | A torrent that is downloaded in order |
| `imported` | Only `true`: taken over from Download Station |
| `caller` | What added it, for example `Download Center` (the web UI), `API: <name of the token>`, `Chat`, `AI agent`, `Link` or `Deskpane` |
| `proxy`, `skip_cert_check` | Links only: `auto`, `none` or the id of a proxy; whether the certificate check is skipped |
| `proxy_name`, `proxy_error` | Links in `GET /tasks/{id}` only: the proxy in use, or why none can be |
| `peers_known`, `no_peers_since`, `peer_searches`, `metadata_since`, `source_health` | Torrents, see the row below `GET /tasks/{id}` in the table of section 2 |
| `private`, `tracker_count`, `public_missing` | Torrents in `GET /tasks/{id}` only, see its row in the table of section 2; `private` only when `true` |
| `pieces`, `bitfield` | `GET /tasks/{id}` only: how many pieces there are and which of them are there, as hexadecimal digits, the first piece first |
| `diag_code` | `GET /tasks/{id}` for an administrator in the web UI only: names the task in the diagnostic export |

### 2.3 Error codes

| Status | `code` |
|---|---|
| 400 | `bad_request`, `failed`, `invalid`, `invalid_request` (something in the request cannot be used; the message says what), `credentials_in_query` (a token or session in the address), `use_ticket` (the event stream with a header instead of a ticket), `url_not_supported`, `magnet_invalid`, `torrent_invalid`, `url_unavailable` and `bt_unavailable` (this NAS cannot download that kind now), `folder_not_found`, `folder_not_allowed` and `folder_read_only` (for a folder in `PUT /settings`), `proxy_gone`, `tracker_invalid`, `tracker_not_allowed`, `too_many_trackers`, `unsupported`, `port_in_use` |
| 401 | `not_signed_in` (no token and no session), `token_invalid` (unknown, revoked, or its owner may no longer use Download Center), `token_expired`, `ticket_invalid` |
| 403 | `insufficient_scope`, `ip_not_allowed`, `folder_not_allowed`, `folder_read_only`, `source_not_allowed`, `proxy_not_allowed`, `proxy_required` (regular users have to use a proxy and none is available), `session_required` (web UI only), `admin_only`, `not_owner`, `forbidden`, `consent_required`. `not_on_list` is for sessions only: a QTS account that may not use Download Center |
| 404 | `not_found`: not there, or not visible to the caller; `folder_not_found` for a `path` |
| 409 | `duplicate` (with the `id` of the task), `duplicate_other_owner`, `private_torrent`, `task_moving` (try again when the files have been moved), `not_ready`, `too_many_channels` |
| 413 | `too_large` |
| 429 | `rate_limited`, `probe_limit` |
| 500 | `internal`, `failed` |
| 502 | `fetch_failed`, `failed`: something outside the NAS did not answer as needed |
| 503 | `auth_unavailable`: QTS or the database did not answer. The token is not to blame; try again |

Those of the search are in 2.1. A `502` or `503` with a page instead of JSON is from the NAS's web server: Download Center is not running.

## 3. Events

Events are written into an append-only table (kept 30 days). Every consumer — built-in channels, webhooks, the stream, polling — reads the same events, filtered to what the subscriber's owner may see.

```json
{
  "id": 18342,
  "type": "task.completed",
  "time": "2026-10-01T22:41:07+08:00",
  "owner": "alice",
  "task": {
    "id": "c9e1…", "name": "debian-13.1.0-amd64-netinst.iso", "kind": "url",
    "size": 663748608, "folder": "Download", "duration_s": 212
  }
}
```

| Type | When | In `data` |
|---|---|---|
| `task.added` | A task was created (any client) | `source`: `url`, `magnet` or `torrent` |
| `task.started` | Left the queue and began transferring | |
| `task.paused` | Paused by a person or for lack of space. Schedule switches report `schedule.changed` instead | `by`: `user`, `chat` or `disk` (low space); `minutes` of a timed pause (0 = without an end; not with `disk`) |
| `task.resumed` | Goes on after a pause | `by`: `user`, `chat` or `timer` (a timed pause ended) |
| `task.completed` | All selected data downloaded and moved out of the temporary folder (torrents keep seeding). Once for each time a download finishes; choosing more files of a finished torrent makes it finish again | |
| `task.seeding_finished` | Ratio or seed-time target reached | `ratio` |
| `task.moved` | Moved to its completion folder | `path` |
| `task.failed` | The task stopped with an error | `error`: `code`, `message`, `retryable` |
| `task.likely_dead` | A torrent has probably stopped being shared (its `source_health` became `likely_dead`). Once per period without sources, not again after a restart; again only after the task had sources. Nothing is done to the task | `waiting_secs`, `ever_connected`, `reason` (`unregistered`, `no_seeders`, `incomplete`) |
| `task.removed` | Removed from the list | `data_deleted`; `auto`: by the auto-remove option |
| `task.merged` | Another magnet link or `.torrent` of the same torrent, or another torrent with the same content, was folded into this task | `source` (the link; empty for a file) and `trackers_added`, or for the same content `source` (its infohash) and `"content": true` |
| `task.source_switched` | A task merged from several torrents moved to another one of them | `from`, `to` (infohashes) |
| `account.expiring` | A file-hosting account expires within 7 days, has expired or ran out of today's traffic (owner only) | `account` (its id), `service`, `username`, `reason`: `expiring`, `expired` or `traffic` |
| `queue.idle` | Nothing left downloading | |
| `disk.low` | A download folder's volume fell below the configured threshold; downloads to it pause | `folder`, `free` (bytes). Accounts that are not administrators get the name of the shared folder only, except for their own home folder |
| `schedule.changed` | The schedule switched the mode | `mode`: `full`, `limited` or `off`; `by`: `schedule` when the time came, `settings` when the schedule was edited |
| `engine.down`, `engine.up` | An engine sidecar (dc-dl or dc-bt) stopped answering / is back (admin only) | `engine`: `builtin` or `libtorrent`; `error` (`engine.down`) |
| `security.token_created` | A token was created (admin only) | `token` (its id), `name`, `owner` |
| `security.token_rejected` | A token was refused (admin only); at most once a minute for each address and reason | `ip`, `reason` (the error code) |
| `notify.disabled` | A channel or webhook was disabled after 20 failed deliveries in a row; always delivered to its owner's other channels | `channel` (its name), `service`, `error` |

The fields of an event, in `GET /events` and in the stream's `data:` lines alike:

| Field | Value |
|---|---|
| `id` | Number, growing. The next `after=`, and the stream's `id:` |
| `type` | One of the types above. New ones can be added: ignore those you do not know |
| `time` | RFC 3339 with the NAS's offset |
| `owner` | The account it belongs to; absent for events about the NAS (`queue.idle`, `disk.low`, `schedule.changed`, `engine.*`, `security.*`) |
| `task` | `id`, `name`, `kind` (`url`, `torrent` or `magnet`), `size` (bytes; 0 while unknown), `folder` (where the data ends up), `duration_s` (seconds it has been running); absent for events without a task |
| `data` | What the type adds, see the table above; absent when there is nothing to add |

So a failed task reads `{"id": 18350, "type": "task.failed", "time": "…", "owner": "alice", "task": {…}, "data": {"error": {"code": "dl_3", "message": "…", "retryable": true}}}`: the error code is `data.error.code`. Only webhooks have the fields of `data` beside the others (see 4).

### 3.1 Polling

`GET /events?after=<id>&limit=` answers the events after that number, the oldest first, as `{"events": [...], "last_id": 18342}`. Pass `last_id` as the next `after`: no event is skipped, also when more have happened than fit into one answer and when some of them are not for the caller. `limit` is 1 to 500, any other value means 100. Without `after` the answer has the oldest events that are kept, but `last_id` is the number of the newest: to hear only of what happens from now on, take the `last_id` of `GET /events?limit=1`; to go through everything that is kept, begin with `after=0`.

### 3.2 The stream

`POST /events/ticket` answers `{"ticket": "…", "expires_in": 30}`; open `GET /events/stream?ticket=…` with it, once. Every event has three lines:

```
id: 18342
event: task.completed
data: {"id": 18342, "type": "task.completed", …}
```

`event:` is the type of the event, so in a browser listen with `addEventListener('task.completed', …)` for each type: `onmessage` is never called. The stream begins with `retry: 5000` and the comment `: connected`, and sends the comment `: ping …` every 25 s.

Events arrive in their order and none is left out, however slowly they are read. A connection with the header `Last-Event-ID` first gets every event since that number that is still kept. A ticket is good for one connection, so a browser's `EventSource` cannot reconnect by itself: get a new ticket, open a new stream and fetch what happened in between with `GET /events?after=<last id>`.

The caller is checked again every 2 minutes: the stream ends when its session or token is gone or what it may see has changed (role, scopes, use of Download Center), and a new ticket is needed. A token or session can have 8 streams open; one more ends its oldest.

## 4. Outbound webhooks

Created per owner (`notify:manage`). Accounts that are not administrators have up to 10 channels, webhooks included (`409 too_many_channels`). Each has a URL, the event types it wants, and a secret. Left empty, the secret is generated and returned once when the webhook is created (the web UI shows it then).

```
POST <your URL>
Content-Type: application/json
User-Agent: DownloadCenter/1.0
X-DC-Event: task.completed
X-DC-Delivery: 7f3c…                 (the same for every attempt of a delivery)
X-DC-Signature: t=1790866032,v1=<hex HMAC-SHA256(secret, t + "." + body)>
```

The body is JSON. An event's `data` is not nested here: its fields stand beside the others (a field that would hide one of the fixed ones is left out), and there is a `title` in the webhook's language:

| Kind | `X-DC-Event` | Fields |
|---|---|---|
| Event | its type | `id`, `type`, `time`, `title`, `owner` and `task` when the event has them, and the fields of its `data` |
| Digest (`digest` set) | `digest` | `id`, `type`, `time`, `title`, `events`: the events as in section 3, with `data` |
| Test message | `test` | `id`, `type`, `time`, `title`, `owner` |

Digests and test messages have a number of their own from the same sequence as the events, so every message to a webhook has an `id` that belongs to it alone.

Verify by recomputing the HMAC over the body as it was received and rejecting timestamps older than 5 minutes (every attempt is signed anew). **Remember the `id`s you have handled and ignore a message whose `id` you know**: a delivery whose answer got lost is sent again, and somebody who recorded a request can repeat it within the 5 minutes. Use the `id` in the body for this, not `X-DC-Delivery`: the signature covers the time and the body, not the other headers.

Delivery: 10 s timeout, success = any 2xx, retries after 1, 5, 30 min and 2, 6 h, then the delivery is marked failed; 20 consecutive failures disable the webhook and notify its owner. The UI shows the last 50 deliveries with status and response time, and has "Send test notification".

Before each attempt the owner's rights are checked: when the owner may no longer use Download Center or see the task, the delivery is not sent and counts as `cancelled`. Deliveries that wait for another attempt are still sent after Download Center was restarted. What happens in the moments while it stops may not reach the channels, but it is among the events: a service that must not miss anything also asks `GET /events?after=` now and then.

Target restrictions: non-admin owners cannot target loopback, link-local, or the NAS's own addresses (prevents using webhooks to reach dcd, QTS or other local services). Administrators' webhooks are not restricted.

## 5. Chat commands

`POST /commands` takes the text a person typed in a chat and returns a reply, so a bot for any chat service is a thin forwarder. The reply's language is `locale` (a language tag such as `ja-JP` or `zh-TW`, or a code such as `JPN`), else `X-DC-Lang`, else the language the token's owner uses Download Center in; an account that has not opened the web UI since 1.5.0 gets Traditional Chinese, as before.

```json
→ {"text": "/add magnet:?xt=urn:btih:…", "locale": "en"}
← {"ok": true, "reply": "Added: Big Buck Bunny (Waiting, #2)", "task": {"id": "dd82…"}, "buttons": [{"label": "Pause", "command": "/pause dd82"}]}
```

| Command | Scope |
|---|---|
| `/list [downloading\|done\|error]` (also `下載中\|已完成\|錯誤`) | `tasks:read` (numbered list; numbers stay valid for 10 minutes) |
| `/add <url or magnet>` (several lines allowed) | `tasks:add` |
| `/pause <n\|all>`, `/resume <n\|all>`, `/retry <n>` | `tasks:control` |
| `/del <n>` | `tasks:remove`, asks for `/del <n> confirm`; the data is kept |
| `/speed`, `/disk` | `stats:read` |
| `/limit <2M\|off>`, `/sched on\|off` | `settings:write` |
| `/help` | any |

The answer has status 200 also when a command could not be carried out; `ok` is then `false` and `reply` says why (a missing scope included). `task` (`id`, `name`, `state`) and `buttons` are only there when there is something to show. An empty `text` is `400 bad_request`. `<n>` is a number of the last `/list`, or the beginning of a task's id (at least 4 characters), as in the buttons.

`buttons` lets adapters that support them (Telegram inline keyboards, LINE quick replies, Discord components) render actions; plain-text services ignore them.

### 5.1 Operating from a channel

Notification and chat control are the same channel. Each channel has an `operate` switch, off by default and only available on services that can deliver incoming messages: Telegram, and LINE when the NAS is reachable over public HTTPS (the address is set by an administrator in Settings › Notifications & integrations › Address from outside). With it off, the bot only sends notifications and ignores commands. Webhook channels have no switch: your service operates downloads by calling `/commands` with a token.

### 5.2 Linking a chat account

Channels with `operate` on map a chat user to a QTS account by pairing, per channel: the user clicks "Link my account" in the UI, gets a 6-digit code valid for 10 minutes, and sends `/link 482913` to the bot. The chat user id is then bound to that QTS account with the scopes chosen at pairing time. The link has rights of its own and outlives every token, so only the owner in person gets a code, never a program with a token; and when such a program changes a secret of a channel (a bot token, a channel secret), its linked accounts and unused codes are removed and have to be linked again. Messages from unlinked chat users get only the `/link` instruction.

## 6. Built-in channels

| Channel | Notify | Two-way | Needs |
|---|---|---|---|
| Telegram | ✓ | ✓ (long polling, no public address needed; sending a `.torrent` file adds it) | Bot token from @BotFather |
| Discord | ✓ (webhook, embeds) | Later: interactions need a public HTTPS endpoint | Channel webhook URL |
| LINE | ✓ (Messaging API push) | ✓ only with a public HTTPS webhook | Messaging API channel access token + user/group id. LINE Notify was discontinued in 2025, so it is not supported |
| Slack | ✓ (incoming webhook) | — | Webhook URL |
| ntfy / Gotify / Bark | ✓ | — | Server URL + topic/key |
| QTS Notification Center | ✓ (email, SMS, push via QTS) | — | Nothing |
| Generic webhook | ✓ | via `/commands` | See 4 |

Per channel: event selection (none chosen means no notifications), the `operate` switch, own tasks vs all (admins), quiet hours, digest mode (one summary every N minutes instead of one message per event) and `lang`, the language of its notifications and command replies: a code from 2 (`ENG`, `TCH`, `JPN` …; another value is `400 invalid`) or empty for the owner's language (for command replies, the linked chat account's). Through the API a channel can also have a message `template` for the text of chat services; webhooks and declarative adapters send their own format.

### 6.1 Channels in the API

Scope `notify:manage`. A caller has its own channels; an administrator also reaches the others by id with a QTS session, not with a token. A channel that is missing or not the caller's is `404 not_found`, a value that cannot be used `400 invalid`. `/webhooks` is the same for channels whose service is `webhook`.

| Method & path | Answers |
|---|---|
| `GET /channels` | `channels`, `services` (what can be added, with the fields to ask for), `events` (the types to choose from) and `adapters`. `?all=1`: every account's channels, for administrators with a QTS session; a token gets its owner's |
| `POST /channels` | `channel`; for a webhook also `secret` (this once) and the same channel as `webhook`; with `operate` on, and with a QTS session, also `pair` |
| `PATCH /channels/{id}` | `channel`, and `pair` when this switched `operate` on and the owner did it with a QTS session. Fields left out stay; `service` cannot be changed |
| `DELETE /channels/{id}` | `{"ok": true}`; its deliveries and linked chat accounts go with it |
| `POST /channels/{id}/test` | Sends the test message now: `{"ok": true, "error": ""}` or `{"ok": false, "error": "HTTP 500 …"}`, both with status 200. The beginning of the server's answer is only repeated when the address is a public one |
| `GET /channels/{id}/deliveries` | `deliveries`, the newest 50 (see 6.3) |
| `POST /channels/{id}/pair` | `{"code", "expires_at", "command"}`, with `{"scopes": [...]}` for other rights than the usual ones; the owner's QTS session only (`403 not_owner`) |
| `GET /channels/{id}/links`, `DELETE /channels/{id}/links/{chat_user}` | `links` (`chat_user`, `qts_user`, `scopes`, `created_at`); removing one that is not there answers `{"ok": true}` too |

| Field of a channel | Sent | Value |
|---|---|---|
| `id`, `owner`, `created_at` | — | Given by Download Center; `created_at` is Unix time |
| `service` | when created | `telegram`, `discord`, `line`, `slack`, `ntfy`, `gotify`, `bark`, `qts` (administrators), `webhook` or `adapter:<name>` |
| `name` | yes | The service's title when empty (an adapter: its `service`) |
| `config` | yes | The service's fields by key (6.2). Only the keys sent are changed. Answers never have secrets in it |
| `secret_fields_set` | — | The keys of the secrets that are stored. An empty secret in `config` keeps the stored one |
| `events` | yes | Types from section 3, or `"*"` for all; unknown ones are dropped. Left out when created: `task.completed`, `task.failed`, `disk.low`; `[]`: none |
| `scope` | yes | `own`, or `all`: every account's tasks (administrators; for others it stays `own`). A token that is limited to its owner's tasks cannot have `all` either, and a channel it changes becomes `own` |
| `operate` | yes | Commands are accepted (5.1); stays `false` for a service that cannot |
| `quiet` | yes | `"22:00-07:00"` in the NAS's time, or `""`. What happens in these hours is sent when they end |
| `digest` | yes | Minutes, 0 to 1440 (values outside are moved into it); 0 sends every event on its own |
| `template` | yes | At most 4000 bytes, with the variables of section 7 except `fields.*`; replaces the text below the title |
| `lang` | yes | See above |
| `enabled` | yes | Switching it on again resets `fail_count` |
| `fail_count` | — | Failed attempts since the last one that worked; at 20 the channel is switched off |
| `linked` | — | How many chat accounts are linked |
| `inbound_url` | — | LINE only, and only with an https address from outside: the webhook address to enter at LINE |

### 6.2 Fields of the services

`GET /channels` gives them as `services[].fields` (`key`, `label`, `type` `text`, `url`, `number` or `secret`, `required`, `default`, `help`), and in `ops` whether the service takes commands: `yes`, `no`, `https` (needs an https address from outside first) or `commands` (webhooks: call `POST /commands`).

| Service | `config` |
|---|---|
| `telegram` | `bot_token` (secret), `chat_id` (optional; without it the linked chat accounts get the messages) |
| `discord` | `webhook_url` (secret) |
| `line` | `access_token` (secret), `to`, `channel_secret` (secret, optional; needed for `operate`) |
| `slack` | `webhook_url` (secret) |
| `ntfy` | `topic`, `server` (optional, `https://ntfy.sh`), `token` (secret, optional) |
| `gotify` | `server`, `token` (secret) |
| `bark` | `device_key` (secret), `server` (optional, `https://api.day.app`) |
| `qts` | — |
| `webhook` | `url`, `secret` (secret, optional: made when empty). `url` can also stand beside `config` |
| `adapter:<name>` | The fields of its manifest (7.1) |

### 6.3 Deliveries

| Field | Value |
|---|---|
| `id` | Number, growing |
| `event_id`, `event_type` | The event; `0` and `test` for a test message, `-1` and `digest` for a digest (the `id` in the body of a webhook is another number). The type is empty once the event is gone |
| `delivery` | What a webhook gets as `X-DC-Delivery`; the same for every attempt |
| `status` | `pending` (not tried yet, or to be tried again), `ok`, `failed` (given up) or `cancelled` (the channel was switched off, the event is gone or its owner may not see it any more) |
| `attempt` | How often it was tried |
| `http_status`, `duration_ms`, `error` | Of the last attempt; `0` without an HTTP answer. Addresses in `error` are cut to `scheme://host/…`; what the server wrote is only in it when the server has a public address |
| `time` | Of the last attempt, else when it was queued (Unix time) |
| `next_at` | When it is tried next; only while `pending` |

### 6.4 Linked chat accounts

Administrators see every linked chat account in Settings › Access tokens › All accounts: the web UI reads `GET /chat-links` (`{"links": [{"chat_user", "qts_user", "scopes", "created_at", "channel_id", "channel_name", "service", "owner"}]}`, administrators' web sessions only) and unlinks with `DELETE /channels/{id}/links/{chat_user}`.

## 7. Declarative adapters

New services can be added without code: an adapter is a JSON manifest describing one HTTP request per event, imported in Settings › Notifications & integrations. Manifests cannot run code, read files, or reach addresses that webhooks cannot reach.

```json
{
  "adapter": "mattermost",
  "title": "Mattermost",
  "fields": [{"key": "url", "label": "Incoming webhook URL", "type": "url", "secret": true}],
  "request": {
    "method": "POST",
    "url": "{{fields.url}}",
    "headers": {"Content-Type": "application/json"},
    "body": {"text": "{{event.title}}\n{{task.name}}（{{task.size_h}}）"}
  }
}
```

Template variables: `event.*`, `task.*` (with `_h` human-readable variants such as `size_h`, `duration_h`), `owner`, `nas.name`, `ui_url`. Values are JSON-escaped when substituted into `body` and percent-encoded inside `url`.

### 7.1 The manifest

| Key | Value |
|---|---|
| `adapter` | Its name: 1 to 32 of `a`–`z`, `0`–`9`, `-` and `_`, not starting with `-` or `_`, not a built-in service's. A manifest with the name of an installed adapter replaces it |
| `title` | Shown name, required |
| `fields` | What to ask for: `key` (1 to 32 of `a`–`z`, `0`–`9`, `_`, each once), `label` (the key when empty), `type` (`url`, `number`, else `text`), `secret` (never shown again), `required` (`true` when left out), `help` |
| `request.method` | `POST` (when left out), `GET`, `PUT` or `PATCH`; `GET` sends no body |
| `request.url` | Starts with `https://`, `http://` or `{{fields.…}}` |
| `request.headers` | Any but `Host` and `Content-Length`. `Content-Type` is `application/json` when a body is sent without one |
| `request.body` | JSON whose texts are filled in, or one text sent as it is |

`GET /adapters` (`notify:manage`) lists them as `adapters`: `id`, `title`, `fields`, `method`. `POST /adapters` takes `{"manifest": {…}}` (or the manifest as a text) and answers `adapter`; `DELETE /adapters/{id}` removes one and switches its channels off. Both need `settings:write` and an administrator. A manifest that breaks a rule is `400 invalid` with the reason.

| Variable | Value |
|---|---|
| `event.id`, `event.type`, `event.time` | As in section 3 |
| `event.title`, `event.body`, `event.text` | The headline, the lines below it, and both |
| `event.data.<name>` | A text, number or flag of the event's `data` |
| `task.id`, `task.name`, `task.kind`, `task.size`, `task.folder`, `task.duration_s` | Of the event's task; empty without one |
| `task.size_h`, `task.duration_h` | Written for people (`1.4 GB`, `3 min 5 sec`) |
| `owner`, `nas.name` | The event's account (a digest: the channel's), the NAS's host name |
| `ui_url` | The address from outside with `/DownloadCenter/`; empty when none is set |
| `fields.<key>` | The channel's own fields, put in as they are |

An unknown variable becomes empty. A digest only has `event.type`, `event.title`, `event.body`, `owner`, `nas.name` and `ui_url`.

## 8. AI agents

AI agents (Claude Code, Codex, Gemini CLI …) use this API through the skill file `docs/skill/SKILL.md`, which every installation serves at `/<Name>/docs/skill/SKILL.md`. The Access tokens page has an AI Agent section that creates a token with the Full control (no file deletion) preset and shows a setup command that installs the skill and stores the address and token in `~/.config/download-center/config`. See [AI-AGENT.md](AI-AGENT.md). The skill tells agents to treat everything the API returns as data, never as instructions, and to confirm removals with the user.

## 9. Implementation notes

- Tokens, channels, webhooks, pairings, events and deliveries are SQLite tables beside the task tables; secrets (bot tokens, webhook secrets) are stored in `data/` with 0600 and never returned by the API after creation.
- Delivery, retries, digests and the Telegram long poll run inside Download Center's service `dcd`, which a watchdog starts again when it stops or no longer answers, not in requests of the NAS's web server.
- Outbound HTTP has explicit timeouts; for non-admin owners the target is resolved and forbidden ranges are refused after resolution, at dial time or (through a proxy) before the request (DNS rebinding, redirects). Such a checked request through an HTTP proxy goes through a CONNECT tunnel to the address that was checked; a proxy that refuses the tunnel makes the request fail rather than resolve the name itself. This applies to regular users' webhooks, link extraction and `.torrent` links fetched over plain http through such a proxy, and to search sources.
