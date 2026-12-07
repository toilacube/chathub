# Inbox

New messages from every service in one list: the inbox button in the
sidebar, and `chathub --inbox` in a terminal. This is step 1: the inbox
**reads** messages. Replying from it, and reading back older history, come
later through the same adapters.

![The inbox: a page notification, Telegram's desktop notification and two Zalo messages from zalo-cli](inbox.png)

<sub>From the headless `inbox` UI test: an app stand-in notifying on Chathub's bus, and a stand-in zalo-cli.</sub>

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
}
```

For each service the inbox keeps the messages of one adapter only: the one
that is up and has the highest priority. So the same message never shows
twice, and when a better adapter goes down (Zalo is closed, so zalo-cli
exits) its service falls back on its own to the next one (Zalo's desktop
notifications).

| Adapter | Services | Priority | How | Gets |
| --- | --- | --- | --- | --- |
| `web-notify` | Messenger, WhatsApp, X | 10 | The page's notifications, caught by `inject/notify-shim.js` | Title (the chat), a preview. A click opens the chat in the page |
| `desktop-notify` | Telegram, Slack, Zalo | 10 | The apps' desktop notifications, heard by Chathub's session bus proxy (`src/busproxy.rs`) | Title, a preview. Nothing while the app does not notify (its window has focus, the chat is muted) |
| `zalo-cli` | Zalo | 50 | `zalo-cli watch --json`, with `ZALO_AUTOSTART=0` so it never starts Zalo | Every message, with chat id and sender, including your own from the phone |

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
2. If it reads a helper process line by line (as `zalo-cli` does), use
   `Watcher::start`: it restarts the process with a growing delay, reports
   up after the process has run 3 s and down with the last line of its
   stderr, and stops it when Chathub quits or dies.
3. Build each `Message` with a `key` that is unique for the adapter
   (duplicates are dropped), the chat's id when there is one, and `outgoing`
   for your own messages.
4. Add it to the list in `setup()` (`src/main.rs`), and a stand-in for it to
   the `inbox` UI test.

Next candidates:

| Service | Adapter | Would add |
| --- | --- | --- |
| Slack | Web API with your user token | Every message with ids; reply (`chat.postMessage`) |
| Telegram | TDLib with your own api_id (a second session, shown in Telegram's device list) | Every message with ids; history; reply |
| Zalo | `reply` on `zalo-cli` (`zalo-cli send`) | Reply from the inbox |
| Messenger, WhatsApp, X | Read the page's DOM | Whole messages instead of previews |

## The feed

The running Chathub writes every kept message to
`$XDG_RUNTIME_DIR/<socket>.inbox.jsonl`, one JSON object per line, and the
adapters' state to `<socket>.inbox.json` (removed when Chathub quits). Both
are `0600` and on the runtime directory, so they go away at logout. Chathub
keeps the last 500 messages; the file is trimmed back to them once it reaches
2000 lines, and a restarted Chathub picks them up again.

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

## Limits of step 1

- No reply and no history from the inbox yet. The adapters' `caps` already
  say which could do it.
- Desktop notifications give a preview only, and none while the app has
  focus or the chat is muted. For Telegram and Slack that is what the inbox
  gets until they have adapters of their own.
- Opening a message shows its service. Only a page notification also opens
  the chat. Zalo, Telegram and Slack stay where they were.
- A snap app (Ubuntu's Telegram or Slack snap) keeps the desktop's bus, so
  its notifications are not heard. Neither are apps that notify through the
  desktop portal (`org.freedesktop.portal.Notification`) instead of `Notify`.
