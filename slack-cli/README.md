# slack-cli

Slack from the terminal, signed in as you, in every workspace you are signed in
to on this computer: commands, a terminal UI and an MCP server.

Slack's own CLI only manages Slack apps, and a user token from a Slack app
reaches one workspace and only the scopes that app was granted. `slack-cli`
instead uses the session of the Slack desktop app (the one Chathub runs), so it
has exactly your rights in Slack, in each of your workspaces, with nothing to
install in them.

## Commands

```sh
slack-cli status                         # which workspaces, from which app
slack-cli login                          # open the Slack app to sign in, and wait

# reading (never marks anything read)
slack-cli chats [filter] [-n 30]         # channels, DMs, groups, latest first; • unread, @N mentions
slack-cli unread                         # unread chats with their last messages, mentions first
slack-cli read <chat> [-n 20] [--before <ts>]
slack-cli read <chat> --since 7d | --all # or 2026-11-10, "2026-11-10 08:00", 12h
slack-cli read <chat> --thread <ts>      # a thread (or pass a reply's link as <chat>)
slack-cli search 'in:#general deploy'    # Slack search syntax
slack-cli mentions                       # messages that mention you
slack-cli threads                        # threads you follow, latest replies
slack-cli watch [chat]                   # new messages as they come
slack-cli info|members|pins <chat>
slack-cli people [filter]
slack-cli profile [person]               # default: you
slack-cli link <message>
slack-cli download <message> [-o dir]    # or file ids F…

# writing
slack-cli send <chat> <text...> [--thread <ts>]   # "-" reads stdin; @Name becomes a mention
slack-cli reply <message> <text...> [--broadcast]
slack-cli send-file <chat> <path...> [-m <text>]
slack-cli edit <message> <text...>
slack-cli delete <message>
slack-cli react|unreact <message> <emoji...>
slack-cli pin|unpin <message>
slack-cli mark-read <chat> [ts]
slack-cli schedule <chat> <when> <text...>        # scheduled, unschedule <id>
slack-cli draft <chat> <text...>                  # drafts, delete-draft <id>

# you
slack-cli set-status <text...> [--emoji :x:] [--until 1h]   # clear-status
slack-cli presence [auto|away]
slack-cli dnd [on 30m | off]
slack-cli later [list|add|done|undone|remove] [<message>] [--due 1d] [--all]
slack-cli remind [list | add <when> <text...> | done <id> | delete <id>]

# channels and people
slack-cli dm <person...> [-m <text>]              # a DM, or a group DM with several
slack-cli channel create <name> [--private]
slack-cli channel join|leave|archive|unarchive <chat>
slack-cli channel rename <chat> <name>
slack-cli channel topic|purpose <chat> <text...>
slack-cli channel invite|kick <chat> <person...>

# tools
slack-cli api <method> [key=value...]   # any Web API method, as you (prints JSON)
slack-cli tui                           # a terminal Slack client
slack-cli mcp                           # an MCP server on stdio
```

- `-w <workspace>` (name, domain or id) picks a workspace; `--json` prints the
  raw result of any command.
- `<chat>`: `#channel`, `@person`, a channel or person's name (accents
  optional), a group DM's members, `me` (your own DM), an id (`C…`, `D…`,
  `G…`), or a message link. Reading also takes any unique part of a name;
  commands that send or change something need the whole name, `@handle` or
  id, so a message for "lan" never lands in `#plan-q4`.
- `<message>`: `<chat> <ts>`, or a message link. `last` as the ts is your
  newest message there: `slack-cli edit '#general' last 'typo fixed'`.
- Times: `30m`, `2h`, `1d`, `14:30`, `"tomorrow 9:00"`, `"2026-11-10 08:00"`.

## Terminal UI

`slack-cli tui`: chats on the left (unread in bold, mentions in red), the open
chat on the right, a line to type in at the bottom. New messages arrive live.

| Where | Keys |
| --- | --- |
| everywhere | Tab: chats → input → messages; Ctrl-R reload; Ctrl-C quit |
| chats | ↑↓ / j k, Enter opens, `/` filters, Esc clears the filter, q quits |
| input | type, Enter sends (into the open thread when one is open), Esc back |
| messages | ↑↓ / j k, `t` or Enter opens the thread, Esc leaves it, `r` reacts, `e` edits yours, `d` deletes yours (y to confirm), `y` shows the link |

## MCP server

`slack-cli mcp` speaks MCP on stdio with one tool per command (`read`,
`send`, `reply`, `react`, `schedule`, `later`, `channel`, ...). Each tool runs
the same code as the command and returns its JSON.

```sh
claude mcp add --scope user slack -- slack-cli mcp
```

## How it works

A Slack client keeps, per workspace, a token (`xoxc-…`) in its web storage
(`localStorage` key `localConfig_v2` on `https://app.slack.com`) and one
session cookie `d` for all of them. `slack-cli` reads both on every command and
calls the Slack Web API with them, the way Slack's own client does:

- `src/leveldb.rs` reads Chromium's localStorage database (LevelDB: the
  write-ahead log and Snappy-compressed tables) without its lock, so the app
  can stay open.
- `src/session.rs` reads the cookie database read-only (`immutable=1`). The
  Slack app encrypts cookies the Chromium way ("v11" with a key in the desktop
  keyring, read with `secret-tool`; "v10" with a fixed key).
- Sources, first match wins per workspace: `$SLACK_CLI_PROFILE` (any Chromium
  profile directory), `$CHATHUB_PROFILE_DIR/slack`, the Slack app
  (`~/.config/Slack`), the old Chatdock (`~/.local/share/chatdock/QtWebEngine/slack`).
- `watch` and the terminal UI use Slack's real-time websocket (`rtm.connect`).
- Scheduled messages and drafts are Slack drafts (`drafts.*`); Later and
  reminders are Slack's saved items (`saved.*`), as in the current Slack app.
- Only names are cached (people, channels, bots) in `~/.cache/slack-cli`; no
  tokens or messages are written anywhere.

Signing out in the app ends `slack-cli`'s access too. Anything running as your
user can read the same files, as it always could.

## Build, test, install

```sh
cargo test           # offline: a synthetic profile and a fake Slack API
bin/install          # release build, ~/.local/bin/slack-cli, Claude Code skill "slack"
```

`secret-tool` (libsecret) is needed for the desktop app's encrypted cookies.
