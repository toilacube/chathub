# AI agents

AI agents such as Claude Code can read and use Messenger, WhatsApp and X inside
Chathub, signed in as you, with
[agent-browser](https://github.com/vercel-labs/agent-browser) or any other
Chrome DevTools Protocol (CDP) client. They drive the same pages you see, in
Chathub's own Chromium. Chathub keeps running the browser; the agent only
connects to it.

![Settings → AI agents, turned on](agents-settings.png)

## Turn it on

**Settings → AI agents → Allow AI agents.** It is off by default. While it is
on, Chathub listens on `127.0.0.1` at a random port, and the setting is
remembered (`agentAccess=true` in `settings.ini`). Turning it off closes the
address and disconnects every agent.

The address carries a secret, new each time access is turned on. A program gets
it from Chathub's control socket, which only your user can open:

```sh
chathub --cdp-url
# ws://127.0.0.1:41623/devtools/browser/3f9c…   (exit 0)
# AI agents are not allowed in: turn them on in Chathub's settings.  (exit 1, when off)
```

## With agent-browser

```sh
npm i -g agent-browser
ab() { agent-browser --cdp "$(chathub --cdp-url)" "$@"; }

ab tab                    # Messenger, WhatsApp, X: one tab each
ab tab t2                 # work in one of them
ab snapshot -i            # what is on the page, with refs (@e1, ...)
ab click @e3
ab fill @e5 "text"
ab screenshot /tmp/chat.png
ab close                  # disconnects; Chathub and its pages stay
```

**Copy example commands** in Settings copies these lines. Pass `--cdp` on
every command: without it agent-browser starts a browser of its own, which is
not signed in to anything.

A service out of sight in Chathub still works: while a command of an agent
waits in its page (or a frame in it), and for 30 s after an agent attached to
it or got an answer there, Chathub keeps drawing it, so clicks, typing,
waits and screenshots work without switching to it. A page an agent only
stays attached to goes back to not drawing.

For Claude Code there is a skill in
[`skills/chathub-web`](../skills/chathub-web/SKILL.md). Link it into your
skills directory:

```sh
ln -s "$PWD/skills/chathub-web" ~/.claude/skills/chathub-web
```

## What an agent can and cannot do

It can do what you can do on those pages: read chats, click, type, send
messages, run JavaScript, take screenshots, read the accessibility tree,
watch the network. Treat turning access on as handing your Messenger,
WhatsApp and X to the programs you run.

Chathub refuses what would break it or you (the agent gets a CDP error that
says why):

| Refused | Why |
| --- | --- |
| `Browser.close`, `Browser.crash`, `Page.crash` | the browser runs every web service |
| `Target.closeTarget`, `Page.close` | a service's window stays open |
| `Target.createTarget`, `Target.createBrowserContext` / `disposeBrowserContext` | no new tabs or profiles: use a service's page (`ab tab`) |
| `Emulation.setDeviceMetricsOverride`, `setVisibleSize`, `Browser.setWindowBounds`, `setContentsSize` | the page is as big as its pane |
| `Browser.setDownloadBehavior`, `Page.setDownloadBehavior` | downloads go where Chathub puts them |
| `Network.clearBrowserCookies`, `deleteCookies`, `setCookie(s)`, `Storage.clearCookies`, `setCookies`, `clearDataForOrigin`, `clearDataForStorageKey`, `deleteStorageBucket`, `IndexedDB.deleteDatabase`, `clearObjectStore`, `deleteObjectStoreEntries`, `DOMStorage.clear`, `setDOMStorageItem`, `removeDOMStorageItem`, `CacheStorage.deleteCache`, `deleteEntry`, `ServiceWorker.unregister`, `stopAllWorkers`, `Storage.runBounceTrackingMitigations`; `Fetch.fulfillRequest` / `continueResponse` with a `Set-Cookie` header | it would sign you out (reading them is allowed) |
| `Page.navigate` to another site, to a URL with `\` or a control character, or a space or `%` in its host, or to a `data:`, `about:` or `blob:` page | a service's page stays on its site (`messenger.com`/`facebook.com`, `whatsapp.com`, `x.com`/`twitter.com`, and their sign-in pages); frames inside it may go anywhere |
| `Target.attachToTarget` / `setAutoAttach` without `flatten: true`, `Target.sendMessageToTarget`, `attachToBrowserTarget`, `exposeDevToolsProtocol`, `setRemoteLocations`, `Tethering.bind`, `Browser.executeBrowserCommand`, `Extensions.*` | not available through Chathub |

These rules stop mistakes. They are not a sandbox: an agent that runs
JavaScript in a page can still do anything that page can.

## Who can connect

- Only programs on this computer: the address is on `127.0.0.1`.
- Only programs running as you: Chathub looks up the user of the other end of
  each connection in the kernel's socket table (`/proc/net/tcp`) and answers
  anyone else `403`. 127.0.0.1 is shared by every user of the computer, and
  the secret is in an agent's command line, which `ps` shows them. A local
  proxy you run (SOCKS, HTTP `CONNECT`) would let others through as you.
- Only programs that know the secret path (128 random bits); any other path
  gets `404`. A program gets the path from `chathub --cdp-url`, through the
  control socket (`0600`, peer uid checked): programs running as you.
- Not web pages: a request with an `Origin` header gets `403`, and the `Host`
  header must be `127.0.0.1:<port>` or `localhost:<port>` (no DNS rebinding).
- No HTTP endpoints (`/json/version`, `/json/list`): only the WebSocket.
- Programs running as you can already read your browser profiles from disk,
  so the address gives them nothing they could not take; it lets them act in
  the pages while Chathub runs.

## How it works

Chathub talks to its Chromium over a pipe (`--remote-debugging-pipe`), not a
port. `src/agents.rs` serves the WebSocket and carries each agent's messages
over the same pipe:

- Each agent gets a browser session of its own
  (`Target.attachToBrowserTarget`), so its target discovery and auto-attach do
  not change Chathub's.
- Its command ids are renumbered into a range of their own (2^30 … 2^31-1;
  Chromium takes only ids that fit an `i32`); Chathub's count up from 1. Replies
  and events in the agent's sessions go back to it, and Chathub never sees
  them; Chathub's own sessions are not open to agents.
- An agent that disconnects is detached from every session it opened. When
  Chromium restarts, or access is turned off, every agent is disconnected.
- A slow agent does not hold Chathub up: each connection has a queue of 4096
  messages, and a write to it may take 10 s; an agent that falls further
  behind is disconnected. An agent may have 1024 commands waiting for the
  browser; more get an error until replies come.

The log shows `[chathub] AI agents: 127.0.0.1:<port>`, `[agents] agent N
connected` and `[agents] agent N left`.
