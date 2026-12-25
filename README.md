# Download Center

A download manager for QNAP NAS running QTS. It downloads HTTP, HTTPS, FTP, FTPS, SFTP and SCP links, `.torrent` files and magnet links, and is an independent alternative to QNAP's Download Station.

Download Center is not affiliated with, endorsed by or supported by QNAP Systems, Inc. or Synology Inc.

## Features

- **Links and torrents in one list.** Paste one link, many links, a block of text or a web page address; drop `.torrent` files on the window. Magnet links show their file list before you start.
- **Two engines, each for what it does best.** libcurl for URLs (up to four connections per file, resume after restarts, HTTP/2) and libtorrent 2.0 for BitTorrent.
- **Queues and limits.** Per-type concurrency and speed limits, a weekly schedule with full speed, limited and paused hours, timed pause, seeding by ratio or time.
- **Where files go.** A temporary location and an optional "move when finished" folder, like Download Station. Regular users always download into their own home folder and own their files.
- **Users and roles.** Sign in with your NAS account. Administrators see everything; regular users see only their own downloads.
- **Torrent search.** Type a few words and every enabled search source is asked at once. The built-in sources cover freely distributable content (Internet Archive, Kiwix, Fedora, Arch Linux, FOSS Torrents) and, like Torznab servers and plugin files, describe a site's search API without being programs. Administrators can add a Torznab server, a plugin file, or a search plugin compatible with Synology or QNAP Download Station: those are programs, which run in a restricted environment only after an administrator agrees to the terms. Each source is for everyone or for administrators only ([docs/SEARCH-PLUGINS.md](docs/SEARCH-PLUGINS.md)).
- **Proxies.** HTTP and SOCKS5 proxies for URL downloads and torrents, chosen per task or per site, with remote DNS.
- **File-hosting accounts.** 1fichier, Rapidgator, Real-Debrid and AllDebrid through their official APIs with your own account, or cookies for other sites. Public Google Drive links download the file itself, no account needed.
- **Preview while downloading.** Watch or listen to the part that is already downloaded, browse archives, and switch a torrent to sequential download.
- **Notifications and integration.** Telegram, LINE, Discord, Slack, ntfy, Gotify, Bark, QTS notifications and signed webhooks; a REST API with personal access tokens and an event stream ([docs/INTEGRATION.md](docs/INTEGRATION.md)).
- **AI agents.** Claude Code, Codex, Gemini CLI and other agents that read skill files can add and manage downloads for you, with a token of their own and a skill file served by your NAS. In a browser with WebMCP, the agent in the browser can use the open Download Center page directly, as you, and asks before deleting anything ([docs/AI-AGENT.md](docs/AI-AGENT.md)).
- **Import from Download Station.** Settings, unfinished tasks, history and site accounts. The import only reads the official data and can be run again.
- **Add from anywhere.** A bookmarklet sends the selected text, the magnet links on a page or the page itself to Download Center's add window, and your browser can open magnet links there. Filter the task list by name; notifications and chat replies come in your language.
- **Runs anywhere you open it.** Inside the QTS desktop, in its own browser tab, or on a phone; light and dark themes; 14 languages.
- **Deskpane widgets.** With Deskpane installed, a download queue widget shows the speed, what is in progress and anything that needs a look, and an Add download widget takes links and `.torrent` files dropped on it, on the desktop and on the phone home screen.

## Requirements

- A QNAP NAS with QTS on x86_64, ARM64 or ARMv7 (the `arm-x41` and `arm-x31` package architectures).
- The QTS administration web server (ports 8080/443), which serves the interface at `/DownloadCenter/`.

## Install

1. Download the `.qpkg` for your NAS from the Releases page.
2. In App Center, choose **Install manually** and select the file.
3. Open Download Center from the QTS desktop or at `https://<your NAS>/DownloadCenter/`.

QTS administrators can use Download Center right away and are its administrators. Allow other accounts in QTS: **Control Panel → Privilege → Users → Edit Application Privilege → Download Center**. **Settings → Users** lists who has access. On first start Download Center grants the accounts that could use the official Download Station.

### Coming from Download Station

Download Station has reached the end of its life. Download Center installs next to it under its own name, and **Settings → Import from official version** brings over its settings, unfinished tasks, history and site accounts without changing them. Since 1.5.0, Download Center no longer answers Download Station's apps: Qget, Qfile's downloads and browser extensions made for Download Station cannot add downloads to it. Instead:

- Open `https://<your NAS>/DownloadCenter/` in any browser, also on a phone; it works without the QTS desktop.
- In **Settings → Access tokens → Add from other apps**, drag the "Add to Download Center" bookmarklet to your bookmarks bar, or let your browser open magnet links with Download Center (over HTTPS).
- Add a Telegram or LINE bot in **Settings → Notifications & integrations** and send it links.
- Scripts and other programs can use the REST API with an access token ([docs/INTEGRATION.md](docs/INTEGRATION.md)).
- An SFTP or SCP server is recognised by its host key from the first download on. When it shows another key later, the download stops. If the server really was given a new key, delete its line from `data/ssh_known_hosts` in the folder of the package (as an administrator over SSH) and retry the download.

## Build

The control daemon `dcd` is Rust; the two engines `dc-bt` (libtorrent) and `dc-dl` (libcurl) are C++. All three are built with Docker as static executables.

```sh
sh tools/build-dcbt.sh [arch]     # libtorrent engine, cached in tools/cache/
sh tools/build-dcdl.sh [arch]     # URL engine, reuses the toolchains and OpenSSL built above
sh tools/engines.sh record        # after building both for all architectures
sh build.sh [arch]                # build dcd, lint, package with qbuild into build/
sh tools/build-dcd.sh test        # the tests of dcd
```

Working on `dcd` itself is described in [dcd/README.md](dcd/README.md).

`qbuild` comes with QNAP's QDK and runs on the NAS. Releases are built on the NAS too: `sh tools/release.sh <version>` checks, builds, signs `SHA256SUMS` with the release key and uploads a draft release; pushing its tag lets the release workflow verify the files against `tools/release-key.pub` and publish them. Every release lists its changes in [CHANGELOG.md](CHANGELOG.md). The engine build scripts download every third-party source archive from its upstream site and check it against a pinned SHA-256 hash.

## Repository layout

| Path | Contents |
|---|---|
| `dcd/` | The daemon, a Rust workspace: core, engines, REST API, importer, notifications, search, and the release tool `dctool` |
| `dcbt/`, `dcdl/` | Engine sources and their protocol with `dcd` |
| `shared/` | Service script, the web interface (ES5, no build step) and the Deskpane widgets (`deskpane/widgets.json`, `web/widgets/`) |
| `tests/` | Tests of the whole program from outside, see `tests/README.md` |
| `tools/` | Build and release scripts |
| `docs/` | Integration API, AI agent guide and skill, interface design notes and a clickable prototype |

## Use it lawfully

Download Center downloads whatever links, torrent files or magnet links you give it. It does not provide or recommend any content. Search asks third-party sites that Download Center does not run: the built-in sources are limited to sites whose content may be freely distributed, the license shown for an Internet Archive item is its uploader's statement, and any source an administrator adds is the administrator's responsibility. A search plugin from another NAS is a third party's program that Download Center has not reviewed; the administrator who installs it agrees to that first.

- Download only what you have the right to download. Downloading or sharing copyrighted software, video, music or other works without permission may be illegal where you live.
- BitTorrent uploads the pieces you have to other people while you download, and they can see your IP address.
- You are responsible for what you download and how you use this software. As stated in the [license](LICENSE), it comes without warranty, and the authors are not liable for any damage or legal consequence arising from its use.
- **Client identity** (Settings → Download → Torrents): by default the torrent engine reports what it is, libtorrent (for libtorrent 2.0.16 the peer ID starts with `-LT20G0-` and the User-Agent is `libtorrent/2.0.16.0`). Whether a private tracker accepts it is up to the tracker. The other choices make the engine report itself as another BitTorrent client; some private trackers forbid this and may ban accounts that do it. Leave it at "Download Center" unless you know your tracker's rules.
- When you use a file-hosting account, the hosting service's terms of use apply.

The interface shows a short version of this notice the first time each account signs in.

## Trademarks

QNAP, QTS, Download Station, Qget, Qfile, File Station and App Center are trademarks of QNAP Systems, Inc. Synology is a trademark of Synology Inc. Other product and service names (such as uTorrent, Transmission, Deluge, Telegram, LINE, Discord, Slack, Google Drive and the file-hosting services) belong to their owners. They are used here only to describe compatibility; no endorsement is implied.

## License

Download Center is released under the [MIT License](LICENSE).

The engines are statically linked with third-party libraries (libtorrent, Boost, OpenSSL, curl, nghttp2, libssh2, JSON for Modern C++, musl and the GCC runtime), and `dcd` with SQLite, the Rust standard library and the Rust crates it uses. Their licenses and notices are in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), which is also included in every package. The installer script that QNAP's QDK adds to a `.qpkg` is QNAP's own and is licensed under the GNU GPL.

## Reporting a problem

Open an issue on GitHub with the bug report form. Administrators can attach the file from **Settings → About and updates → Download logs**: the logs of Download Center's background programs, mainly their errors, with what was downloaded and account names left out (tasks appear as diagnostic codes, which the same page can look up). The files in the package's `data/logs` folder are not filtered; please do not attach them to a public issue.

## Support the project

Download Center has no ads and no paid version. If it is useful to you, you can [buy me a boba](https://tasict.bobaboba.me) (paid by card, no PayPal account needed) or [tip with PayPal](https://paypal.me/tasict).
