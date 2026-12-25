# dc-dl protocol

`dc-dl` is the libcurl transfer engine of Download Center: HTTP, HTTPS
(HTTP/1.1 and HTTP/2), FTP, FTPS, SFTP and SCP. `dcd` starts it, asks it for one
byte range at a time and keeps all download logic: pieces, control files,
connections per task, redirects, retries, the check of addresses, known host
keys (`dcd/crates/engine-dl`). `dc-dl` does the transfer, writes the bytes into the
file it was given and keeps to the rate.

This is protocol 2, spoken since `dc-dl` 2.0. No program speaks both it and
protocol 1, that of the versions before.

- [1. Messages](#1-messages)
- [2. The order of writing](#2-the-order-of-writing)
- [3. SFTP and SCP host keys](#3-sftp-and-scp-host-keys)
- [4. Errors and their texts](#4-errors-and-their-texts)
- [5. The supervisor](#5-the-supervisor)
- [6. What it is kept from](#6-what-it-is-kept-from)

## 1. Messages

### The link

`dc-dl` is born with one connection, a Unix stream socket at descriptor 0. It
lasts as long as the process: when either side closes it, `dc-dl` ends. There is
no socket in the file system and no second connection. Before the first message
the launcher sends the filter for system calls over it (`dccommon/start.h`).

A message is a 4-byte big-endian length and that many bytes of JSON: an object
with exactly one member, whose name is the kind of the message.

```
{"rate": {"task": 4, "rate": 1048576}}
```

The rules for every message, in both directions:

- Every field of the tables below is there, in the type named, whatever its
  value. A missing field, another type (`null` included, where the table does not
  allow it) and a field that is not in the table are errors. Nothing has a default,
  so a new field needs a new version of the protocol.
- Numbers are integers from 0 to 2^53 - 1 unless a table says less.
- Texts are UTF-8. What is not (a header line, a server's message) has the wrong
  bytes replaced by U+FFFD before it is sent.
- A message has at most 1 MiB. dcd never sends a larger one: that transfer fails
  with `bad request`.

One implementation for both engines writes and reads the messages:
`dccommon/messages.h` here, `link.rs` in `dcd/crates/sidecar` there.

**Descriptors.** `hello` and `write` from dcd bring exactly one descriptor,
no other message brings any. It is sent with the first byte of its message, and
the message is not put into one `sendmsg` with the one before it. The receiver
keeps descriptors in the order in which they arrive, and a message that needs one
takes the oldest. They must not be matched by reads: a read can begin in an
earlier message and still deliver the descriptor of a later one. `dc-dl` reads
the link with `recvmsg` only, with room for 16 descriptors. A descriptor that is
missing when its message is complete, one that is left when no unread byte is, and
`MSG_CTRUNC` break the rules. dcd reads without room for descriptors, so the
kernel closes whatever comes.

**Nobody waits for the other to read.** Both sides read at all times, also while
they have something to send. What `dc-dl` has to send is bounded: for each transfer
one `head`, one `shortened` and one `end`, and one `progress` for all of them that
is made when it can be sent.

| From dcd | Descriptor | Meaning |
|---|---|---|
| `hello` | CA file | First message |
| `start` | - | Begin a transfer |
| `write` | data file | The answer to `head`: this is the file, and this the range |
| `shorten` | - | The range is to end earlier |
| `rate` | - | A task has another rate |
| `cancel` | - | End a transfer |
| `ping` | - | Are you there? |

| From dc-dl | Meaning |
|---|---|
| `hello` | The answer to `hello` |
| `head` | What the server answered; the transfer waits |
| `shortened` | Where the range ends now |
| `progress` | What was received and written |
| `end` | A transfer is over, and how |
| `pong` | The answer to `ping` |

### Handshake

dcd sends `hello` first, and nothing else until the answer is there.

| `hello` from dcd | Type | Meaning |
|---|---|---|
| `protocol` | number | 2 |
| `buffers` | number | Bytes all transfers together may hold in memory, 1 MiB to 256 MiB; less on a NAS with little memory. Not counted: the 16 KiB, one block of libcurl, that every transfer always has for itself, so that none ever waits for the others |
| `prefer_chacha` | true/false | Offer ChaCha20-Poly1305 first even when the CPU has AES instructions (for tests) |

Its descriptor is the CA file, open for reading: the certificates (PEM) of all
authorities dcd trusts. They are the system's file, the entries of the system's hashed
folder that have a name made of a hash, and the package's list, which is never put
in place of the system's: an authority the administrator added counts too. With an
empty file no certificate is trusted. `dc-dl` names the file to libcurl as
`/proc/self/fd/<n>`, because libcurl keeps one parsed store for all connections
only for a path, and reads the file again after a day. So the descriptor stays
open, and the file has to be readable for the user of `dc-dl` by its mode: opening
that path asks the file for permission, not the descriptor. A file of root with
mode 0600 does not work, so this is a file of root with mode 0644 in a folder that
only root can enter, deleted before the descriptor is sent. Each `dc-dl` gets a
file of its own.

| `hello` from dc-dl | Type | Limit | Meaning |
|---|---|---|---|
| `protocol` | number | | 2 |
| `version` | text | 32 bytes | Of dc-dl |
| `curl`, `ssl`, `libssh`, `nghttp2` | text | 64 bytes each | Of the libraries |
| `http2` | true/false | | HTTP/2 is there |
| `aes_hw` | true/false | | The CPU has AES instructions |
| `protocols` | list of texts | 32 of 16 bytes | The schemes it takes |

`protocol` is the first field that is judged, before the others: with another
number `dc-dl` answers with its own number and ends, and dcd counts the engine as
broken. There is nothing to agree on.

Without AES instructions (AES-NI and PCLMULQDQ on x86, the ARMv8 AES and PMULL
extensions on ARM; the 32-bit ARM models have neither) TLS offers ChaCha20-Poly1305
first, which is several times faster there; the cipher set stays OpenSSL's default.

`dc-dl --version` prints the versions and ends. There are no other options.

### A transfer

```
dcd                                dc-dl
 start (17) ----------------------->  connects, asks the server
            <----------------------- head (17)       the transfer waits
 write (17) + descriptor ---------->  writes
            <----------------------- progress [17 ...]
 shorten (17) --------------------->
            <----------------------- shortened (17)
            <----------------------- progress [17 ...]
            <----------------------- end (17)        the descriptor is closed
```

What a server sends is only known to be the file, or the right part of it, once
dcd has read the head: a redirect, an error page, another range and another
version of the file all have a body. That is why the file does not come with
`start`.

A transfer has a number, `id`. dcd counts them up from 1 and uses none twice in
the life of a process. A transfer is over with its `end`, which comes exactly once.
At most 256 are open at once; dcd keeps further ones back.

#### `start`

| Field | Type | Limit | Meaning |
|---|---|---|---|
| `id` | number | above all before | The transfer |
| `task` | number | | Transfers with the same number share a rate |
| `rate` | number | | Bytes per second for the task, 0 = no limit. The rate that was named last counts for all its transfers |
| `url` | text | | `http`, `https`, `ftp`, `ftps`, `sftp` or `scp` |
| `head` | true/false | | Only the head (`CURLOPT_NOBODY`). The transfer ends after `head` and takes no `write` |
| `range` | `null` or `{"from": number, "to": number or null}` | 16 TiB | What to ask the server for: from `from` to before `to`, or to the end. `null` asks for no range, which is not the same as from 0. SCP has none |
| `headers` | list of texts | 1000 | HTTP request headers. A line with CR, LF or NUL is an error; dcd leaves such lines out before |
| `ua` | text | not empty | User agent |
| `login` | `null` or `{"user": text, "password": text}` | | HTTP Basic, sent at once; FTP, SFTP and SCP login |
| `proxy` | `null` or text | | `http://`, `socks5://` or `socks5h://`, with the credentials in it; `null` = direct. Any other scheme is an error. Proxies of the environment are never used |
| `connect` | see below | | Where the connection may go |
| `guard` | true/false | | Refuse loopback, link-local, unspecified and multicast addresses and those of the NAS: on every socket and again before every request. With a proxy dcd checks the target instead |
| `chain` | list of texts | 8 of 16 KiB (DER) | Certificates in base64 that may complete a chain; they are never trusted by themselves |
| `skip_cert_check` | true/false | | The certificate and the host name are not checked (HTTPS, FTPS) |
| `host_keys` | list of texts | 1000 | `<type> <base64>`: the keys the host may show (SFTP, SCP), see section 3. Empty: none is known |

The limits only protect the memory of `dc-dl`. Everything else a user may give is
limited by the size of the message alone. The fields are judged in the order of the
table, and the first one that is wrong is named.

libcurl resolves `.` and `..` in the path before it asks for it, and `%2e` counts as a
dot. dcd does the same where it takes the name of the file from the address
(`as_asked` in `answer.rs`): nothing says what was asked for.

`connect` is one of these. That there are none checked is said, never left open:

| Value | Meaning |
|---|---|
| `"any"` | Nothing was checked: libcurl looks the name up, or the proxy does |
| `{"addresses": [...]}` | 1 to 256 addresses without brackets. The transfer goes to one of them and to nothing else, and no name is looked up; `Host`, SNI, the name in the certificate and the host of the key stay those of `url`. Directly and with `socks5://` they are tried as libcurl tries the addresses of a name; `socks5h://`, and every SOCKS proxy for FTP, gets the first. Not with an `http://` proxy |
| `{"tunnel": "address:port"}` | The `http://` proxy is asked for a tunnel to it, for `http` URLs too. An IPv6 address has brackets. Only with an `http://` proxy |

A transfer with addresses or a tunnel never uses a connection that was opened
without them or for others. Redirects are never followed; dcd follows them with a
new transfer. HTTP/2 multiplexing is off: dcd opens several ranges of one file to
get several TCP connections, and with multiplexing they would all share the first
one. Connections to the same server are reused between transfers. Only the time to
connect is limited (30 s).

One server never holds up the transfers of the others: where libcurl and libssh2 wait
for an answer without looking at anything else (the end of an FTP transfer, closing an
SFTP file or an SCP channel), they wait for at most one second and then drop the
connection (`tools/dcdl/*.patch`).

#### `head`

Sent once, before the first byte of the body would be written, or before `end`
when there is no body. When a transfer fails before the first byte of the body,
there is no `head`, only `end`.

| Field | Type | Limit | Meaning |
|---|---|---|---|
| `id` | number | | The transfer |
| `status` | number | 999 | HTTP status or last FTP reply code, 0 = none |
| `headers` | list of texts | 200 of 4096 bytes, 64 KiB in all | The lines of the last response, the status first. Longer lines are cut, further ones dropped. For FTP with `head` the lines libcurl makes up: `Content-Length`, `Last-Modified`, `Accept-ranges` |
| `length` | number or `null` | 2^53 - 1 | Bytes to come, `null` = unknown |
| `time` | number or `null` | | Unix time of the file, `null` = unknown |

The transfer is paused now and stays so until dcd answers, with `write` or
`cancel`. It holds what libcurl had read already, and reads nothing more from the
server. dcd answers at once; there is no limit of time in `dc-dl`.

SFTP and SCP have no status and no lines, but a length; SFTP has a time too.

#### `write`

| Field | Type | Limit | Meaning |
|---|---|---|---|
| `id` | number | | A transfer whose `head` came and that was not answered yet |
| `from` | number | 16 TiB | Where the first byte of the body goes |
| `to` | number | above `from`, 16 TiB | Before which byte the writing ends. When the size is not known: 16 TiB |

The descriptor is the data file, open for writing only, a regular file. `dc-dl` looks
at the access mode and the kind; a file that can be read or appends ends the transfer
with `{"write": 9}` (`EBADF`), one that is not regular with `{"write": 22}`
(`EINVAL`). It is a description of its own, not a copy of the one dcd uses: a copy
would bring dcd's right to read, and share its position.

`dc-dl` writes with `pwrite`, at `from` and after it without gaps, never at `to`
or beyond, and in no other way. When `to` is reached the transfer is `done`. What
the server sends beyond is thrown away with the connection; when it sends no more
than that, the connection is kept for the next range. It never changes the
size of the file otherwise, and has no other file open for writing: the filter for
system calls refuses it both ([section 6](#6-what-it-is-kept-from)).

#### `shorten`, `shortened`

A free connection takes over the second half of the largest range that is running.

| `shorten` | Type | Meaning |
|---|---|---|
| `id` | number | A transfer that got its `write`, and whose last `shorten` was answered |
| `to` | number | The new end; above its `from` and below its present end |

| `shortened` | Type | Meaning |
|---|---|---|
| `id` | number | The transfer |
| `to` | number | Its end from now on: the one asked for, or the old one when it had received more than that already |

The other half begins at the `to` of the answer, not at the one that was asked
for: no two transfers may ever write the same byte. dcd gives nobody that range
before the answer is there. When the transfer ended meanwhile, `end` is the answer.

#### `rate`

| Field | Type | Meaning |
|---|---|---|
| `task` | number | The task |
| `rate` | number | Bytes per second for all its transfers together, 0 = no limit |

It counts at once. A task without a transfer is ignored: the next `start` names
the rate again. `dc-dl` forgets a task with its last transfer.

The rate is that of the bytes written to the file. One clock for all tasks gives
each its share, on a grid of 100 ms, so that all wake the processor together; what a
task cannot use it keeps for the next time only. A share is handed out in whole
portions, a block of 256 KiB or what comes in half a second when that is less, so a
limit does not turn into many small writes. Transfers of a task take turns. A
transfer that waits for its share stops reading from the server once its buffer is
full.

#### `progress`

```
{"progress": [[17, 1572864, 1310720], [18, 65536, 0]]}
```

A list of `[id, received, written]`, for the transfers for which something
changed; at most one such message in 200 ms, none when nothing changed, and none
while an earlier message has not been taken by dcd.

- `received`: bytes of the body taken from libcurl, up to the end of the range.
- `written`: bytes from `from` on, without a gap, for which `pwrite` has returned.
  It does not mean that they are on the disk.

Both only grow, and `written` <= `received` <= `to` - `from`. The difference is in
the buffer: it waits for the disk or for the rate. A transfer that waits for one of
them always has such a difference, and none waits for memory. So when both numbers
are the same and unchanged for 60 seconds, the server sends nothing, and dcd cancels
it.

#### `cancel`

Only `id`. The transfer stops where it is: what is in its buffer is dropped, a
`pwrite` that was begun returns first, the descriptor is closed, and `end` follows
with `"cancelled"`, or with another result when it was over already.

What was written before that counts, also when dcd hears of it only after the
`cancel`: `progress` that is still under way and the numbers of `end` move the plan
on as before, and the control file is saved from it.

#### `end`

| Field | Type | Meaning |
|---|---|---|
| `id` | number | The transfer |
| `received`, `written` | number | As in `progress`, for the last time; 0 without a `write` |
| `result` | see below | How it ended |

It is sent after the last `pwrite` returned and after the descriptor was closed.

| `result` | Fields | Meaning |
|---|---|---|
| `"done"` | | The range is written, or the server ended the body in good order. That can be too early: dcd compares `written` |
| `"cancelled"` | | As dcd asked |
| `"blocked"` | | An address was refused by `guard`, or is none of `addresses` |
| `{"field": name}` | text, 32 bytes | This field of `start` is missing, not known, of another type, or has a value that is not allowed. An address with a scheme other than those above is a wrong `url` |
| `{"write": errno}` | number, 1 to 4095 | `pwrite` failed |
| `{"host_key": {...}}` | `known`: true/false, `name`: text of 1024 bytes, `type`: text of 32 bytes, `key`: base64, 12 KiB | The host showed this key; libcurl looked for it under `name`, without a port. `known` false: it has none of the keys in `host_keys`, and no other of its type either. True: a key of the type is known, and it is another one |
| `{"certificate": {...}}` | `why`, `text`: 512 bytes, `issuer`: `null` or `{"cert": base64 of 16 KiB DER, "urls": list of 4 texts of 1024 bytes}` | The server's certificate was refused. `why` is `incomplete`, `self_signed`, `expired`, `other_host` or `other`. `issuer`: the certificate whose issuer is missing, and where it says that it can be fetched |
| `{"curl": {...}}` | `code`: number, 1 to 999, `text`: 512 bytes, `connect_status`: number, 999 | Everything else: the CURLcode, libcurl's words, and the status an HTTP proxy answered `CONNECT` with, 0 when none was asked |

HTTP error statuses are no failures: they are in `head`.

No result names a host. The host is that of the `url` dcd sent, since nothing is
followed, and what dcd knows itself it does not take from outside.

#### `ping`, `pong`

Only `number`; the answer repeats it. dcd sends one every 10 s while transfers
are open, and the next one only after the answer. It is answered by the loop that
does the transfers, not by the threads that write: a disk that stands still does
not make `dc-dl` look dead.

### Its end

`dc-dl` runs while dcd has transfers for it and 60 s longer. To end it dcd closes
the link. `dc-dl` then ends at once, without `end` for anything: whoever closes the
link has no more use for it. When dcd dies, the kernel closes the link and besides
sends the signal the launcher asked for, so `dc-dl` is gone within 2 s.

A thread in a `pwrite` to a disk that does not answer cannot be ended by anything.
Until such a process is gone, its files count as being written to, and no other
`dc-dl` is started: when a crash or a broken rule coincides with such a disk, all
downloads of URLs wait for it.

A server that makes `dc-dl` crash ends the transfers of all tasks, not only its own,
since one process does them all. The line in the log names the tasks that were open,
and the next start waits longer each time.

### When the other side breaks a rule

**dcd** believes nothing that comes over the link. Besides form, types and
limits these are broken rules: an `id` that was never given or has ended; a second
`head`, or one after `write`; `progress` or `shortened` before `write`; numbers
that shrink, `written` above `received`, or more than the range has; an answer
nobody asked for; an end below the one asked for in `shortened` or above the old
one; a `host_key` for a URL without one. Then dcd closes the link, writes the rule to the
log, kills the process and counts it as a crash: all transfers are over once the
process is gone, bytes reported before are kept, and the next one is started
after the usual wait. No task fails for it.

**dc-dl** ends with a line in its log when it cannot read a message, does not know
its kind, or gets a message that cannot be meant: anything before `hello`, a 257th
transfer, a number that was never started, `write` before `head` or twice, `shorten`
without `write`, a descriptor that is missing or too much. Three things are not
broken rules:

- A `start` with a field that is missing, not known, of another type or with a value
  that is not allowed, as long as its `id` is a number that can be given: only that
  transfer ends, with `{"field": …}` and the name of the first such field. One
  strange task must not take the others along, again after every start. In all other
  messages these are broken rules.
- A message for a transfer that has ended: the two crossed. It is ignored; the
  descriptor of such a `write` is closed.
- `write`, `shorten` or `cancel` after `cancel`: the same.

dcd checks the limits of `start` before it sends one.

**What this does not promise.** `end` says that the descriptor is closed. A `dc-dl`
that was taken over by a server could keep it and go on changing bytes of this one
file until the process ends; it could write outside the range from the beginning.
That holds for a finished file too: the user has it already, and it could still
change under them. That is over when there was no transfer for 60 s, because `dc-dl`
ends then; while others go on it lasts as long as they do. It could also read the
file back, which has the mode 0664, and see what was downloaded. One process does all
transfers, so this holds for the files of all that are open. It cannot change a file
that it was not given. dcd's counting protects the control file from nonsense, not
the content from a program that lies.

## 2. The order of writing

1. libcurl hands over bytes; they go to the buffer of the transfer.
2. They are written with `pwrite`, as far as the rate allows, when a block of 256 KiB
   of the file is full, and at the end. A block that is not full is written 200 ms
   after its first byte at the latest, or once what comes before it is written. A
   transfer has up to four blocks, all of them together no more than `buffers`. The
   writing happens in threads of its own, since a disk that wakes up takes seconds
   and all transfers share one loop: one for each file system that is written to, at
   most 4, or 2 on a NAS with little memory. The writes of one transfer follow each
   other.
3. `written` grows after `pwrite` returned, never before.
4. dcd reads `progress` and moves on its plan: a piece counts when all its bytes are
   within what was written.
5. Every 15 s, and when a task stops, dcd saves:
   1. it copies the bits of the pieces it knows to be written;
   2. it calls `fdatasync` on its own descriptor of the file, which it opened before
      the first `write`. That writes out everything the file has in the cache,
      whoever wrote it, and reports an error of the disk since then;
   3. it writes the control file: a new file, `fdatasync`, rename over the old one.

   So the control file never names a piece that is not on the disk. Pieces that were
   written after step 1 are in the next one.
6. When a file is to be emptied, because the server has another one now, dcd cancels
   all transfers of the task, waits for each `end`, removes the control file and only
   then empties the file.
7. When a file is complete, dcd waits for the `end` of all transfers of the task,
   sets the size and the date, calls `fsync`, and removes the control file. The date
   comes after the last `pwrite`, which would change it.

Pausing and removing a task end the same way: with the `end` of each transfer, or
with the end of the process. Until then the task counts as stopping, its folder is
left alone, and it cannot be started again. There is no limit of time after which
that is assumed.

When dcd and `dc-dl` are killed at once, step 5 is what counts: the next dcd takes
over what the last control file names, and nothing else.

A file system can keep a part of its space for root. `dc-dl` is not root, so such a
disk is full for a download that much earlier than for versions before 2.0.

## 3. SFTP and SCP host keys

dcd keeps `ssh_known_hosts` in its data folder (OpenSSH format, mode 0600) and is the
only one to read and write it. `dc-dl` never sees the file.

1. dcd looks the host of the URL up and sends its keys in `host_keys`.
2. `dc-dl` lets libcurl compare. The key is checked before the login, so nothing is
   sent to a server whose key is not accepted.
3. Same key: the transfer goes on.
4. Another key of a type that is known: `end` with `host_key`, `known` true. The task
   fails.
5. None of that type known: `end` with `host_key`, `known` false, and the key. dcd
   takes the lock of the file, reads it again, and looks the host up once more, under
   its own spelling and under `name`. It adds the key only if there still is none at
   all: a host that is known is never trusted with another key, whatever its type.
   Then it sends the transfer again, with the keys there are now, if they are not
   those it had sent before; else the task fails as in 4.
6. `known` false for a key that was in `host_keys` breaks the rules. It is never
   answered with another try.
7. The handshake fails (curl code 2) though `host_keys` had keys: the server may have
   no key of the type of the first one, which is the only one libcurl asks for. dcd
   sends the transfer once more without keys, only to hear which key the server shows
   (5; nothing is added). Is it one of the known ones, the transfer is sent with that
   one alone. If not, the task fails as in 4.

The first connection to a host thus costs a second handshake, once.

**Why it does not wait for an answer.** libcurl calls back in the middle of its
only loop. The callback has an answer that puts the decision off
(`CURLKHSTAT_DEFER`), but libcurl closes the connection then as with a refusal, so
it saves nothing.

**Why libcurl is given the known keys, not only a callback.** A host has several
keys, one of each type, and shows one of a type both sides like. Without the
known keys libssh2 prefers ECDSA, and a host whose RSA key was recorded shows its
ECDSA key: it would look changed, or be trusted anew. When libcurl has a file of
known hosts, it asks for the type of the first key that is recorded.
`CURLOPT_SSH_HOSTKEYFUNCTION` alone has no such file.

But there need not be a file. libcurl hands the text of `CURLOPT_SSH_KNOWNHOSTS` to
`libssh2_knownhost_readfile` and does nothing else with it. `dc-dl` is linked with
another function in its place (`--wrap`): the text is the number of the transfer,
and the function adds the keys of that transfer, one by one, with
`libssh2_knownhost_addc`. `CURLOPT_SSH_KEYFUNCTION` gives the verdict and the
key. This is the same on every kernel. Should a later libcurl read the file in
another way, every key that was sent would come back as not known, which rule 6
catches, and a test does before.

**Names.** Each side writes names only for itself:

- `dc-dl` adds the keys under the name that libcurl will look for, taken from the URL
  with libcurl's own parser, without a port: such an entry counts for every port.
- dcd records a key under the host in the spelling libcurl uses, so that a version
  1.x that is installed again finds it as well: percent signs decoded, an IPv4
  address in the usual form whatever way it was written (a dot after it is dropped),
  IPv6 shortened and without zone, everything else as it is, that is capital letters,
  letters outside ASCII (UTF-8) and a dot at the end. `[host]:port` for ports other
  than 22.

A difference between the two cannot lead to an endless repetition: `dc-dl` uses
whatever keys it was given for the host it was given. Nor to trust in a key where
another one is recorded, since dcd looks under `name` too before it trusts one. It
never records anything under `name`: that comes from outside, and with a wrong one
the worst is a refusal.

That both spell a host the same way is shown by a test that gives one list of URLs
to dcd's function and to libcurl.

**Looking up:** for a port other than 22 the entries of `[host]:port`,
then those of `host`, in the order of the file; names in lists separated by commas;
hashed names (`|1|salt|hash`). All matching keys are sent. Comments and markers
(`@…`) are skipped. dcd adds a line at the end and leaves all others as they are.

**What follows from libcurl:**

- Only the type of the first key is asked for. A wrong RSA key before the right
  Ed25519 key means "changed".
- A server that has no key of that type any more fails in the handshake (curl code 2,
  "Unable to exchange encryption keys"), not as "changed". See 7.
- A connection that is kept is used again without another check.
- A host key of a type libcurl does not know is refused with curl code 60.

**What was different up to 1.6,** when libcurl kept the file:

- libssh2 stopped at a line it could not read, and then wrote the whole file anew from
  what it had, so all entries after that line were lost. dcd skips such a line.
- Two first connections at once could overwrite each other's entry.
- `NAS.example` and `nas.example` were two hosts, and the second was trusted anew. A
  host that was recorded under both may show either key, as with two entries for one
  name. Hashed names are tried as spelled and in small letters.

## 4. Errors and their texts

`dc-dl` sends what happened; dcd makes the words, which are keys of translations. The
code is the one stored with the task.

| Result | Code | Text |
|---|---|---|
| `"blocked"` | 1 | `address is not allowed` |
| `host_key`, `known` true | `hostkey` | `the server's host key changed` |
| `host_key`, `known` false | | None: the key is recorded and the transfer sent again |
| `certificate`, `other_host` | 1 | `The certificate of {host} was issued for another host name` |
| `certificate`, `incomplete` | 1 | `The certificate of {host} cannot be verified: the server does not send its complete certificate chain, or its certificate authority is not trusted`, after the issuer was looked for in vain |
| `certificate`, `self_signed` | 1 | `The certificate of {host} cannot be verified: it is self-signed or issued by a certificate authority the NAS does not trust` |
| `certificate`, `expired` | 1 | `The certificate of {host} has expired or is not valid yet; check the NAS's date and time` |
| `certificate`, `other` | 1 | `The certificate of {host} cannot be verified ({reason})`, `{reason}` from `text` without libcurl's prefix and number |
| `curl` 60: a host key of a type libcurl does not know | 1 | The same, with libcurl's words |
| `curl` 6 | 19 | `text` |
| `curl` 5, 97 | 6 | `Proxy: ` and `text` |
| `curl` 7 | 6 | `Failed to establish connection: ` and `text` |
| `curl` 28 | 2 | `text` |
| `curl` 9, 67 | 24 | `text` |
| `curl` 19, 78 | 3 | `text` |
| `curl` 33, 36 | 8 | None at first: dcd begins again without ranges |
| `curl` 18, 55, 56, 92 | 6 | `text` |
| `curl` 8, 13, 14, 17, 30, 31 | 21 | `text` |
| `curl` 1 | 1 | `unsupported protocol`; dcd finds that out by itself, see below |
| `curl` 47 | 23 | `text`; `dc-dl` follows no redirects, so this does not happen |
| `curl`, any other | 1 | `text`, or `curl error {n}` when there is none |
| `write` | 9 or 17 | `write {path}: ` and the words for the errno |
| `field` | 1 | `bad ` and the name; `bad resolve` for `connect` with `addresses`, `bad connect_to` with `tunnel`, `bad user` for `login` |

`text` is what libcurl says for the same transfer without addresses in `connect`:
`dc-dl` takes the name out again that it uses for them.

`{host}` is spelled as libcurl spells it: `127.1` is `127.0.0.1` there.

dcd finds out by itself:

| Text | From |
|---|---|
| `no answer from the server` | No `head` and no `end` within 60 s |
| `no data received for 60 seconds` | `received` = `written`, unchanged for 60 s |
| `connection closed early` | `"done"` before the end of the range |
| `status={n}`, `the server sent a web page instead of the file`, `the server sent the whole file`, `the file size changed`, `Maximum (10) redirects followed` | `head` |
| `unsupported protocol` | The scheme is not in `protocols`: nothing is sent |
| `bad request` | The message would have more than 1 MiB: it is not sent |

When `dc-dl` ends by itself no task fails: they all wait for the next one.

libcurl must not be built with `--disable-verbose`. `curl_easy_strerror()` only
answers "Error" then, and libcurl puts those words into its own texts:
`Failed to connect to {host}:{port} after {n} ms: Could not connect to server`.

## 5. The supervisor

`dcd/crates/sidecar` starts the program, judges whether it lives, starts it again and
ends it. It is the same for both engines; what is said on the link is the engine's
business.

- **Gone** is a process when it is gone, with everything it started, not when it was
  told to end or its link broke. No other is started before that: until then its files
  count as being written to.
- **Starts:** when a program ends by itself, the next one is started at once, further
  ones after 2, 4, 8, 16, 32 and 60 s, then every 60 s. The count begins anew when one
  ran for 60 s, after a rest, and after a restart that dcd wanted. From the second
  failure in a row on the engine counts as down, until one is up again.
- **A program that ended while it had work** is named in the log with that work. For
  `dc-dl` that are the tasks. At most 32 are written out.
- **Stopping** takes no longer than the time in the table and 4 s more. A process that
  cannot be ended, because it waits for a disk, is left behind then. Its number stays
  in `run/{name}.pid`, and the next dcd ends it before it starts its own, as it does
  with one of a dcd that crashed or of an older version.
- **Waking up:** nothing does while there is no work.

For `dc-dl`:

| | |
|---|---|
| Runs | Once when dcd starts, to say what it can do; after that when there is work, until there was none for 60 s. To the rest of dcd it counts as up meanwhile |
| Work | An open transfer |
| First answer | Within 10 s, doubled with each failure up to 60 s |
| Asked for a sign of life | Every 10 s while there is work (`ping`) |
| Killed | After 30 s without an answer: its loop never waits for a disk |
| To end it | dcd closes the link; 2 s |

## 6. What it is kept from

`dc-dl` has its own user id, 59997 (59993 in a development instance). When another
account has that number, or when only its owner may run the program, it stays root,
without any capability, and the log says so. That is still a lot: the kernel only
asks for the owner in many places, and root owns most files and processes of a NAS.
So the filter for system calls refuses, whoever it runs as:

- **Files:** to open one for more than reading (`O_WRONLY`, `O_RDWR`, `O_CREAT`,
  `O_TRUNC`, `O_APPEND`, `O_TMPFILE`), and `creat`; to change size, name, owner,
  rights, date or attributes; to make folders, links, pipes and devices; to remove
  anything; leases. What it writes to, it is given.
- **Other processes:** signals to anybody but itself, on every way there is; their
  memory, descriptors, limits, priority and processors; `ptrace`. It cannot leave its
  group of processes either.
- **Unix sockets,** also in pairs: one for single messages could be connected to any
  service of root. The link it is born with is there already.
- **What processes share** by a number or a name: shared memory, semaphores,
  messages.
- **Other programs and processes, mounts, namespaces, keys, BPF, performance events,
  `userfaultfd`, modules** and what else is refused to both engines. Calls that came
  into the kernel in 2019 or later (`io_uring`, `openat2`, `clone3`, `pidfd_open`, …)
  do not exist for it.

Refused is `EPERM`; for calls that libraries can do without, `ENOSYS`, and for a
kind of socket `EAFNOSUPPORT`, which is what they know from a machine without it. A
call the way of another machine or of x32 ends the process.

What is left when it stays root: it can read every file of root's, those of dcd among
them (its database, `ssh_known_hosts`) and those of the system. The filter cannot tell
these from the few it needs. So this is a fallback.

It opens sockets for IPv4 and IPv6, and for netlink. That one is how it learns the
addresses of the NAS (`getifaddrs`), which `guard` refuses. When it cannot learn them, a
transfer with `guard` is `"blocked"`, and the log says why once.

What this breaks: the name of an interface in an address,
`http://[fe80::1%25eth0]/`. The function that looks up its number
(`if_nametoindex`) uses a Unix socket. The number itself works, so dcd puts it into
`url` in place of the name. A signal of the program to itself (`abort`) only works
from its first thread; in another one it ends all the same, by another signal.
