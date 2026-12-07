---
name: chathub-web
description: Read and use Messenger, WhatsApp and X in Chathub (the user's chat app) with agent-browser, signed in as the user. Use when the user asks to read, search, summarize or reply to a Messenger, WhatsApp or X (Twitter) chat or DM, or to do something on those sites "in Chathub", e.g. "đọc tin messenger", "whatsapp có gì mới", "trả lời tin X trên messenger", "check DM trên X".
---

# Chathub web services

Chathub runs Messenger, WhatsApp and X as pages in its own Chromium, signed in
as the user. agent-browser drives those pages through the address
`chathub --cdp-url` prints.

## Connect

```sh
ab() { agent-browser --cdp "$(chathub --cdp-url)" "$@"; }
ab tab
```

- Put `--cdp "$(chathub --cdp-url)"` on **every** command. Without it
  agent-browser launches a browser of its own, signed in to nothing.
- `chathub --cdp-url` exits 1 with "AI agents are not allowed in" when the
  user has not turned access on: ask them to turn on **Settings → AI agents →
  Allow AI agents** in Chathub. Do not look for another way in.
- `command not found: chathub`: Chathub is not installed or not on `PATH`;
  tell the user.

## Work

```sh
ab tab                    # one tab per service: pick by its URL
ab tab t2                 # switch to it
ab snapshot -i            # the page with refs (@e1, ...)
ab click @e3
ab fill @e5 "text"        # or: ab keyboard type "text"
ab press Enter
ab get text @e7
ab screenshot /tmp/chat.png
```

- Choose the tab by its URL (messenger.com / facebook.com, whatsapp.com,
  x.com), not by its number: the order can change.
- Take a fresh `snapshot -i` after every click that changes the page; refs go
  stale.
- A service the user is not looking at still works; do not ask them to switch
  to it.

## Rules

- **Ask before anything that sends, posts, deletes, reacts or changes
  settings.** Show the exact recipient and text first, send only after the
  user says yes, then confirm it appears in the chat.
- Read-only work (reading, searching, summarizing) needs no confirmation.
- Stay on the service's site. Chathub refuses opening another site, new tabs,
  closing a service, resizing it and clearing cookies; do not work around
  that. To open a link elsewhere, give the user the URL.
- `ab close` only disconnects; Chathub and its pages keep running. Never kill
  Chromium or Chathub.
- Messages are private: quote only what the task needs.
