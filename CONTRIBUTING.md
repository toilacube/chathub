# Contributing

Issues and pull requests are welcome.

## Setup

- Linux with a Wayland session, a Vulkan driver, Chromium, `wl-clipboard`.
- [rustup](https://rustup.rs): the toolchain is pinned in
  `rust-toolchain.toml` and installed on the first build.
- For the UI tests: `foot` and `bash` (the stand-in apps) and Python 3.

```sh
bin/build                 # target/release/chathub
bin/test                  # unit tests and the headless UI tests
```

## Before a pull request

- `bin/test` passes. A change you can see or touch comes with a UI scenario
  or a new check in one (`docs/testing.md`), and screenshots from
  `tests/ui/shots/` in the pull request.
- A change that could cost CPU or memory comes with a `perf` run before and
  after (`docs/performance.md`).
- New interface strings are added to `i18n/vi.json`; a unit test checks the
  catalog covers every string.
- Tests never touch the real desktop, accounts or clipboard: use the
  stand-ins, `CHATHUB_DESKTOP=log`, `DBUS_SESSION_BUS_ADDRESS=disabled:` and
  throwaway profiles, as `tests/ui/run.py` does.

## Code

- Comments say why, in plain words; module docs (`//!`) say what a module owns.
- `docs/architecture.md` maps the modules. Keep it current when you move
  responsibilities around.
- The Qt app in `legacy/` gets fixes only when they help compare or port.
