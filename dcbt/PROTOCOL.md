# dc-bt protocol

`dc-bt` is the libtorrent 2.0 torrent engine of Download Center: `.torrent` files
and magnet links. `dcd` starts it, gives it the torrents and the folders for their
data, and decides everything else: which torrents run, where data ends up, who
owns it, what is deleted (`dcd/crates/engine-bt`). `dc-bt` downloads, seeds, and says
what is complete.

This is protocol 2, spoken since `dc-bt` 2.0. No program speaks both it and
protocol 1, that of the versions before.

- [1. Messages](#1-messages)
- [2. What complete means](#2-what-complete-means)
- [3. The numbers and names of files](#3-the-numbers-and-names-of-files)
- [4. Trackers, web seeds and peers](#4-trackers-web-seeds-and-peers)
- [5. Its own files](#5-its-own-files)
- [6. Errors and their texts](#6-errors-and-their-texts)
- [7. The supervisor](#7-the-supervisor)
- [8. Tuning](#8-tuning)
- [9. What it is kept from](#9-what-it-is-kept-from)

## 1. Messages

### The link

The link, the form of messages and the passing of descriptors are those of `dc-dl`
([its section 1](../dcdl/PROTOCOL.md#1-messages)). In short:

- One Unix stream socket at descriptor 0, for the life of the process. First comes
  the filter for system calls (`dccommon/start.h`).
- A 4-byte big-endian length and that many bytes of JSON, at most 1 MiB: an object
  with one member, whose name is the kind.
- Every field is there, in the type named. A missing one, another type and one that
  is not in the table are errors. Nothing has a default. `null` only where a table
  says so.
- Numbers are integers from 0 to 2^53 - 1 unless a table says less. Texts are UTF-8;
  what is not has the wrong bytes replaced by U+FFFD before it is sent.
- Descriptors come with the first byte of their message, never in one `sendmsg` with
  the message before it, and are taken in the order in which they arrive. One too
  few, one too many and `MSG_CTRUNC` break the rules.

What is different, and why:

| | `dc-dl` | `dc-bt` | Why |
|---|---|---|---|
| Descriptors in a message | 1 | up to 2, in the order of the table | `hello` brings a folder and the CA file. As there, how many follows from the kind alone, never from a field |
| What it is given | a file | a folder | libtorrent opens and closes the files of a torrent itself, and keeps only some open |
| State | none; what is lost is sent again | reported as changes with a number | torrents go on for months, and dcd has to know them at any time |
| Its end | at once | after its state is saved, when it is asked to end | resume data |
| Large contents | none | a `.torrent` is a descriptor, lists come in pages | they do not fit into a message |

**Nobody waits for the other to read.** Both sides read at all times. What `dc-bt` has
to send is bounded: for each torrent one entry of `changes`, one `pieces` and one
`complete`, all made when they can be sent, and one answer to each question. dcd has
at most 16 questions open (`list_files`, `list_peers`, `list_trackers`, `info`).

**Descriptors never run out.** dcd has at most 16 messages open that bring one (`read_file`,
`resume_data`, `add`, `info`); with the answer `dc-bt` has closed it, or keeps it as the
folder of a torrent. dcd starts it with a limit of 65,536. `dc-bt` tells libtorrent of fewer,
and answers an `add` for which too few are left with `{"folder": EMFILE}`: one torrent that
does not fit, and not a message whose descriptors the kernel threw away.

| From dcd | Descriptors | Meaning |
|---|---|---|
| `hello` | state folder, CA file | First message |
| `settings` | - | The settings, all of them. The second message, and whenever they change |
| `read_file` | the `.torrent` | Read a torrent; it is not started |
| `read_link` | - | The same with a magnet link |
| `resume_data` | the file | Resume data of another program, for the `add` that follows |
| `add` | the folder | Give the torrent to libtorrent, paused |
| `probe` | - | Only get the metadata of the magnet link |
| `info` | a file to write to | Write the info dictionary into it |
| `set_running`, `set_limits`, `set_files`, `set_sequential`, `set_goal`, `set_trackers`, `set_guard`, `set_path` | - | Change one thing of a torrent |
| `refresh_peers` | - | Look for peers anew |
| `remove` | - | The torrent leaves `dc-bt` |
| `forget` | - | Delete the state of a torrent that is not there |
| `list_files`, `list_peers`, `list_trackers` | - | Questions |
| `tell_all` | - | Say everything again |
| `ping` | - | Are you there? |
| `quit` | - | Save everything and end |

| From dc-bt | Meaning |
|---|---|
| `hello`, `settings`, `read`, `added`, `info`, `refreshed`, `removed`, `forgotten`, `pong` | The answers |
| `metadata` | The metadata of a magnet link is there |
| `changes` | What changed of the torrents |
| `pieces` | Which pieces a torrent has |
| `complete` | Which files are written, for good. Once all that is wanted is there |
| `files`, `peers`, `trackers` | The answers to the questions |

### Handshake

dcd sends `hello` first, and nothing else until the answer is there.

`hello` from dcd has one field, `protocol` = 2. Its descriptors:

1. The folder for the state, opened with `O_RDONLY | O_DIRECTORY`, see
   [section 5](#5-its-own-files).
2. The CA file, made like that of `dc-dl` and for the same reasons a file of root with
   mode 0644 in a folder only root can enter, deleted before it is sent. libtorrent
   gets it as `/proc/self/fd/<n>` (`SSL_CERT_FILE`).

| `hello` from dc-bt | Type | Limit | Meaning |
|---|---|---|---|
| `protocol` | number | | 2 |
| `version` | text | 32 bytes | Of dc-bt |
| `libtorrent` | text | 32 bytes | Its version. The client identity follows from it, so it comes before the settings |
| `ssl` | text | 64 bytes | Of the library |

`protocol` is judged first, as with `dc-dl`: `dc-bt` answers a number other than its own with
its own, and ends. After the answer dcd sends `settings`. The
session of libtorrent only begins with those, so it never listens on a port nobody
chose, and never without the proxy.

`dc-bt` has no torrents then, and dcd sends the ones it wants there. It never starts one
by itself, whatever lies in the state folder. So there is no state to begin with: what
dcd has not added is not there.

`dc-bt --version` prints the versions and ends. `dc-bt --check-resume <resume data>
<.torrent>` says whether resume data fits a torrent, for a person who wants to know. The
tests have `--throw-on <name of an alert>`, where handling the first such alert fails, and
`--most-list <bytes>`, which makes the parts of lists shorter. There are no other options.

#### `settings`

| Field | Type | Limit | Meaning |
|---|---|---|---|
| `listen_from`, `listen_to` | number | 1 to 65535, `listen_from` <= `listen_to` | It listens on the first of these ports that is free, for TCP and uTP, IPv4 and IPv6 |
| `dht` | true/false | | DHT, see [section 4](#dht) |
| `lsd` | true/false | | Local Service Discovery: peers in the same network |
| `pex` | true/false | | Peer exchange. Without it the extension is not there at all |
| `upnp` | true/false | | Have the router forward the port, with UPnP and NAT-PMP |
| `encrypt` | true/false | | Only encrypted connections to peers. Otherwise both kinds |
| `connections` | number | 1 to 65535 | For all torrents together. Never more than half of the descriptors it may have |
| `down`, `up` | number | 2^31 - 1 | Bytes per second for all together, 0 = no limit |
| `peer_id` | text | 20 bytes | What peer ids begin with. dcd sends that of libtorrent itself, unless another one was chosen |
| `user_agent` | text | 256 bytes | What trackers and web seeds see, the same way |
| `memory` | `"low"` or `"normal"` | | See [section 8](#8-tuning) |
| `proxy` | `null` or see below | | `null` = none |
| `dht_nodes` | `null` or list of texts, `host:port` | 100 | Where DHT begins, for tests; `null` = the public ones that are built in |

| Field of `proxy` | Type | Limit | Meaning |
|---|---|---|---|
| `type` | `"http"` or `"socks5"` | | |
| `host` | text | 255 bytes | May only be empty with `force` |
| `port` | number | 1 to 65535, or 0 without `host` | |
| `user`, `password` | text | 1024 bytes | Empty `user`: no login |
| `hostnames` | true/false | | The proxy looks names up, not the NAS |
| `peers` | true/false | | Connections to peers go through it. Only SOCKS5 carries them |
| `trackers` | true/false | | Announces go through it |
| `force` | true/false | | Nothing goes out in another way |

With `force` there are no connections from outside, no forwarding, no local discovery, no uTP
and no DHT, since UDP can go past a proxy. Trackers and web seeds go through it whatever
the other fields say, and so do peers when it is SOCKS5 with `peers`; otherwise `dc-bt`
connects to no peer at all. With `force` and an empty `host` everything goes to a port on
the NAS itself where nobody listens, so nothing goes out.

An HTTP proxy carries no UDP. With one there is no uTP, and when trackers go through it
(`trackers` or `force`) those with `udp://` are not asked: libtorrent does not get to know
them, so their names are not looked up either. They are asked again with another proxy.

The answer is `settings` with `result`: `"done"`, `"restart"` or `{"field": name}`.
`"restart"`: nothing was changed, because `pex` or `peer_id` is another one, and these
only count from the start. dcd then has the supervisor start `dc-bt` again.

### A torrent

```
dcd                                 dc-bt
 read_file (5) + .torrent -------->  reads it, starts nothing
             <--------------------- read (5)          files, size, pieces
 add (5) + folder ---------------->
             <--------------------- added (5)         paused
 set_running (5) ----------------->
             <--------------------- pieces (5), changes [5 ...]
             <--------------------- complete (5)      all of these files are written
      dcd links them out, and renames the folder
 set_path (5) -------------------->
 remove (5) ---------------------->  closes the files
             <--------------------- removed (5)       nothing is written any more
```

A torrent has a number, `id`. dcd counts them up from 1 and uses none twice in the life
of a process, also when it adds the same torrent again: what is still under way about
the old one cannot be taken for the new one. The info hash is only named once, when it
is read. An `id` ends with `removed`, or with an answer to `read`, `add` or `probe` that
is a failure. **It ends in no other way**: that a torrent is not mentioned says nothing.

There is no limit to the number of torrents, nor to that of the files of one, except that
libtorrent reads at most 2,000,000 values of a `.torrent`, and 2,500,000 of what peers
send. Each file has at least eight, so one digit for each always fits into a message.

#### `read_file`, `read_link`

| Field | Type | Limit | Meaning |
|---|---|---|---|
| `id` | number | above all before | |
| `infohash` | text | 40 digits, small | The torrent dcd means. The v1 hash, or the first 40 digits of the v2 hash; for a torrent with both, either |
| `magnet` | text | | Only in `read_link`: the link, written anew by dcd from what it read out of the original |

The `.torrent` is a regular file open for reading, at most 64 MiB; it is read from the
beginning, whatever its position is, and closed.

The answer to both is `read` with `id` and `result`:

| `result` | Meaning |
|---|---|
| `{"torrent": {"files": n, "size": n, "pieces": n, "piece_length": n, "private": true/false}}` | It was read. `files` by the numbers of [section 3](#3-the-numbers-and-names-of-files), `size` is the sum over that list, padding included. `private` is what libtorrent does: any number but 0 |
| `"magnet"` | The link was read, and the list of files is not known |
| `{"other": infohash}` | It is another torrent: a link or a file can be written so that two programs read different ones |
| `{"unreadable": text}` | libtorrent does not take it, or `a path is too long`: longer than 4075 bytes, with which the system opens nothing in the folder. 512 bytes |
| `{"field": name}` | This field is missing, not known, of another type, or has a value that is not allowed |

Between `read` and `add` dcd can ask for the files (`list_files`): their names have to be
known before data that is at the destination already can be linked into the folder. It
need not wait for that: `read_file`, `add` and all that follows can be sent at once, and
when reading fails, `dc-bt` ignores the rest and closes its descriptors. `remove` ends one that
was only read.

#### `resume_data`

`id`, and as its descriptor a regular file, at most 64 MiB, which is read and closed: resume
data that is not `dc-bt`'s own, that of the official package. It comes between `read_…` and
`add`, at most once, and has no answer of its own: until `added` its descriptor counts as
under way. When it is not of any use, or of another torrent, the
`add` goes on as if it had not come, with a line in the log.

#### `add`

| Field | Type | Limit | Meaning |
|---|---|---|---|
| `id` | number | | A torrent that was read |
| `resume` | `"saved"` or `"check"` | | `saved`: go on with the state in the state folder, or with `resume_data` when there is none. `check`: believe neither about what is there, and look at the data in the folder. What was uploaded and downloaded, and how long it has seeded, is taken from the state in both cases, so that a goal does not begin anew |
| `top` | `null` or text | 240 bytes, a single name | What the top folder, or the only file, is called in the folder. `null`: like the torrent. Only for a torrent whose files are known, else `{"field": "top"}` |
| `files` | `"all"` or text | one message | One digit for each file, in the order of their numbers: 0 = not wanted, 1 to 7 = priority, 4 is the ordinary one. At least one has to be wanted; padding files do not count, and it does not matter what is said of them. `"all"`: 4 for each, and the only possibility for a magnet link |
| `trackers` | list of texts | see [section 4](#the-trackers-of-a-torrent) | Besides those of the torrent and of its state |
| `guard` | true/false | | Never connect to the NAS itself, see [section 4](#the-address-guard) |
| `sequential` | true/false | | Download the pieces in their order |
| `down`, `up` | number | 2^31 - 1 | Bytes per second, 0 = no limit |
| `peers` | number | 65535 | Connections, 0 = no limit of its own |
| `goal` | see `set_goal` | | |
| `path` | text | 4096 bytes | Where the folder is, for the record only: see `set_path` |

The descriptor is **the folder**: opened with `O_RDONLY | O_DIRECTORY` (not
`O_PATH`: it is also used to sync the volume). It belongs to root, has the group of `dc-bt`
and mode 0770, and is in a folder that only root can enter. libtorrent gets
`/proc/self/fd/<n>` as its save path. So it does not matter what the folder is called and
whether that changes: dcd can rename it while it is downloaded into, without telling
anybody, and nothing that is put into the old place is ever followed. `dc-bt` checks that
the descriptor is a folder and nothing else; that it is private is dcd's to see to. It
stays open until `removed`.

What is in the folder is made below it by libtorrent: the top folder or the only file, and
`.<infohash>.parts` for the pieces it shares with files that are not wanted.

A torrent is always paused when it was added; `set_running` starts it. With
`"check"` it is checked when it runs, not before. Until then `done` is 0 and nothing is
`complete`.

Trackers and web seeds that must not be asked are taken out before libtorrent hears
of the torrent, also those of the torrent itself and of its resume data
([section 4](#4-trackers-web-seeds-and-peers)).

The answer is `added` with `id` and `result`:

| `result` | Meaning |
|---|---|
| `{"resumed": true/false, "uploaded": n}` | It is there. Whether it goes on with what a state or `resume_data` says is there, and what `uploaded` begins with: 0 without a state |
| `{"same": id}` | This torrent is there already, under that number. Also while that one is still being closed after `remove` |
| `{"folder": errno}` | The descriptor is not a folder, or not one `dc-bt` may read, write and enter, or there is no room for more |
| `{"field": name}` | As in `read` |
| `{"engine": text}` | libtorrent did not take it, or `a path is too long`: below `top`, or in the metadata of a link that came from a state. 512 bytes |

#### `probe`

`id` and `guard`. Looks for the metadata of a magnet link that was read, at once, and does
nothing else: it has no folder, and nothing is written. The answer is `added`, as above.
When the metadata is there, the torrent leaves libtorrent, `metadata` follows, and `dc-bt`
only keeps what it says until `remove`, for `info` and `list_files`.

A probe never becomes a torrent: dcd removes it and adds the torrent under a new number.
`{"same": id}` when libtorrent has it already, as a torrent or for another probe.

An `add` of a torrent that is being probed is not refused. libtorrent keeps a torrent only
once, so the probe leaves it, and gets its `metadata` when the torrent does. While both are
there only the trackers and the guard of the torrent count: nobody can reach the NAS
through the torrent of somebody else by probing it with other trackers. When the torrent is
removed before that, or its `add` fails, the probe ends with `removed`, without having been
asked to. This is the only answer that comes by itself, and only for a probe.

#### `metadata`, `info`

`metadata` has `id` and `torrent` (as in `read`). It comes once for each magnet link, and
right after `added` when the saved state of the torrent has it. The torrent goes on with all
files, or as `set_files` says after that; before that there is nothing to choose, and
`set_files` is not sent.

Metadata that cannot be used (`a path is too long`, or that of a torrent that is there
already) stops the torrent with an `error`. It stays without metadata for dcd, which is not
saved either, and running it again only looks at the same once more. For a probe nothing
comes: it has found nothing.

dcd then asks with `info` (`id`, and as its descriptor an empty regular file open for
writing only) for the info dictionary, and gets it as it came from the peers. The answer
is `info` with `id` and `result`: `{"length": n}` (at most 30 MiB, the limit of
libtorrent) or `{"write": errno}`. dcd reads it, compares its hash with the info hash, and
makes the `.torrent` from it with the trackers it knows itself. So `dc-bt` writes to no
folder but its own and those of the torrents.

#### `set_…`, `refresh_peers`

Each has `id`. None has an answer of its own: what became of it shows in `changes`. dcd
looks at the values before it sends them, so a wrong one is a broken rule here.

| Kind | Fields | Meaning |
|---|---|---|
| `set_running` | `on` | Run or pause. Running also ends an error and tries again |
| `set_limits` | `down`, `up` | As in `add` |
| `set_files` | `files` | As in `add`; at least one file has to be wanted |
| `set_sequential` | `on` | As in `add` |
| `set_goal` | `goal`: `"none"` or `{"ratio": n, "minutes": n}` | When it has seeded enough. `none`: at once, it does not seed. `ratio` in millionths, `minutes` of seeding; 0 = this one does not end it |
| `set_trackers` | `replace`: true/false, `trackers`, `guarded_trackers` | In place of all it has, or besides them. `guarded_trackers`: given by somebody who has to be kept away from the NAS, though the torrent need not be. One that is there already changes to the list it is named in now. With `replace` each is a tier of its own, in the order of the list; otherwise, and for `guarded_trackers`, they are asked with the first ones. New ones are asked at once. The state is saved; the `.torrent` that dcd keeps is dcd's to change |
| `set_guard` | `on` | As in `add`. What the guard held back is used again without it |
| `set_path` | `path` | Where the folder is now. **The text is never opened**: it is put into the saved state as the save path, because versions 1.x start torrents from there. The state is saved at once. dcd sends it after it renamed a folder |

`refresh_peers` (`id`) is answered with `refreshed` (`id`, `done`: true/false), false when
peers are connected.

#### `remove`

`id` and `keep_state` (true/false). The torrent is stopped and its data stays. Its state
file is deleted, or saved once more when the torrent is to come back. `removed` (`id`)
comes when all its files are closed, so that nothing writes to the folder any more, the
descriptor is closed as well, and the state is written or gone. There is no limit of time
in `dc-bt`: with a disk that does not answer it does not come, and dcd may touch nothing
in the folder until it does or the process is gone.

dcd uses the same to move data to another volume: remove with `keep_state`, copy, add with
`"check"`.

For a probe, or a torrent that was only read, there is nothing to save or to delete: its state
is left as it is, whatever `keep_state` says.

A torrent that leaves before libtorrent has looked at the pieces its state speaks of keeps
that state as it was. The same holds when `dc-bt` ends then. (libtorrent would save a state
without any pieces, and all of them would be read again.)

#### `forget`

`infohash`. Deletes the state of a torrent that is not there: a task can end while `dc-bt` does
not have its torrent. For one that is there, or is still being closed, it is a broken rule:
that is what `remove` is for. The answer is `forgotten` with `infohash` and `result`:
`"deleted"`, `"none"` when there was no state, or `"failed"`.

### What dcd hears

#### `changes`

```
{"changes": {"number": 812, "heard": 97, "more": false, "torrents": [{"id": 5, ...}]}}
```

| Field | Type | Meaning |
|---|---|---|
| `number` | number | Counts these messages, from 1 |
| `heard` | number | How many messages of dcd, `hello` included, had been worked off when this was made |
| `more` | true/false | Not all fitted into this one; the rest follows, and only then the picture is whole |
| `torrents` | list | Those that changed, each with all of its fields. Probes and torrents that were only read are never in it |

| Field of a torrent | Type | Meaning |
|---|---|---|
| `id` | number | |
| `state` | text | `metadata` (the list of files is not known), `checking`, `downloading`, `finished` (all that is wanted is there and written), `seeding` (everything is) |
| `paused` | true/false | |
| `goal_reached` | true/false | It has seeded enough, and `dc-bt` paused it. `set_goal` and `set_files` take it back |
| `error` | `null` or see [section 6](#6-errors-and-their-texts) | |
| `wanted`, `done` | number | Bytes of the pieces that the wanted files have a part in, and how many of them are there |
| `uploaded`, `downloaded` | number | Since the torrent was new, resume data included. libtorrent adds up once a second: what came in the last one before a pause or the end can be missing |
| `down`, `up` | number | Bytes per second |
| `peers`, `seeds` | number | Connected |
| `found` | number | Peers that were found for it, see [section 4](#which-peers-are-counted) |
| `copies` | number or `null` | Complete copies among the connected peers, in thousandths. `null`: not known, or it has everything itself |
| `complete_seen` | number or `null` | Unix time at which there was a complete copy, to the minute. `null`: never, or it has everything itself |
| `dht` | true/false | It is announced to DHT, see [section 4](#dht) |
| `dht_peers` | number | Of `found`, those that DHT named |
| `dht_reply` | number or `null` | Unix time at which DHT named a peer the last time, `null` = never |
| `pieces` | number | How many are in `have` of the last `pieces` message |

- **At most one a second** (with all its parts), and none when nothing changed. Changes of
  the same torrent are put together.
- What libtorrent does not report as a change (peers that come and go without a
  transfer, DHT) is compared once a minute. What a peer takes or brings is told within a
  few seconds, also when the peer is gone by then: `dc-bt` asks libtorrent once a second as
  long as anybody is connected, and for 5 seconds after that.
- **After a message about a torrent, it is in the next one, also when nothing changed.**
  dcd remembers how many messages it had sent then; while `heard` is below that, what it
  has of the torrent is from before, and is not used to decide anything.
- `number` goes up by one. A stream loses nothing, so a gap means that one of the
  programs is wrong; dcd then sends `tell_all`, and writes it to the log.

`tell_all` has no fields. Every torrent is then in the following `changes`, with `pieces`
and `complete` before it. No torrent is taken for gone while this lasts, or because of it.

#### `pieces`

`id` and `have`: the pieces it has, in hexadecimal digits, the first piece in the highest
bit; at most 2,097,152 pieces, the limit of libtorrent, so it fits into one message.
Sent when it changed, before the `changes` of the same moment, and with a torrent that
begins with some.

A piece is in it when its hash was right and all of it is in the file (`write` returned, or
it is in the mapped memory of the file). It can therefore be read from there, by a preview
for example. It need not be on the disk.

`torrent_status::pieces` says less than that: a piece gets in there with its hash, while its
blocks can still wait to be written. So `dc-bt` leaves out those that libtorrent still has in
its list of pieces under way (`get_download_queue`). With the last piece of a torrent it
throws that list away, and what was under way then is only added after the flush of
[section 2](#2-what-complete-means). `done` counts the same pieces.

#### `complete`

`id` and `files`: one bit for each file by its number, in the form of `have`. Always all of
them, not only the new ones. What this means is so important that it has
[a section of its own](#2-what-complete-means).

#### Questions

| Question | Fields | Answer |
|---|---|---|
| `list_files` | `id`, `from`: a number | `files`: `id`, `from`, `total`, `files`: `[[number, path, size, done, padding], ...]`, as many as fit into 1 MiB, at least one unless `from` is `total` |
| `list_peers` | `id` | `peers`: `id`, `peers`: at most 2000, and no more than fit into 1 MiB, of `{"ip", "port", "client": 64 bytes, "down", "up", "seed": true/false, "progress": millionths}` |
| `list_trackers` | `id`, `from` | `trackers`: `id`, `from`, `total` (at most 2000), `trackers`: `{"url", "tier", "contacted", "fails", "message": 512 bytes, "seeds": n or null, "leechers": n or null, "updating", "unusable"}`. What they mean is in [section 4](#what-a-tracker-said) |

Names, addresses and messages come from strangers, and one byte can become six in JSON. So
no answer is made as large as its contents: each list ends before the message is full.

When the torrent is gone meanwhile, `removed` is the answer. A question about a torrent
without metadata gets an empty list of files.

`done` in `files` counts bytes whose hash was right. It says nothing about whether they
are written: only `complete` does.

#### `ping`, `pong`

As with `dc-dl`: only `number`. dcd sends one every 10 s while something it asked for has
no answer, and when it is asked how the torrents are, one of them runs, and it has heard
nothing for 30 s. A NAS with nothing to do is not looked at.

### Its end

`quit` has no fields. `dc-bt` stops all torrents, saves the state of each, syncs, and
ends; that is the answer. It takes 30 s at most, then it is killed. `SIGTERM` does the same.

When dcd closes the link instead, or dies, `dc-bt` ends at once and saves nothing. The
state is at most five minutes old then, and never speaks of data that is not there. What
came since is downloaded again, unless dcd adds the torrent with `"check"`.

**Without anything to do it does nothing.** No torrent, or none with a peer: no message in
either direction. Threads of `dc-bt` may only wake up for the network and for the clocks
of libtorrent. The aim is at most 5 a second for `dcd`, `dc-dl` and `dc-bt` together without
torrents, and 20 for `dc-bt` with 50 that seed without peers.

### When the other side breaks a rule

**dcd** believes nothing. Besides form, types and limits these are broken rules: an `id`
that was never given or has ended; an answer nobody asked for, or a second one (`removed`
for a probe is none); a number of files, pieces or bytes that differs from what `read` or
`metadata` said; `done` above `wanted`; bits beyond the last file or piece; pages that do
not continue at `from`; a path that is not relative, or has an empty part, `.`, `..` or a
NUL; `heard` above the messages that were sent, or lower than before. Then dcd closes the
link, writes the rule to the log, kills the process and counts it as a crash. The torrents
are added again with the next one; no task fails for it.

What `read` and `metadata` say is compared with what dcd reads out of the same torrent.
There a difference is not a broken rule but the end of this torrent (an error of its
own task): somebody made it so that two programs read it differently, and it must not
take the others along with each start.

**dc-bt** ends with a line in its log when it cannot read a message, does not know its
kind, or gets one that cannot be meant: anything before `hello`, `add` before `settings`,
a number that was never given, a second `add`, a descriptor too many or too few, a `set_…`
with a wrong field. As with `dc-dl` these are not broken rules:

- A `read_file`, `read_link`, `add` or `probe` with a wrong field, as long as its `id` can be
  given: only that torrent ends, with `{"field": name}`.
- A message for a torrent that has ended: the two crossed. It is ignored, and its
  descriptors are closed.

**What this does not promise.** `complete` is the word of a program that talks to
strangers. One that was taken over can call a file complete that is not, and can go on
changing the files it has open for writing until it ends, also those that were linked out.
dcd checks the kind, owner, size and links of what it links out, never the contents. It
cannot reach other folders than its own through a descriptor: `..` leads to one that only
root can enter, for the folders of torrents as well as for that of its state. When it has
to run as root that does not hold.

## 2. What complete means

dcd gives a file a second name at the destination, and another owner, while it is
seeded. So "complete" has to mean: **all of its contents are written to the file, and
`dc-bt` will not write to it again.**

Nothing that libtorrent says by itself means that. With mapped files it checks a hash on the
blocks in its memory: `piece_finished_alert`, `file_completed_alert`, `torrent_finished_alert`,
the states `finished` and `seeding`, the progress of files and `torrent_status::pieces` can all
come before the last block is in the file. With the last piece it also gives up its list of
blocks that wait to be written. From then on its resume data says that everything is there,
and a write that fails after that changes nothing about it: the torrent goes on seeding
what it does not have. (Tried with writes held back: the resume data
it gives in that moment names all pieces. Who saves that and is killed seeds a file of holes
after the next start.)

A file is reported in this order:

1. All pieces it has a part in are in `torrent_status::pieces`.
2. `dc-bt` calls `flush_cache()`. For libtorrent this is a fence: it runs after all disk jobs
   that were given before, holds back those that come after it, and closes all files
   of the torrent and their writable mappings.
3. `cache_flushed_alert` came, the pieces are still there, and nothing speaks against it: no
   `file_error_alert` and no `alerts_dropped_alert` since step 2, no error that stopped the
   torrent, and no write that failed when it had all pieces, since it was last checked.
   Otherwise it begins anew.

**Resume data goes the same way.** For a torrent that got its last piece, or of which only some
files are wanted, it is asked for after the flush, never before. There is no time after which
`dc-bt` asks for it all the same: with a disk that does not answer the older state stays.

**After a write that failed** libtorrent may believe in pieces that are not there. While it
still has its list of blocks it takes the piece back by itself. Without it, `dc-bt` stops the
torrent with an `error`, saves nothing, and has it checked before it runs again.

This is done when nothing that is wanted is missing any more, each time that happens again
after more files were chosen, and once when a torrent begins with data. Not for each file
that gets complete on the way: the fence holds up the disk jobs of the torrent and closes
its files, and dcd only hands over what is complete as a whole. So the first
`complete` speaks of all wanted files together. The back end of 32-bit machines writes at
once, and the same three steps are right for it.

`complete` does not say that the data would survive a loss of power. For that dcd syncs
the volume before it writes down that the files were handed over.

**What is in it:**

- Only files that are, or were, wanted. The contents of others can be there as well, but
  in `.<infohash>.parts`: they only get into a file of their own when it is chosen, and
  then it is reported after the next fence.
- Files without contents, as soon as they are wanted. dcd makes those at the destination
  by itself and does not look for them in the folder, where a torrent can have put a
  symbolic link in such a place.
- Never padding files. They do not exist on the disk.

**Is it really never written again?** When more files are chosen: no. A piece that a
complete file shares with a neighbour was needed for the file and is there already. The
neighbour's part of it is copied out of `.parts` into the neighbour. Tried with files
that belong to another user: neither their contents nor their dates change, with both back
ends. There are two exceptions, and `dc-bt` has to deal with them:

- **A file that is left out and chosen again.** libtorrent opens it for writing then, even
  when nothing is missing, and the first time sets its size. For a file that belongs to the
  user that is an error (`Permission denied`, the torrent stops), or as root it cuts off what
  the user has appended. So `dc-bt` never tells libtorrent that a complete file is not
  wanted, and works out `wanted` and `done` itself.
- **A check that finds a wrong piece**, because the user changed the file. The bit goes
  out, and libtorrent downloads the piece again, into the same file. When `dc-bt` may not
  write to it, that is an `error` with `access` `"read"`.

A bit that goes out is no order to undo anything: what was linked out belongs to the user.

## 3. The numbers and names of files

**A file has the number that dcd gives it**: its place in the torrent's own list, padding
files counted when they are in that list. That holds for `files`, `complete`, `list_files`
and `error`.

For a torrent with only v2 metadata libtorrent puts padding files between the others and
counts them: dcd's 0, 1, 2, 3 can be libtorrent's 0, 2, 3, 5. `dc-bt` converts, and no
number of libtorrent ever crosses the link. It has libtorrent's list and knows of each
entry whether it is padding, and that a list without v1 metadata has none of its own;
dcd would have to repeat the rule by which libtorrent puts them in, and a mistake would
download another file than the one that was chosen. For all other torrents the numbers are
the same.

**The names are those of libtorrent.** The path in `list_files` is relative to the folder,
begins with `top` when there is one, and is where the file really is. It differs from
what the torrent says in more cases than one would think: bytes that are not UTF-8, control
characters, names above 240 bytes (80 Chinese characters), two files with the same
name, also when only capital letters differ. dcd shows these paths, and uses
them for both ways:

- To link a file out, it opens this path below the folder, without following links.
- Before it links data of the destination in, it asks for them after `read`. With names
  of its own it could put the user's file in the place of another file of the torrent,
  and libtorrent would write that one's contents into it.

`top` replaces the first part of all paths, after equal names were made distinct. It comes
with `add`, so `list_files` before that names the files as if there were none. Only data
of versions before 2.0 needs it: they renamed the top folder in the private folder as
well. Names that resume data has for files are ignored: `top` and the torrent are all that
counts.

## 4. Trackers, web seeds and peers

### The trackers of a torrent

The `.torrent`, the link and the state of a torrent bring as many as somebody liked to
write there. A torrent has at most 2000, the first ones by tier, each at most 4096 bytes
long. `dc-bt` leaves the others out, wherever they come from, and says so in its log, once
for each torrent and without the address. dcd sends none that is longer.

It announces to all trackers in all tiers at once, not to one after the other failed. So
one that is added later is used at once.

`dc-bt` keeps the list itself, and gives libtorrent only those that may be asked. What is
held back (by the guard, or because the proxy cannot carry it) stays with the torrent and
in its state, and is used once it may be. The state does not say which ones came as
`guarded_trackers`: dcd names those again after each `add`, before it runs the torrent.

### The address guard

A torrent with `guard` never connects to the NAS itself: to loopback, link-local,
unspecified, multicast and reserved addresses, and to those that the NAS has, IPv4 also in
its IPv6 form. Other machines in the same network are allowed. It is the rule of the
`guard` of `dc-dl`. dcd sets it for the torrents of everybody who is no administrator, for
what programs add, and for every torrent with the public tracker list.

- **By address:** these addresses are blocked in the IP filter of libtorrent, and only
  torrents with the guard ask that. So trackers, web seeds and peers are looked at after
  their names were resolved.
- **By name:** a proxy that resolves names itself would get past that. So trackers and web
  seeds that name such an address, in any form that the C library reads as one
  (`2130706433`, `0x7f.1`), or `localhost` and what ends in `.localhost`, never get to
  libtorrent. This holds for those of the torrent, of the link, of the state and for those
  that come later.
- **Web seeds with another name** are held back until it was looked up. One that leads to the
  NAS stays so. One that leads nowhere is given to libtorrent, which looks the name up again.
- **Nodes of the DHT** that the torrent, the link or the state names are not used: libtorrent
  asks them without looking at the filter.
- `guarded_trackers` are held to the second rule also when their torrent has no guard.

Of a torrent with the guard 500 web seeds are used, each with an address of 4096 bytes at
most: every one has to be looked up.

`list_trackers` does not name what the guard holds back.

The addresses of the NAS are read again every minute, and when they changed everything is
looked at anew. As long as they cannot be read, any address could be one of them: a
torrent with the guard then connects to nobody, and its web seeds are held back, as are
trackers with an address instead of a name. When they were known before, those stay.

**A tracker proxy on the NAS itself:** libtorrent asks the filter about the address of an
HTTP proxy too, so with `trackers` its addresses are let through, at every port. Its name
is looked up when it is set and every 10 minutes. Web seeds that lead there are held back.
What a proxy reaches is up to the proxy.

### What a tracker said

`list_trackers` tells what libtorrent knows from its announces. Nothing is sent for it.
libtorrent announces from each address it listens on, and for each info hash of the
torrent; a tracker gets one entry for all of these:

| Field | Type | Meaning |
|---|---|---|
| `url` | text | |
| `tier` | number | Up to 255 |
| `contacted` | true/false | An announce was answered, or failed |
| `fails` | number | Failures in a row, the fewest of any address. 0: it answered the last time |
| `message` | text, 512 bytes | When it fails, why: the tracker's own words, or the error. When it works, its warning, if there is one |
| `seeds`, `leechers` | number or `null` | The largest numbers in its answers, `null` = it named none. The NAS itself can be among them, more than once |
| `updating` | true/false | An announce is under way |
| `unusable` | true/false | It is not asked, because an HTTP proxy cannot carry UDP. It then reads like one that failed once, with `an HTTP proxy cannot carry UDP trackers` |

An address from which the tracker cannot be reached at all (loopback, a bridge without a
route) says nothing about the tracker. It only counts when there is no other.

### Announces after a pause or a check

libtorrent tells the trackers that a torrent stopped when it is paused or checked. When it
goes on soon after, the news that it is there again is left out while the announce before
is still under way, and the answer to that one puts the next off by the whole interval of
the tracker, often half an hour. Until then no tracker hands the torrent to anybody.

So 3 seconds after a torrent goes on `dc-bt` looks which of the trackers that heard that
it stopped have not heard of it again, and has libtorrent tell them, no sooner than each
of them allows. While an announce is under way it looks again every 5 seconds, for a
minute at most. After a start with many torrents they are looked at one after another,
five a second.

### DHT

libtorrent looks the first nodes of DHT up once, when DHT starts, and never again when
that fails: when a NAS boots there is often no network yet. `dc-bt` therefore asks how
many nodes there are two minutes after its start and then every 5 minutes. When there are
none it turns DHT off and on again, which looks them up once more, and asks again after 5,
10, 20 and then every 30 minutes. The nodes are saved for the next start
(`session.state`).

When there are nodes for the first time, or again, every running torrent that is not
complete and has no connection asks DHT for peers at once. libtorrent itself would do so
in its next round, up to 15 minutes later.

- `dht` of a torrent: DHT is on, had nodes at the last look, and the torrent is not private.
- `dht_reply`: when DHT named a peer the last time. libtorrent says nothing of a search
  that finds nobody. So `dht` for a while without a new `dht_reply` means that DHT knows
  nobody.

### Which peers are counted

`found` and `dht_peers` count the different addresses, with their port, that were found
for a torrent since its `add`: by DHT, trackers, peer exchange and in the local network,
or by DHT alone. Of either no more than 1000 are counted. Left out are those the filter
refused, those from resume data, and the NAS itself, which DHT and trackers name as well:
every address of its interfaces, every one that others see it under, and its own port at
any address. So another client with the same port is left out too, though it is connected
to like all others.

`refresh_peers` is for a torrent that gets no further: libtorrent gives a peer up after
three failures. When none is connected, all are forgotten, and DHT and the trackers are
asked at once, whatever interval they gave.

## 5. Its own files

The state folder belongs to root. While `dc-bt` runs it has its group and mode 0770, like the
folders of the torrents: the group is all that `dc-bt` needs. So nothing has to be undone
when dcd ends, or is killed. When there is no such account, and `dc-bt` runs as root, the
folders are always root's, with mode 0700. `dc-bt` has a descriptor of it and only names of
files in it: `openat`, `renameat`, `unlinkat`, `O_NOFOLLOW`, no path. Its files have mode
0600.

| File | Contents |
|---|---|
| `<infohash>.resume` | Resume data in the form of libtorrent, as versions 1.x have it |
| `session.state` | The nodes of DHT |
| `<name>.tmp` | While one of them is being written. What is left of these is deleted at the start |

**When it is written.** Only for a torrent that changed, so that nothing keeps the disk of
an idle NAS awake:

- At once when everything that was wanted is there, when the metadata came, after
  `set_files`, `set_trackers` and `set_path`, after an `add` that brought something new,
  and with `remove` and `quit`.
- Otherwise `dc-bt` looks every 5 minutes for what came or was uploaded. How long a
  torrent has seeded is no reason by itself, except every 30 minutes when its goal has
  `minutes`, and once a day.
- `session.state` every 6 hours and at the end, unless DHT has no nodes: older ones are better.

**In which order.** Resume data that names more pieces than the last one did is only
written after the volume of the data was synced. Then all files that wait are written
under their other name, synced, renamed, and the folder is synced. Whatever moment `dc-bt`
or the NAS stops at, saved resume data never speaks of data that is not there. The other
way round there can be pieces it does not know; these are downloaded again. A thread of
its own does this, and nobody waits for it but `remove`, `forget` and `quit`.

**What is in it.** The save path is the text of `path`. `dc-bt` never uses it: it was
`/proc/self/fd/<n>` for the process that wrote it, and that is another folder now. Its
trackers and web seeds are all that the torrent has, those that are held back included.
What dcd says with each `add` (limits, goal, guard) is not taken from it.

**Whose the files are after an upgrade.** Those of versions 1.x belong to root, and `dc-bt`
cannot change what belongs to others. dcd gives them to its account, before the first start
for the state folder, before the first `add` for the folder of a torrent:

- Each is opened below its folder without following links, and changed through that
  descriptor.
- Only regular files with one name, that belong to root or to an account `dc-bt` had before. A
  file with a second name is the user's as well: it stays as it is, and `dc-bt` only reads it.
- The folders become root's with the group of `dc-bt`, mode 0770.

**Versions 1.x** keep their state in another folder, `data/bt`, and this one is `data/bt2`.
A `dc-bt` 1.x runs as root and does what it finds there: `<infohash>.json` starts a torrent
before its daemon says so, and a resume file can give the files of a torrent any path. So
nothing `dc-bt` can write is ever put there. At its start dcd moves the resume files and
`session.state` of 1.x to this folder, and deletes `<infohash>.json`. After going back a
version 1.x finds no state: it reads the data of each torrent once, when it is resumed. The
folders of the torrents are the same for both. A version 1.x makes them private again
before it uses them.

## 6. Errors and their texts

`dc-bt` sends what happened, dcd makes the words, which are stored with the task. The code of a
task that failed with an `error` is `libtorrent`.

`error` in `changes`:

| Field | Type | Meaning |
|---|---|---|
| `text` | text, 512 bytes | The words of libtorrent or of the system |
| `operation` | text, 32 bytes | What libtorrent was doing: `file_open`, `file_write`, `file_read`, ... Empty: not known, or it is an error of `dc-bt` |
| `errno` | number, up to 4095 | 0: not an error of the system |
| `file` | number or `null` | Which file |
| `access` | `null`, `"none"` or `"read"` | Only when permission was refused: whether the file can be read at all. `dc-bt` tries that itself, for libtorrent says the same of both |
| `stopped` | true/false | The torrent was paused. Otherwise it goes on seeding what it has and downloads nothing: the disk is full or read-only, or a file is not its own |

The first error stays until the torrent runs again: when reading fails as well after an
error of writing, only `stopped` changes.

With `stopped` the task fails, with `text`. Without it the task goes on, and dcd writes
one line to its log, since nothing else says why nothing is downloaded any more.

| From dc-bt | In dcd |
|---|---|
| `error`: words of libtorrent or of the system (`No space left on device`, `Permission denied`, ...) | `text` |
| `error`: `the metadata of another torrent`. What a link brought has another info hash | `text` |
| `error`: `the torrent is there already`. Two links, one with each info hash, turned out to be one torrent. The one that was added first goes on | `text` |
| `error`: `a path is too long`. In the metadata of a link | `text` |
| `read`: `unreadable` | `dc-bt: invalid torrent: {text}`, `dc-bt: invalid magnet: {text}` |
| `read`: `other`, and numbers that differ from what dcd read | `dc-bt: the engine read another info hash` |
| `added`: `same` | `dc-bt: the torrent is there already` |
| `added`: `folder` | `dc-bt: the folder: {words for the errno}` |
| `added`: `engine` | `dc-bt: {text}` |
| `read`, `added`: `field` | `dc-bt: bad {name}` |
| `forgotten`: `failed` | `dc-bt: the state of the torrent cannot be deleted` |
| `info`: `write` | The words for the errno, in the log. It is tried again, and until then the task has no metadata |
| `trackers`: a `message` with the word `certificate` | `its certificate cannot be verified; the list of trusted certificate authorities on the NAS may be out of date`: OpenSSL has several ways to say it |

dcd finds out by itself:

| Text | From |
|---|---|
| `dc-bt: only torrents and magnet links`, `dc-bt: invalid torrent` | It cannot read it: nothing is sent |
| `dc-bt: more than fits into a message` | The message would have more than 1 MiB: it is not sent |
| `at least one file must be selected` | The choice for `files` has none: nothing is sent |

When `dc-bt` ends by itself no task fails: the torrents are added again to the next one.

## 7. The supervisor

The rules of [`dc-dl`'s section 5](../dcdl/PROTOCOL.md#5-the-supervisor) hold for `dc-bt`
as well. What is different:

| | |
|---|---|
| Runs | Always |
| Work | A question, a message with an answer, or somebody who waits to hear how the torrents are |
| First answer | Within 10 s, doubled with each failure up to 60 s. It is the answers to `hello` and `settings`. A `settings` that is refused with a field is an error of dcd: the program counts as down |
| Asked for a sign of life | Every 10 s while there is work (`ping`) |
| Killed | After 60 s without an answer, or later as long as it uses the processor or the disk, 10 minutes at most. On 32-bit machines libtorrent reads and writes in its only thread, so a disk that sleeps holds it up |
| To end it | `quit`; 30 s |

- dcd has it started again after `"restart"`, for another user agent, and when the first
  port gets below 1024, or is that no more: the capability for it is given at the start.
  (A torrent keeps the peer id it was added with. With a new user agent its trackers would
  hear of two clients.)
- Each life of the program begins without torrents. dcd finds that and adds them again, with
  `"saved"`, as after its own start. Nothing that was heard from an earlier one counts.
- `dc-bt` also ends by itself, after it has saved everything, when libtorrent reports that it
  cannot go on: it stops all torrents then, and would never run them again.

## 8. Tuning

`dc-bt` counts the processors and the memory of the NAS once, when it starts, and writes
to its log what it made of them. On 64-bit machines libtorrent maps files into memory and
has threads for the disk. On 32-bit ones it reads, writes and hashes in its only thread;
there the first table does not apply, and libtorrent's values stay.

| Setting of libtorrent | Value | libtorrent's own |
|---|---|---|
| `hashing_threads` | Half the processors, 1 to 4. One falls behind a fast line on small processors; more take time from the thread that does the network | 1 |
| `max_queued_disk_bytes`: what may wait to be written before peers are read no further | 1 MiB, 2 MiB from 1 GiB of memory on, 4 MiB from 2, 8 MiB from 4, 16 MiB from 8 GiB on | 1 MiB |
| `checking_mem_usage`: what is read ahead in a check, in blocks of 16 KiB | 256, 512 from 2 GiB on, 1024 from 4, 2048 from 8 GiB on | 256 |

On all machines:

- Connections with TCP are never slowed down in favour of uTP (`mixed_mode_algorithm`).
- libtorrent puts no torrent into a queue: dcd decides which ones run.
- Its clock ticks twice a second, and once while there is no torrent.

### Little memory

dcd sends `memory` = `"low"` for a NAS with 1.5 GiB of memory or less, or when the file
`memory_profile` in its data folder says so. Then these count as well:

| Setting of libtorrent | `"low"` | `"normal"` |
|---|---|---|
| `max_peer_recv_buffer_size` | 256 KiB | 2 MiB |
| `send_buffer_watermark` | 128 KiB | 500 KiB |
| `send_socket_buffer_size` | 64 KiB | the system's |
| `max_peerlist_size`, `max_paused_peerlist_size` | 500, 50 | 3000, 1000 |
| `file_pool_size` | 10 | 40 |
| `max_out_request_queue`, `max_allowed_in_request_queue` | 300, 250 | 500, 2000 |
| `connection_speed`: attempts in a second | 10 | 30 |
| `whole_pieces_threshold`, `prioritize_partial_pieces` | 2, true | 20, false |
| `active_checking`: torrents that are checked at once | 1 | 2 |
| `alert_queue_size` | 2000 | 10000 |
| `max_queued_disk_bytes`, `checking_mem_usage` | at most 1 MiB, 256 | the table above |

`"normal"` is what libtorrent has by itself, except `active_checking` (1) and
`alert_queue_size` (2000). The values for `"low"` follow libtorrent's
`min_memory_usage()`. Not taken from there:

- Its queue of 100 alerts: resume data would be lost.
- Its queue for the disk and its send buffer of one block: nothing would be left of the speed.
- Its way past the cache of the system: seeding would read every block from the disk.
- 5 connection attempts a second.
- A receive buffer of a fixed size. A peer sends no more than that in one round trip: with
  64 KiB that is 1.5 MiB/s for one that is 40 ms away. The system enlarges the buffer only
  for a peer that is fast enough to need it. A send buffer fills for every peer, however
  slow it is.

## 9. What it is kept from

`dc-bt` has its own user id, 59996 (59992 in a development instance), no capability but
the one for ports below 1024, and the filter that both engines have. When it has to run as
root, for the same reasons as `dc-dl`
([its section 6](../dcdl/PROTOCOL.md#6-what-it-is-kept-from)), the log says so. It cannot
have the filter of `dc-dl` for files: it makes folders and files (`mkdir`, `open` for
writing), sets their size, and renames and deletes in its state folder.

Refused besides what is refused to both:

- `link`, `chown`, `chmod` of names, extended attributes, dates: dcd does all that.
- Shared memory, semaphores and messages with a number or name, and the priority and
  processors of others.
- Sockets other than Unix (the C library looks up the names of interfaces with one, which
  libtorrent needs), IPv4, IPv6 and netlink (addresses and routes).

Another filter has to be tried with `dc-bt` on all three kinds of machines, for what libtorrent
and the C library call differs between them.

Being another user does not keep a program from much on a NAS, where the volumes are open to
everybody. So dcd gives `dc-bt` a root of its own, in which nothing can be written to:
copies of `/etc/hosts`, `/etc/localtime` and `/etc/resolv.conf`, and `/proc/self`,
`/proc/meminfo`, `/dev/null` and `/dev/urandom`. There is no other name it could open. The
descriptor of a folder leads to what is in that folder, and `..` to the folder itself. It
does not keep the volume from being unmounted, so dcd has one of its own open for as long as
`dc-bt` has the torrent.

Where dcd may not mount anything, as in many containers, the log says that `dc-bt` is not
kept from the files of the NAS. It can then open by name whatever everybody may read or
write, and connect to the Unix sockets of services that let everybody in: the filter sees
the family of a socket and not its address. Unix sockets that are no files (their names
begin with a zero byte) are in reach in any case.

Files that were handed over belong to the user, with mode 0664. `dc-bt` reads them as one
of "the others". When the user closes a file to others, its seeding ends with
`access` `"none"`.
