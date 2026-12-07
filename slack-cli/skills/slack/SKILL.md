---
name: slack
description: Use Slack as the user from the terminal with `slack-cli` - in every workspace they are signed in to on this PC, with their own rights (no app install, no scopes) - list channels and DMs, see what is unread, mentions and followed threads, read channels/DMs/threads, search, summarize, watch for new messages, send/reply/edit/delete messages, react, pin, send or download files, schedule messages, drafts, Later (saved) items, reminders, status/presence/DND, people and profiles, manage channels, or call any Slack Web API method. Use whenever the user mentions Slack, a Slack channel, DM or thread, e.g. "đọc slack", "slack có gì mới", "tin chưa đọc trên slack", "ai tag anh trên slack", "tóm tắt kênh #x", "tìm trên slack", "nhắn slack cho ...", "trả lời thread này", "hẹn giờ gửi slack", "đặt status slack", "nhắc anh trên slack", or pastes a slack.com/archives link. Prefer it over `slack api` with the app token, which only reaches one workspace.
---

# Slack through slack-cli

`slack-cli` (Rust, source `slack-cli/` in the chathub repo) uses the Slack
session of the Slack desktop app already signed in on this PC (the one Chathub
runs, `~/.config/Slack`). Each command reads that session fresh; it can do
whatever the user can do in Slack, in every workspace they are signed in to.
Nothing runs in the background and there is nothing to stop.

## Start with status

```sh
slack-cli status
```

It lists each signed-in workspace (`signed in  dsAI (...) as <user>  [source]`).
If it says not signed in, or a workspace shows `NOT WORKING`, the user must
sign in themselves: ask them to run `! slack-cli login` (it opens the Slack app
and waits; sign-in goes through the browser). Never try to sign in for them.

## Reading (never marks anything read)

```sh
slack-cli chats [filter] [-n 30]          # channels, DMs, group DMs; latest first; • unread, @N mentions
slack-cli unread                          # every unread chat with its last messages, mentions first
slack-cli mentions [-n 20]                # messages that mention the user (• = unread)
slack-cli threads [-n 20]                 # threads the user follows, with latest replies
slack-cli read <chat> [-n 20]             # last top-level messages, oldest first
slack-cli read <chat> --before <ts>       # the page before that message
slack-cli read <chat> --since 7d | --all  # everything since then (2026-11-10, "2026-11-10 08:00", 12h)
slack-cli read <chat> --thread <ts>       # a thread: parent and replies
slack-cli read '<message link>'           # a link to a reply opens its thread
slack-cli search '<query>' [-n 20]        # Slack search syntax: in:#chan from:@name before:2026-11-01 has:link
slack-cli info <chat> | members <chat> | pins <chat>
slack-cli people [filter] | profile [person]
slack-cli link <message>                  # permalink
slack-cli download <message> [-o dir]     # saves the message's files (or file ids F…)
slack-cli watch [chat]                    # new messages as they come (run in background / Monitor)
slack-cli api <method> [key=value...]     # any Web API method as the user; prints JSON
```

- `-w <workspace>` (name, domain or id) picks a workspace. Without it, `chats`,
  `unread`, `mentions`, `threads` and `search` cover all workspaces, and
  commands on a chat look it up in all of them and stop if it exists in more
  than one. Personal commands (status, dnd, remind, ...) need `-w` when the
  user is in several.
- `--json` for machine-readable output; prefer it when processing. Text output
  is local time (UTC+7); JSON `time` is UTC ISO, `ts` is Slack's message id.
- `<chat>`: `#channel`, `@person`, a channel or person's name (accents
  optional), a group DM's member names, `me` (the user's own DM, their
  notes-to-self), a channel/DM id (`C…`, `D…`, `G…`), or a message link.
  Reading commands also take any unique part of a name. Commands that send or
  change something (send, reply, edit, react, dm, channel ...) need the whole
  name, `@handle` or id: a partial name fails with "did you mean ..." and the
  candidates. Find the exact chat with `slack-cli chats <part>` (or the person
  with `people <part>`) and use its id.
- `<message>`: `<chat> <ts>` or a message link. `last` as the ts means the
  user's own newest message in that chat.
- Messages show `(N replies, --thread <ts>)` when they have a thread; read it
  with `--thread`. `read` only lists top-level messages.

Message JSON: `{ts, time, from ("me" | user id), fromName, text, threadTs?,
replies?, files?: [{id, name, type, size, url}], reactions?, edited?, subtype?}`.
`text` is already readable: mentions as `@Name`, links as `label (url)`.
File URLs need the session; to look at a file, `slack-cli download` it into
scratch space.

## Summaries and searches

For "what happened in #x this week": `slack-cli read '#x' --since 7d --json`,
then also read the threads that matter (`replies` > 0) with `--thread`. Group
by topic or decision, say who asked what and what is still open or waiting
for the user, and state the range you read. `search` is faster than reading
everything when the user wants something specific; it covers channels the
user is not in, too. For "ai tag anh", use `mentions`.

## Writing

Everything here acts as the user, at once, on real people's screens.

```sh
slack-cli send <chat> <text...> [--thread <ts>]
slack-cli reply <message> <text...> [--broadcast]
slack-cli send-file <chat> <path...> [-m <text>] [--thread <ts>]
slack-cli edit <message> <new text...>
slack-cli delete <message>
slack-cli react <message> <emoji...>      # unreact to remove; names like +1, heart, :eyes:
slack-cli pin <message> | unpin <message>
slack-cli mark-read <chat> [ts]           # only when the user asks
slack-cli schedule <chat> <when> <text...> [--thread <ts>]   # scheduled; unschedule <id>
slack-cli draft <chat> <text...>          # drafts; delete-draft <id>
```

- Send only what the user asked for, to the chat they named. If you wrote or
  changed the text, show the exact text and chat (name, workspace) and wait
  for a yes. Approval of one message does not cover the next. Same for edit,
  delete, react, schedule.
- Tests go to `me` (the user's own DM), never to a channel or another person.
- `@Name` of someone in the workspace becomes a real mention (notification);
  `@here`, `@channel`, `@everyone` notify the whole channel. Only include them
  when the user wants that.
- Multi-line text or text with quotes/$/backticks: pass `-` and the text on
  stdin from a file (`slack-cli send '#team' - < /tmp/msg.txt`).
- Slack formatting works as in the app: `*bold*`, `_italic_`, `` `code` ``,
  ```` ``` ```` blocks, `>` quotes.
- Times for schedule, later --due, remind, set-status --until: `30m`, `2h`,
  `1d`, `14:30`, `"tomorrow 9:00"`, `"2026-11-10 08:00"`.

## The user's own things

```sh
slack-cli set-status <text...> [--emoji :x:] [--until 1h]  # clear-status
slack-cli presence [auto|away]
slack-cli dnd [on 30m | off]              # pause notifications
slack-cli later [list] [--all]            # Saved for later
slack-cli later add|done|undone|remove <message> [--due 1d]
slack-cli remind [list]                   # reminders (they live in Later)
slack-cli remind add <when> <text...> | done <id> | delete <id>
```

## Channels and people (ask first; others see these)

```sh
slack-cli dm <person...> [-m <text>]      # a DM, or a group DM with several
slack-cli channel create <name> [--private]
slack-cli channel join|leave|archive|unarchive <chat>
slack-cli channel rename <chat> <name>
slack-cli channel topic|purpose <chat> <text...>
slack-cli channel invite|kick <chat> <person...>
```

## Watching, terminal UI, MCP

- `slack-cli watch [chat] --json` prints one JSON line per new message (all
  workspaces unless `-w`). Run it in the background or under Monitor when the
  user wants to be told about new messages; it reconnects by itself.
- `slack-cli tui` is an interactive client for the user; do not run it
  yourself except in tmux for a test.
- `slack-cli mcp` is an MCP server with the same commands as tools
  (`claude mcp add --scope user slack -- slack-cli mcp`).

## Errors

| error | what to do |
|---|---|
| `not signed in to Slack on this computer` | user runs `! slack-cli login` |
| `the session is no longer valid` | user signed out or was logged out; `! slack-cli login` |
| `cannot decrypt slack-desktop's cookies: no password ... in the keyring` | the keyring is locked or missing; ask the user to unlock it (log in to the desktop session) |
| `no chat "x"` / `matches several chats` | `slack-cli chats x` to find the id |
| `is in several workspaces` / `signed in to several workspaces` | add `-w <workspace>` |
| `<method>: <slack_error>` | Slack's own error; for `api`, look up the method's docs |

## Privacy

These are the user's private and work conversations. Keep exports and
downloads in scratch space and delete them after; never send message content
to web tools, other services or other people unless the user asks for exactly
that.
