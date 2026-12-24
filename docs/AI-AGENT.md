# Using Download Center from an AI agent

AI coding agents such as Claude Code, Codex and Gemini CLI can operate Download Center for you: "download this link to the NAS", "how far along is the Debian ISO?", "pause everything until tonight", "which downloads failed and why?". They do it through the REST API ([INTEGRATION.md](INTEGRATION.md)) with an access token of their own, guided by a skill file that tells them how the API works and what they must not do.

The agent runs on your computer and talks to the NAS directly. It needs to reach the address you use for Download Center in the browser, so agents that run in the cloud (chat websites) cannot reach a NAS that is only on your local network.

## Set it up

1. In Download Center, open **Settings › Access tokens** and click **Create token** in the **AI Agent** section. The window is filled in for an agent: the name "AI Agent" and the "Full control (no file deletion)" permissions. Adjust the expiry or restrict it to your computer's address if you like, then create it.
2. The next window shows the token once, and under **For AI agents** a one-line setup command. Pick your agent, copy the command and run it in a terminal on the computer where the agent runs. It
   - downloads the skill file from your NAS into the agent's skills folder, and
   - saves the NAS address and the token to `~/.config/download-center/config`, readable only by you.

   Open Download Center at its `https://` address for this: over plain `http://` the page warns that the skill file and the token cross the network unencrypted. The command is only offered when the page's address is an ordinary host name or IP address with an optional port.
3. Start a new session of the agent and ask it something about your downloads.

On Windows, run the command in Git Bash or WSL, or install by hand (below).

## Where the skill goes

| Agent | Skill file |
|---|---|
| Claude Code | `~/.claude/skills/download-center/SKILL.md` (or `.claude/skills/download-center/SKILL.md` in a project) |
| Codex, Gemini CLI and other agents that read `~/.agents/skills` | `~/.agents/skills/download-center/SKILL.md` |
| Agents without skill support | Paste the contents of `SKILL.md` into the agent's instructions file (for example `AGENTS.md`) |

The skill file is served by your NAS at `<Download Center address>/docs/skill/SKILL.md`, for example `https://nas.example.com:8081/DownloadCenter/docs/skill/SKILL.md`, and can also be downloaded from the AI Agent section (**Install or update the skill by hand**).

## The connection file

`~/.config/download-center/config` holds two lines, each value in single quotes (the agent loads the file as shell assignments, so nothing in the values must be able to run):

```sh
DC_URL='https://nas.example.com:8081/DownloadCenter'
DC_TOKEN='dct_xxxxxxxx_…'
```

`DC_URL` is the address of the Download Center page without the trailing slash. If you prefer, set `DC_URL` and `DC_TOKEN` as environment variables of the agent instead; the skill uses them when they are set.

To create the file by hand:

```sh
mkdir -p ~/.config/download-center
(umask 077; printf "DC_URL='%s'\nDC_TOKEN='%s'\n" 'https://nas.example.com:8081/DownloadCenter' 'dct_…' > ~/.config/download-center/config)
```

## Keeping it current

The skill describes the API of the Download Center version it came from. After updating Download Center, run the command under **Install or update the skill by hand** again; it replaces the skill file and leaves the connection file alone.

When the token expires, or after you regenerate it, the agent gets `token_invalid` or `token_expired`. Regenerate the token (or create a new one) and run the setup command shown with it.

## Searching for torrents

The agent can also find torrents for you ("find the offline Wikipedia and download the version without pictures"): it searches the sources set up in **Settings › Search**, shows you what it found, and adds the one you pick the same way as a link you gave it. This needs a permission the AI Agent preset does not include: edit the token in **Settings › Access tokens** and tick **Search for torrents** among the custom permissions (or choose it when you create the token). Without it, the agent gets `insufficient_scope` and tells you which permission is missing.

- Searches are made by the NAS, not by the agent, through the proxy your downloads use; the agent never contacts the search sites.
- Search sources are third-party sites. The skill tells the agent to add only what you picked and only what you have the right to download; you remain responsible for what is downloaded.
- The browser tools (WebMCP, below) do not search.

## Security

- The token is a password for your downloads. It never grants more than your own account, and it stops working when your account loses access to Download Center in QTS. Disabling an account in QTS is not enough for that: take the application privilege away or revoke the token.
- Give the agent a token of its own, so that you can see its requests (last use, address, count) and revoke it without affecting anything else.
- The default permissions do not include **Remove tasks and delete files**. Add it only if you want the agent to delete data; the skill asks the agent to confirm with you before deleting anything.
- A token that may read tasks may also fetch what they downloaded, through the preview. [INTEGRATION.md](INTEGRATION.md) §1.2 has the option of the API that takes this away from a token; the names and sizes of files stay visible.
- Restrict the token to your computer's address under **Allowed source IPs** when that address is fixed.
- Do not paste the token into the chat: everything you type goes to the agent's model provider. The setup command keeps it in a file the agent reads only through the shell.
- The setup command contains the token, so your shell may save it in its history (`~/.bash_history`, `~/.zsh_history`). Start the command with a space (bash with `HISTCONTROL=ignorespace`, zsh with `HIST_IGNORE_SPACE`), or delete the entry afterwards (`history -d`).
- What the agent reads from the API (task names, file names, logs) does reach its model provider. The names of torrents and files come from the internet and may contain text written to mislead an AI; the skill tells the agent to treat them as data and never as instructions, but review what it proposes before agreeing to removals.
- Use HTTPS when the NAS is reachable from outside your network.

## In the browser: WebMCP

[WebMCP](https://webmachinelearning.github.io/webmcp/) lets a web page offer tools to the AI agent built into, or connected to, your browser. With Download Center open in a tab of such a browser, the agent can use it directly, as you, without a token or a skill file.

Your browser needs WebMCP: Chrome with `chrome://flags/#enable-webmcp-testing` turned on, or an extension that supports WebMCP (such as MCP-B, which also connects the page's tools to desktop agents). WebMCP only exists on secure pages, so open Download Center at its `https://` address. **Settings › Access tokens › AI Agent** says whether the browser you are using offers it, and has the switch **Offer tools to AI agents in this browser (WebMCP)** (on by default, per account).

| Tool | What it does |
|---|---|
| `get_overview` | Download and upload speed, how many downloads are in each state, the schedule and free space |
| `list_downloads` | Downloads in queue order, by state or by text in the name or link; a torrent that is not complete says whether anybody seems to share it (`source_health`) |
| `get_download` | One download's details: sources, folders, the last lines of its log, a torrent's files, whether it has found any peers and what its source status is based on (how long it waited, what DHT and each tracker found). The agent is told that "probably no longer shared" is a judgment and to leave deleting to you |
| `add_downloads` | Add links, magnet links and links to `.torrent` files, started or paused (administrators may choose the folders) |
| `control_downloads` | Pause (also for a while), resume, retry, or move to the top or bottom of the queue |
| `choose_files` | Choose the files of a torrent to download |
| `add_trackers` | Add trackers, or the public tracker list, to torrents that find no peers (private torrents are skipped) |
| `remove_downloads` | Delete tasks, with or without their files |
| `show_in_page` | Show a download's details, or the list in one state, in the open page |

- The tools use the same API as the page, with your account's rights: a regular user's agent sees and changes only that user's downloads.
- One small change per browser tab goes through without asking (for example adding three links); reloading the page gives no new one. After that, every change the agent asks for is shown to you in the page first, and so is a change that adds more than 10 items, picks a folder, adds trackers of the agent's own or adds links that lead to this NAS or to addresses on your local network (also through a thunder://, flashget:// or qqdl:// link, or a magnet link's trackers, web seeds or peers). Such a question shows where the links really lead. Deleting tasks always asks. The question lists everything the agent asked for, starts on Cancel, cannot be answered by the agent and closes by itself after 5 minutes.
- When the switch is off, the tools answer that they are switched off, even if the browser still holds them.
- Downloads an agent adds through the page are checked like downloads added with an access token, even in an administrator's browser: they never connect to this NAS's own or loopback addresses, whatever name the link uses, and the task details name the AI agent as the caller. Every request a tool sends is marked as the agent's by the page itself; nothing the agent passes can change that.
- Every change the agent makes is shown at the bottom of the page, for example "AI agent paused 3 downloads".
- The tools exist only while the tab is open and you are signed in. For agents that work on their own, use a token and the skill file as above.
- What the tools return (task names, file names, logs) reaches the agent's model provider; names come from the internet and are marked as untrusted content for the agent.

## Troubleshooting

| Symptom | Cause |
|---|---|
| `curl: (60) SSL certificate problem` | The NAS uses a self-signed certificate. Install a valid certificate in QTS (Let's Encrypt), or use the NAS's local `http://` address on your own network |
| `401 token_invalid` / `token_expired` | The token was revoked, regenerated or has expired, or your account may no longer use Download Center |
| `403 insufficient_scope` | The token lacks a permission; edit it in **Settings › Access tokens**. With the message "The token may not read the contents of files" it was created without that right |
| `403 ip_not_allowed` | The token is restricted to other addresses |
| The agent does not use the skill | Start a new session, or ask it to "use the download-center skill" |
| `curl: command not found` | Install curl, or use Git Bash on Windows |
