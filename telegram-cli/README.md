# telegram-cli

Telegram from the terminal, signed in as you, through
[TDLib](https://core.telegram.org/tdlib): list your chats, read one, watch every
new message, send a text. Chathub's inbox uses it to show Telegram chats with
their history and to reply from the inbox.

telegram-cli is a Telegram session of its own: after you sign in, Telegram lists
it under **Settings → Devices** as "telegram-cli", next to the Telegram app.

## Install

```sh
telegram-cli/bin/build-tdlib   # TDLib's libtdjson.so into ~/.local/lib (a few minutes)
telegram-cli/bin/install       # ~/.local/bin/telegram-cli
```

`build-tdlib` builds a pinned TDLib commit from Telegram's sources. It needs
git, cmake, a C++ compiler, gperf, and OpenSSL and zlib headers
(`sudo pacman -S gperf cmake` or `sudo apt install gperf cmake g++ libssl-dev
zlib1g-dev`). telegram-cli finds libtdjson in `TELEGRAM_CLI_TDJSON`, next to
itself, in `~/.local/lib`, or in the system's library directories.

## Sign in

1. Create an app at <https://my.telegram.org> → API development tools. Any
   name works; you get an `api_id` and an `api_hash`.
2. Save them (the hash on stdin, so it stays out of your shell history):

   ```sh
   telegram-cli setup --api-id 1234567 --api-hash -
   ```

3. Sign in. In a terminal it asks for each step; elsewhere give one per run:

   ```sh
   telegram-cli login                       # prompts
   telegram-cli login --phone +84...
   telegram-cli login --code 12345          # the code Telegram sent to your app
   telegram-cli login --password -          # two-step verification, on stdin
   ```

## Use

```sh
telegram-cli status
telegram-cli chats -n 20
telegram-cli read me -n 10               # Saved Messages
telegram-cli read "Nhóm Dev"
telegram-cli send me "a note to myself"
echo "two\nlines" | telegram-cli send @someone -
telegram-cli watch                        # every new message, as it comes
telegram-cli --json read -n 5 -- -1001234567890
telegram-cli stop
```

`<chat>` is `me` (Saved Messages), a chat's id, `@username`, or a chat's name
(the whole name, else a unique part of it). A group's id starts with `-`; it
reads as the chat, not an option, with or without `--` before it. `--json`
prints JSON; Chathub reads that.

## How it works

TDLib's database takes one process at a time, so one background process
(`telegram-cli serve`) holds it, and every command talks to it over a socket in
`$XDG_RUNTIME_DIR/telegram-cli/`. A command starts it when it is not running; it
stops after ten minutes with no command and no `watch`, or with
`telegram-cli stop`.

| what | where |
| --- | --- |
| api_id, api_hash | `~/.config/telegram-cli/app.json` (0600) |
| the session (TDLib's database), downloads, TDLib's log | `~/.local/share/telegram-cli/` (0700) |
| socket, lock, the background process's log | `$XDG_RUNTIME_DIR/telegram-cli/` (0700) |

`TELEGRAM_CLI_HOME` puts all three in one directory (a second account, tests).

`--json watch` prints one line per message:

```json
{"id":"1048576","time":"2026-12-07T07:40:00.000Z","from":"me","fromName":"An",
 "text":"…","chat":{"id":"123456789","name":"Saved Messages","kind":"saved"}}
```

`from` is `me` for your own messages, else the sender's user id (`chat:<id>` for
a channel posting as itself). `--json read` prints `{chat, messages, hasMore}`,
oldest first, with the same `id`s.

## Tests

```sh
cargo test     # TDLib replaced by a script: login steps, finding chats, history, sends
```
