# Testing

```sh
bin/test               # unit tests, then every UI scenario
bin/test unit          # unit tests only
bin/test ui input      # the release build, then the scenarios named
```

CI (`.github/workflows/ci.yml`) builds and runs the unit tests on every pull
request; `.github/workflows/deb.yml` builds the `.deb` on Ubuntu 22.04 and
checks it installs there. The UI tests need a GPU, Chromium and foot, so they run locally.

## Unit tests

```sh
DBUS_SESSION_BUS_ADDRESS=disabled: cargo test
```

They cover the settings model, layout, shortcuts, keymap, the Vietnamese
catalog, the control socket, the supervisor's crash and hand-over rules, the
browser's profile and URL handling, and the clipboard's MIME choice. With D-Bus
disabled nothing reaches the desktop.

## Headless UI tests

`tests/ui/run.py` runs the release binary headless with Rune's
`--realtime --script`: Rune drives its real input routing offscreen from a
JSON script (clicks, keys, typing, input method text, marks) on the wall
clock, and writes a screenshot at each mark to `tests/ui/shots/<scenario>/`.
Nothing is shown on the desktop and the desktop's input is never used.

Everything around Chathub is a stand-in:

- **Desktop apps**: private copies of `foot` (Zalo, Telegram) and `bash` (a
  Slack that keeps crashing) in a temp directory, so Chathub can never mistake
  your own terminals for its apps.
- **Web services**: `tests/ui/web/index.html` as Messenger, WhatsApp and X, in
  a throwaway Chromium profile. The page sets badges, sends notifications,
  opens a link, downloads a file and has a text field.
- **Clipboard**: `tests/ui/fake_wl.py` replaces `wl-paste` and `wl-copy` with
  a clipboard in a directory, so a test never reads or writes yours.
- **Settings, downloads, profiles**: in a temp directory;
  `CHATHUB_DESKTOP=log` logs notifications and links instead of showing them;
  D-Bus is disabled.
- **Session bus** (`appearance` and `inbox`): a private `dbus-daemon` in the
  temp directory with `tests/ui/fake_portal.py` as xdg-desktop-portal's
  Settings, and `tests/ui/fake_bus_app.py` in the Telegram stand-in's
  terminal, reading the color scheme through Chathub's proxy as the real apps
  do. `inbox` adds a notification server and an app that notifies through the
  proxy (`tests/ui/fake_inbox.py`).

After the run the harness checks the log, the saved settings, the files the
stand-ins wrote, and that no process is left behind.

| Scenario | What it covers |
| --- | --- |
| `smoke` | Start, a web service, a badge from `setAppBadge`, a notification, an external link, a download, split view and dragging the divider, the context menu, open beside, a crashing app (exit code and stderr shown), settings, help, `Ctrl+Shift+L` to light (`appearance=light`), `Ctrl+1`, typing into an app, and `chathub --state/--stop/--start` from another process |
| `smoke --lang vi` | The same in Vietnamese |
| `links` | Links in a web service go to the system browser and the service stays on screen: a link through Messenger's link shim (`l.messenger.com/l.php?u=…`, which sends a link it cannot vouch for on to Facebook's `flx/warn` page) opens as the link it carries, a popup of the service's own page that then leaves the site goes out and closes, a Facebook post shared in Messenger goes out |
| `signin` | Right-click X → Sign in without automation: the page in X's pane comes from a browser with no DevTools pipe (no notification shim), typing in it, Messenger beside it paused with a Finish signing in button that starts Chathub's browser again, what was typed still in X's profile there; then a second clean sign-in ended from the menu |
| `sleep` | Two web services falling asleep after 3 s out of sight, waking one by clicking it, do not disturb |
| `fit` | A zoomed web page fits its pane on a 2560×1440 monitor at 1.25× |
| `input` | Copy in an app → desktop clipboard; copy on the desktop → `Ctrl+Shift+V` in foot and `Ctrl+V` in a web page; Vietnamese from the input method into foot and into a web page (preedit, then commit); an app that copied restarts and its copy still pastes |
| `drop` | Files dragged from the desktop (Rune's `drop_files` events): two onto the web page, which reads them (a Vietnamese name with `#` and `%`), one dropped the moment it comes in, one that leaves, one dropped where the page does not take it (the page stays and still takes typing), and one onto a Chromium app window as Telegram, which turns yellow under the drag and green once it read the file. Skipped without Chromium |
| `ime-v1` | Vietnamese into an Electron 22 window over text-input v1, as Zalo gets it |
| `zalo` | Settings → Zalo CLI: installs zalo-cli and zalo-mcp, links the skills into two Claude Code config dirs, adds the MCP server to both through a stand-in `claude`, copies the example commands to the fake clipboard. Chathub runs with a home of the test's own (a stand-in Zalo for Linux install in it) and a `PATH` without your zalo-cli and claude |
| `agents` | Settings → AI agents: `chathub --cdp-url` refused while off; the switch opens the address; a DevTools client (`tests/ui/agent_client.py`) gets `404` with a wrong secret and `403` with an `Origin` header, lists the three services, reads the accessibility tree, clicks Notify and Set badge (a desktop notification and a sidebar badge follow), types Vietnamese, screenshots the open service and one out of sight, and is refused closing the browser or a service, a new tab, resizing, clearing cookies and leaving the site; turning access off disconnects a second client and closes the port; `agentAccess=false` saved |
| `slack` | Settings → Slack CLI: links `~/.local/bin/slack-cli` to the slack-cli Chathub came with (a stand-in bundle through `CHATHUB_SLACK_CLI`), links the `slack` skill into two Claude Code config dirs, adds `slack-cli mcp` to both, shows who the stand-in slack-cli says is signed in (made up, no real Slack is read), copies the example commands. Same throwaway home and `PATH` as `zalo` |
| `appearance` | Settings → Appearance. System follows the fake portal from dark to light; Dark holds while the desktop flips twice; System again follows it. Checks Chathub's look, the test page's `prefers-color-scheme`, and what the desktop app on Chathub's bus hears (`SettingChanged` from the portal's name, `ReadOne`, `ReadAll`): the desktop's change, Chathub's dark, nothing of the two flips, the desktop again. Skipped without `dbus-daemon` or PyGObject (`python3-gi`) |
| `inbox` | The inbox on the private bus of `appearance`, with a notification server and a Telegram stand-in that notifies through Chathub's bus, and a stand-in `zalo-cli` (`tests/ui/fake_inbox.py`): keeps the page's notification, Telegram's and a Slack's desktop notifications (markup removed) and two Zalo messages from zalo-cli; leaves out a Slack outside Chathub (on the bus itself), Zalo's duplicate notification, Chromium's and Chathub's own; the desktop still gets all six. The unread count on the inbox button, the conversation list, Open in Messenger (the page's notification is clicked), `chathub --inbox` (text, `--json`, one service, `--status`), the feed is 0600, the Settings switch (turning Zalo off takes its messages out of the feed). A stand-in slack-cli that is not signed in: slack-cli is down with its reason and Slack stays with its desktop notifications; the same for a telegram-cli with no Telegram app set up. The other scenarios run with `CHATHUB_INBOX=web`, so they never watch your Zalo or Slack. Skipped without `dbus-daemon` or PyGObject |
| `reply` | Conversations, history and replies with stand-ins of zalo-cli, slack-cli and telegram-cli (`tests/ui/fake_inbox.py`; nothing reaches a real Zalo, Slack or Telegram). Telegram: a group's message from `telegram-cli --json watch`, its history from `telegram-cli --json read -n 50 -- -1001234` (the `--` before a negative id), a reply through `telegram-cli send -- -1001234 -`. Checked: the history is read with `zalo-cli read g42 -n 50 --json` and `slack-cli -w dsAI --json read C42 -n 50`, and again after a reply; Slack picked while Zalo's (slow) history is on its way: Zalo's answer is dropped, not shown under Slack; a two-line reply (Vietnamese from the input method, Shift+Enter), left for Slack and back, then sent with Enter, reaches `zalo-cli send g42 -` on stdin whole; a Slack reply with the Send button through `slack-cli -w dsAI send C42 -`; a reply slack-cli refuses is reported with its reason and never reaches the stand-in's chat. The screenshots show the unread counts, the history merged with the watch's messages (each once), and the refused reply left in the field under `Not sent: error: not_in_channel` |
| `gpu` | A Chromium app window as Telegram (`tests/ui/web/gpu.html`: left half red, right half blue, swapped on each click), so its frames come as linear ARGB8888 dmabufs, as Telegram's, Slack's and Zalo's do. Checks the log says Rune reads them itself, and the pixels near the top, middle and bottom of each half in three screenshots (before, after one click, after a second): right colours (no swapped channels), right place (no wrong stride or offset), and the frame after a change reaches the screen. With `CHATHUB_DMABUF_COPY=1` it checks the same pixels through the CPU copy. Skipped without Chromium |
| `perf` | CPU and memory per phase, startup times, frame times ([performance.md](performance.md)). Its Telegram is a Chromium app window (`--app`, `tests/ui/web/animate.html`) that redraws a full-window canvas every frame, so the phase "GPU app" measures dmabuf frames as Telegram, Slack and Zalo send them. Needs Chromium, or `CHATHUB_PERF_GPU_APP="program args"` for another GPU app |

```sh
cargo build --release
python3 -I tests/ui/run.py smoke [--lang vi] [--keep]
python3 -I tests/ui/run.py links sleep fit input ime-v1 zalo slack appearance inbox reply gpu agents
CHATHUB_DMABUF_COPY=1 python3 -I tests/ui/run.py gpu   # the CPU copy Chathub falls back to
CHATHUB_TEST_SIZE=2048x1152 CHATHUB_TEST_SCALE=1.25 CHATHUB_PERF_FPS=60 python3 -I tests/ui/run.py perf
```

One test sends for real, to your own chats only (Zalo's My Documents,
Slack's DM with yourself and Telegram's Saved Messages), through the real
zalo-cli, slack-cli and telegram-cli. It needs Zalo running and Slack and
telegram-cli signed in, so it runs only when asked for:

```sh
cargo test -- --ignored sends_to_my_own_chats
```

`--keep` leaves the temp directory for a look. `CHATHUB_BIN` points the
harness at another binary.

`ime-v1` needs an Electron 22 runtime: `CHATHUB_TEST_ELECTRON22`, or the one
zalo-linux installs. The harness never runs that binary as it is (it would
start Zalo): it stages a copy whose `resources/app` is the small test app in
`tests/ui/v1app`. Without one the scenario is skipped.

## Ubuntu 24.04

Every scenario but `appearance` (not run there yet) also passes on Ubuntu 24.04 (a VM without a GPU: Vulkan on
llvmpipe from `mesa-vulkan-drivers`) with Chromium from its snap and Electron
22 from electron's releases. The apt packages:

```sh
sudo apt install build-essential pkg-config libxkbcommon-dev libwayland-dev \
  libfontconfig1-dev mesa-vulkan-drivers foot wl-clipboard libnotify-bin xdg-utils
sudo snap install chromium
```

Snap Chromium does not start without a session bus, which the harness turns
off, and cannot write to the snap's own `/tmp` the harness reads back. On a
machine with no desktop to disturb:

```sh
mkdir -p ~/uitmp
CHATHUB_TEST_SESSION_BUS=1 TMPDIR=$HOME/uitmp bin/test
# the installed .deb instead of the build:
CHATHUB_TEST_SESSION_BUS=1 TMPDIR=$HOME/uitmp CHATHUB_BIN=/usr/bin/chathub \
  python3 -I tests/ui/run.py smoke input
```

The Telegram and Slack snaps were checked by hand in the same VM: both start
inside Chathub, show their first screen, and stop when it quits.

## Writing a scenario

A script is a JSON list of timed events:

```json
[
  {"t": 8.0, "type": "click", "x": 32, "y": 196},
  {"t": 9.0, "type": "type", "text": "hello", "every": 0.05},
  {"t": 10.0, "type": "key", "name": "v", "ctrl": true, "shift": true},
  {"t": 11.0, "type": "ime", "preedit": "Việ", "cursor": [5, 5]},
  {"t": 11.5, "type": "ime", "commit": "Việt"},
  {"t": 12.0, "type": "mark", "name": "01-typed"},
  {"t": 13.0, "type": "key", "name": "q", "ctrl": true},
  {"t": 15.0, "type": "mark", "name": "99-end"}
]
```

Add `tests/ui/<name>.json`, then its checks in `run()` in `tests/ui/run.py`.
Coordinates are logical pixels in the 1200×800 window. Each `mark` keeps the
frame at that time as `<name>.png`.
