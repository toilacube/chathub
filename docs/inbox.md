# Inbox

New messages from every service in one place: the inbox button in the
sidebar, and `chathub --inbox` in a terminal. The inbox lists conversations,
shows a conversation's messages, and replies to it where the service's
adapter can send (Zalo through zalo-cli, Slack through slack-cli, Telegram
through telegram-cli).

![The inbox: the conversations on the left, a Zalo chat's history read back by zalo-cli and a reply being written on the right](inbox.png)

<sub>From the headless `reply` UI test, with stand-ins of zalo-cli, slack-cli and telegram-cli.</sub>

## Using it

- The list on the left has one row per conversation, the newest first: the
  service, the chat, its last message, and how many came in since it was
  last opened.
- Picking one shows its messages on the right. Where the adapter can read
  back (zalo-cli, slack-cli, telegram-cli) Chathub reads the chat's last 50 messages, and
  adds what comes in while it is open. Elsewhere it shows what the
  notifications said.
- **Open in &lt;service&gt;** shows the service; for a page notification
  (Messenger, WhatsApp, X) it also opens that chat in the page.
- Where the adapter can send, a reply field sits at the bottom. **Enter**
  sends, **Shift+Enter** starts a new line. The text stays in the field until
  the service took it; if it did not, it stays with the reason under it
  (`Not sent: error: not_in_channel`). After a reply the history is read
  again, so the reply shows in it.
- A window narrower than about 790 points shows the list or the conversation,
  with **Back** between them.

## Adapters

Each service is watched by an **adapter** (`src/inbox/`). An adapter states
which services it covers, how good it is at them (its priority) and what it
can do, then sends messages and its health to the inbox:

```rust
pub trait Adapter: Send {
    fn name(&self) -> &'static str;
    fn covers(&self) -> &'static [&'static str]; // service ids from model::catalog
    fn priority(&self) -> u8;                    // the best healthy one wins
    fn caps(&self) -> Caps;                      // chat ids, full text, history, reply...
    fn start(&mut self, sink: Sink);             // sends Event::Message / Event::Health
    fn stop(&mut self) {}
    fn actions(&self) -> Option<Arc<dyn Actions>> { None } // history and reply
}

/// On one chat, by its id (Message::chat.id). Each call blocks; the inbox
/// makes it on a thread of its own.
pub trait Actions: Send + Sync {
    fn history(&self, chat: &str, n: usize) -> Result<Vec<Message>, String>; // oldest first
    fn send(&self, chat: &str, text: &str) -> Result<(), String>;
}
```

For each service the inbox keeps the messages of one adapter only: the one
that is up and has the highest priority. So the same message never shows
twice, and when a better adapter goes down (Zalo is closed, so zalo-cli
exits; slack-cli or telegram-cli is not signed in) its service falls back on
its own to the next one (the desktop notifications).

| Adapter | Services | Priority | How | Gets | History, reply |
| --- | --- | --- | --- | --- | --- |
| `web-notify` | Messenger, WhatsApp, X | 10 | The page's notifications, caught by `inject/notify-shim.js` | Title (the chat), a preview. Open in opens the chat in the page | no |
| `desktop-notify` | Telegram, Slack, Zalo | 10 | The apps' desktop notifications, heard by Chathub's session bus proxy (`src/busproxy.rs`) | Title, a preview. Nothing while the app does not notify (its window has focus, the chat is muted) | no |
| `zalo-cli` | Zalo | 50 | `zalo-cli watch --json`, with `ZALO_AUTOSTART=0` so it never starts Zalo | Every message, with chat id and sender, including your own from the phone | `zalo-cli read <id> -n 50 --json`, `zalo-cli send <id> -` |
| `slack-cli` | Slack | 50 | `slack-cli --json watch`: Slack's real-time feed for every workspace you are signed in to, as you | Every message, with channel id and sender, muted channels and your own from other devices | `slack-cli -w <workspace> --json read <channel> -n 50`, `slack-cli -w <workspace> send <channel> -` |
| `telegram-cli` | Telegram | 50 | `telegram-cli --json watch`: TDLib, as a Telegram session of its own ([telegram-cli/README.md](../telegram-cli/README.md)) | Every message, with chat id and sender, muted chats and your own from other devices | `telegram-cli --json read -n 50 -- <id>`, `telegram-cli send -- <id> -` |

A reply goes on stdin (`send <chat> -`), so it keeps its lines and nothing in
it can read as an option. zalo-cli, slack-cli and telegram-cli are looked up
in `PATH`, then in `~/.local/bin` (where Settings → Zalo CLI and Slack CLI put
them, and `telegram-cli/bin/install`), so a Chathub started from the app
launcher finds them too. A Slack chat id is `<workspace>/<channel id>`. A
thread reply shows in its channel marked `↳`; a reply from the inbox goes to
the channel, not to a thread. A Telegram chat id is TDLib's: a group's starts
with `-`, hence the `--` before it.

telegram-cli needs TDLib and a sign-in, once:

```sh
telegram-cli/bin/build-tdlib && telegram-cli/bin/install
telegram-cli setup --api-id <id> --api-hash -   # from https://my.telegram.org
telegram-cli login                              # phone, the code Telegram sends
```

`desktop-notify` does not stop the apps' notifications. The apps Chathub
hosts reach the session bus through its proxy
([architecture.md](architecture.md#light-and-dark)), which passes every
`org.freedesktop.Notifications.Notify` call on to the desktop and tells the
inbox what it said. Only the apps on the proxy are heard, so a Slack open
outside Chathub, or any other app, stays out. The app is known by the name it
gives (`Telegram Desktop`, `Slack`, `Zalo`) or its executable; Chromium's and
Chathub's own are left out (the pages' notifications reach the inbox straight
from the pages). A notification that updates an earlier one (`replaces_id`)
is a new message only when its words changed.

### Porting a service to a better adapter

A real API for a service is one new adapter with a priority above 10. Nothing
else changes:

1. Add `src/inbox/<name>.rs` with a struct that implements `Adapter`.
   `covers()` lists the service ids; `caps()` says honestly what it gets.
2. If it reads a helper process line by line (as `zalo-cli`, `slack-cli` and
   `telegram-cli` do), use `Watcher::start`: it restarts the process with a growing delay,
   reports up after the process has run 3 s and down with the last line of
   its stderr, and stops it when Chathub quits or dies.
3. Build each `Message` with a `key` that is unique for the adapter
   (duplicates are dropped) and the same in the watch and in a read back, the
   chat's id when there is one, and `outgoing` for your own messages.
4. For history and reply, return an `Actions` from `actions()` and set
   `caps.history` / `caps.reply`. `inbox::run` runs a CLI to the end with a
   timeout and gives back its output, or the last line it printed as the
   error.
5. Add it to the list in `setup()` (`src/main.rs`), and a stand-in for it to
   the `reply` UI test (`tests/ui/fake_inbox.py`).

Next:

| Service | Adapter | Would add |
| --- | --- | --- |
| Messenger, WhatsApp, X | Read the page's DOM | Whole messages instead of previews |

## The feed

The running Chathub writes every kept message to
`$XDG_RUNTIME_DIR/<socket>.inbox.jsonl`, one JSON object per line, and the
adapters' state to `<socket>.inbox.json` (removed when Chathub quits). Both
are `0600` and on the runtime directory, so they go away at logout. Chathub
keeps the last 500 messages; the file is trimmed back to them once it reaches
2000 lines, and a restarted Chathub picks them up again. History read back
for a conversation is shown, not written to the feed.

```json
{"at":1796612645000,"service":"zalo","adapter":"zalo-cli","key":"c-7001","chat":"Gia đình","chat_id":"g42","sender":"Hà","text":"Tối nay về ăn cơm nhé","outgoing":false}
```

```sh
chathub --inbox                 # the last 20 messages
chathub --inbox -n 100 zalo     # the last 100 from Zalo
chathub --inbox --watch         # then new ones as they come (Ctrl-C ends)
chathub --inbox --json          # one JSON object per line, for scripts and Claude Code
chathub --inbox --status        # which adapter watches which service, and why one is down
```

## Settings

**Settings → Services → Inbox** turns a service's messages in the inbox on
or off (`<service>/inbox` in `settings.ini`, on by default). Off removes the
messages it already has from the list and the feed. It does not change its
desktop notifications.

## Limits

- Telegram's history and replies need telegram-cli set up (above); without it
  Telegram shows a preview from its desktop notifications. Chathub's packages
  do not bring telegram-cli or TDLib yet.
- Messenger, WhatsApp and X: a preview from the page's notifications; reply
  in the page (Open in opens the chat).
- Desktop notifications give nothing while the app has focus or the chat is
  muted.
- A reply is text only: no files, reactions, mentions or quotes.
- The unread count is the inbox's own: it does not mark the chat read in the
  service.
- A snap app (Ubuntu's Telegram or Slack snap) keeps the desktop's bus, so
  its notifications are not heard. Neither are apps that notify through the
  desktop portal (`org.freedesktop.portal.Notification`) instead of `Notify`.
