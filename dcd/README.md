# dcd

The control daemon of Download Center: tasks and their queue, the REST API and
the web server behind the NAS's own, notifications, search and updates. The
downloads themselves run in two other programs, `dc-dl` (`../dcdl`) and `dc-bt`
(`../dcbt`), which dcd starts and talks to.

## Crates

Every crate says in its first lines what it is for. A crate may use those in
the levels above its own, never the other way round; within a level only what
the table shows, and `search` uses `phpbox`:

| Level | Crates |
| --- | --- |
| Without anything of ours | `compat` `i18n` `logs` `release` `safefs` `sys` |
| Parsing, storage, network | `torrent` → compat; `store` `qts` → compat, logs; `net` → compat, sys; `trackers` → compat, logs, net |
| Engines | `engine` → logs, sys; `sidecar` → logs, sys (starts a helper program, keeps it running and limits what it may do); `engine-dl` and `engine-bt` → engine, sidecar, compat, logs, net, safefs, torrent |
| Tasks and people | `core` → engine, compat, net, qts, safefs, store, torrent, trackers; `auth` → compat, logs, qts, store |
| Server | `api` → core, auth, engine, compat, i18n, logs, net, qts, store, sys, torrent |
| Services | `hosters` → compat, logs, net, store; `update` → logs, net, release, store; `analytics` → auth, compat, core, engine, logs, net, qts, store; `diag` → compat, core, logs, qts, store, sys, torrent; `phpbox` → compat, net, safefs, sys; `search` → phpbox, compat, logs, net, torrent; `importer` → auth, compat, core, engine, logs, qts, safefs, store, torrent; `notify` → auth, compat, core, i18n, logs, net, qts, store, sys, torrent |
| Executables | `dcd` (puts everything together), `dctool` (release and translation tools: `compat` `net` `release` `trackers`) |

What the levels are for:

- `core` works with the interface in `engine`. It does not name `engine-dl` or
  `engine-bt`, so tests can use an engine of their own.
- `api` knows no service. A service registers its routes, and `dcd` decides
  which services there are.
- `dctool` needs neither the database nor an engine, so releasing does not
  compile them.
- `unsafe` is denied in the workspace and allowed in two crates: `sys` (system
  calls the standard library lacks) and `safefs` (files in folders others can
  write to). All others carry `#![forbid(unsafe_code)]`.

`deny.toml` enforces the parts that matter: only `dcd` may use the engines and
the services, and only `store`, `importer` and `diag` may use SQLite.

## Building

On the NAS, in a container, for all architectures or for those named:

```sh
sh tools/build-dcd.sh                 # -> tools/cache/dcd-<arch>
sh tools/build-dcd.sh dctool          # -> tools/cache/dctool, for the NAS itself
sh tools/rust/smoke.sh                # start each once, ARM under qemu
```

On a Mac, for development (the first time it downloads the toolchain):

```sh
. tools/rust/env-macos.sh             # from the root of the repository
cd dcd
cargo clippy --workspace --all-targets --target x86_64-unknown-linux-musl
cargo build --release --target aarch64-unknown-linux-musl
cargo run -p dctool                   # the only one that runs on the Mac too
```

The tests need Linux: `sh tools/build-dcd.sh test [<cargo test arguments>]` runs
them on the NAS in a container that has all they want. Those of files want root
and volumes of their own, those of the engines a `dc-dl` and a `dc-bt` (`DC_DL`,
`DC_BT`), those of the sandbox QTS's PHP; without, they say nothing and pass, as
in the checks on GitHub.

A development instance:

```sh
dcd serve -root <folder> -port 18799 -dev-user admin
```

`<folder>` has `bin/` (`dc-dl`, `dc-bt`, `arch`) and `web`, a link to
`../shared/web`. Requests from the machine itself act as that user, and nothing
is done that belongs to an installed package: no clean-up of the shared folders,
no application privilege. A token for trying the API as another program does:

```sh
curl -H 'X-Requested-With: XMLHttpRequest' -H 'Content-Type: application/json' \
	-d '{"name": "test", "scopes": ["tasks:read"]}' \
	http://127.0.0.1:18799/DownloadCenter/api/v1/tokens
```

The build output goes to `$DC_RUST_DIR`, not into the repository. Packages are
only made from the container's binaries: the ones made on a Mac lack the
fortified libc calls in the C parts.

Without `env-macos.sh` or the container, linking for a target fails because
`dc-static-pie-ld` is not found. That is intended: with Rust's own settings the
ARM executables would silently be linked to a fixed address.

`dcd version` prints `QPKG_VER` of `../qpkg.cfg`; the version in `Cargo.toml` has
no meaning.

## Checks

| Command | Fails when |
| --- | --- |
| `sh tools/check-elf.sh <arch> <file>...` | an executable is not a static PIE linked for full RELRO, has text relocations, an executable stack or, on ARM, segments not aligned to 64 KiB. Part of every container build |
| `sh tools/build-dcd.sh deps` | a crate, also one for tests or building, has a licence not listed in `deny.toml`, a known weakness, another source than crates.io, or is used where it may not be |
| `sh tools/build-dcd.sh check-notices` | `THIRD-PARTY-NOTICES.txt` does not have the licence texts of exactly what is linked |

On a Mac, `sh tools/rust/check-deps.sh` and `sh tools/rust/notices.sh [--check
<file>]` do the same after `env-macos.sh`.

## Changing versions

- A crate: read its release notes and advisories, change the exact version in
  `Cargo.toml`, run `cargo update -p <crate>`, then `deps`, and put the output
  of `notices` into `THIRD-PARTY-NOTICES.txt`.
- Rust: `rust-toolchain.toml`, the image and the checksum in
  `tools/rust/Dockerfile`, and `licenses/rust.txt` (the texts are in
  `share/doc/rust/COPYRIGHT-library.html` of the toolchain).
