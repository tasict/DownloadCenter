# Test vectors

What the 1.5.1 daemon, which was written in Go, answers for given inputs, one
file per topic. The present daemon is right when it gives the same outputs, except
where its tests say that and why it differs on purpose. The files were written by
a program that is no longer here (`daemon/cmd/mkvectors`, on the source of
1.5.1); do not edit them.

## Format

Each file is a list with one case per line: `{"name", "input", "output"}` or
`{"name", "input", "error"}`; `name` is there when it says something. `error`
is the English text of the error; `"output": null` is an answer too.

- Object keys are sorted; numbers are JSON numbers of up to 64 bits (do not read
  them as floating point).
- A string that is not UTF-8 is `{"hex": "…"}`; as a key it is `hex:…`.
- `base64` holds files that are not text.
- `…_parts` is input made on the fly, because it is large: a list of
  `{"text": s, "repeat": n}` (s, n times) and `{"files": n}`, the bencoded
  dictionaries `d6:lengthi{i}e4:pathl{len}:f{i}ee` for i from 0 to n-1. The
  case also has the length and the SHA-256 of the whole, to check it by.
- An output that is a string of JSON is meant byte by byte (a request body, an
  answer, a database row).
- Where every language matters the output is an object by language code; ENG is
  the text of the source.
- Where the clock matters the case says what time it is (`now`, `at`, `zone`).

`nas/world.json` is the NAS the path topics are about: the files smb.conf,
passwd and group, the file systems of their own, and the folders, files and
links to make, in this order. The host is called `vectors` and has the
addresses 127.0.0.1, ::1, 10.77.0.1 and fd77::1.

## Topics

| File | What it is about (package, functions) |
| --- | --- |
| url | `core` NormalizeURL, URLHash, KindOfURL, SourceForDisplay, nameFromURL |
| unwrap-link | `core` UnwrapLink: thunder, flashget and qqdl links |
| host-list | `core` hostInList: site and no-proxy lists |
| engine-error | `core` engineError (texts), transient (which are tried again) |
| torrent-parse, safe-name | `torrent` Parse (strict bencode, v1, v2, hybrid), SafeName |
| magnet-parse, magnet-uri | `torrent` ParseMagnet, MagnetURI |
| display-path, resolve-path | `core` DisplayPath, ResolvePath, for an administrator and a user |
| folder-rules, folder-list, folder-names | `core` homes, user trees, volumes, owners; ListFolders, MakeFolder; which names are allowed or hidden |
| work-folder, unique-name, natural-order | `core` workDirFor, torrentPath; `name (n)`; NaturalLess |
| schedule | `core` ScheduleState: mode now, next change |
| queue | `core` one pass of the queue: which tasks run, their limits, their rank |
| rate-history | `core` the 15 minutes of the sparkline |
| task-figures, task-options, task-answer, task-sort | `core`, `api` what a task shows; the options column read and written back; sorting |
| auto-priority, selection | `core` which files come first; file selections and lists |
| source-health, tracker-summary | `core` why a torrent gets nothing; what its trackers say |
| event-visible | `core` Visible |
| settings-load | `core` the settings in force after a start with a stored row, among them the single proxy of 0.9.1; the client identity |
| settings-patch | `api` PUT /settings: what changes, by field |
| proxy-choice | `core` ProxyFor, profileURL |
| json-output, json-input | `api` the bytes of an answer; the rules of reading a body (POST /tasks) |
| core-error | `api` status, code and text of the errors of `core` |
| client-address | `api` ClientIP, FromProxy, the secret file |
| link-extract, preview-type, preview-prefix, archive-list | `api` links of a text or page; content types and headers; what of a file can be read already; the listing of archives |
| widget-queue, widget-format | `api` GET /widget/queue: the whole document per size, language and state; its figures and language choice |
| usage-names | `api` the fixed names usage is counted under |
| i18n-message, i18n-key | `i18n` T and F with the shipped dictionaries, per language |
| i18n-legacy | `i18n` T of messages 1.0.x stored in Traditional Chinese |
| i18n-dictionary, i18n-code | `i18n` the rules of matching; language codes |
| release-version, release-compare, release-sums, release-signature, release-notes, release-feed | `release` all of it; the key pairs in these files were made for them |
| address, address-resolve | `netutil` HostIP, Forbidden, Strict, CheckHost; the same after name resolution |
| proxy-route | `netutil` TransportRule: what a proxy is asked for, byte by byte |
| tracker-address, tracker-list | `trackers` |
| notify-text, notify-format | `notify` title and body per event and language; sizes, durations, rates |
| notify-escape | `notify` escaping for Slack, Discord and headers; addresses cut out of errors |
| notify-send | `notify` the request each service gets, signatures and errors included |
| notify-template, notify-adapter, notify-quiet | `notify` templates; adapter manifests; quiet hours |
| chat-command | `notify` replies to chat commands |
| aria2-control | `engine/dl` parseAria2Control: the progress taken over from versions that used aria2 |
| url-response, url-redirect, url-failure | `engine/dl` file name, web page or not and range of an answer; where a redirect leads; curl codes, HTTP statuses and certificate problems as errors |
| torrent-settings, engine-version | `engine/lt` settingsJSON, levels; what a sidecar's version offers, the client identity |
| token-check, token-address | `auth` checkToken, ipAllowed, countable |
| qts-answer, qts-session-id, qts-privileges | `qts` parseQDoc and what is made of it; PlausibleSID; the lists of `appriv` |
| cookie-file, cookie-header, drive-link | `hosters` parseCookies, cookieHeader, driveLinkOf |
| hoster-failure, hoster-value | `hosters` the services' errors as ours; their loosely typed JSON |
| official-settings | `importer` parseINI, applySettings: ds.conf applied to the default settings |
| installer-script | `update` the script that installs an update |
| log-redaction | `diag` Redactor: lines of a log in the diagnostic export |
| search-plugin, search-settings, search-shape | `search` ParseCustom and Marshal, CheckSettings, sameShape |
| search-request, search-answer | `search` BuildRequest; Results, with the samples of the built-in sources |
| search-result, search-value, search-merge | `search` normalise; numbers, dates, titles, MatchTitle; Merge |

## Good to know

- Go 1.27 writes U+FFFD itself for a byte that is not UTF-8 (older versions
  wrote `\ufffd`), and `<`, `>`, `&`, U+2028 and U+2029 as `\u003c` and so on.
- `task-figures` and others give what the code does, also where that is
  odd: `schedule` has time zones half an hour off, in which the next change is
  reported too late.
- Numbers in an event's data are floating point after they were read from the
  database, so a template prints a large one as `1.073741824e+09`
  (`notify-template`, `event.data.loaded`).
- `queue` leaves out which of two engines is named when both are down, and
  `notify-format` what a rate too large for an integer becomes: Go does not
  say.
- `log-redaction`: an address on the host of a known task keeps its path and
  query (`https://<host>/…<host>/x/y?token=abcd`), because the name of the host
  is replaced before the rule for addresses looks at it.
- In `search-…` a result also has the fields its JSON leaves out: `Torrent`,
  `TorrentSource`, `Trackers`.
- `release-feed` leaves `generated` empty; it is the time of the run.
