# Performance

Measured with the `perf` UI scenario (`tests/ui/perf.json`), which anyone can
rerun:

```sh
cargo build --release
python3 -I tests/ui/run.py perf                                    # 1200×800, 2 fps
CHATHUB_PERF_FPS=60 python3 -I tests/ui/run.py perf                # 1200×800, 60 fps
CHATHUB_TEST_SIZE=2048x1152 CHATHUB_TEST_SCALE=1.25 CHATHUB_PERF_FPS=60 \
  python3 -I tests/ui/run.py perf                                  # 2560×1440 monitor at 1.25×
```

Each run writes `tests/ui/shots/perf-<size>-<scale>-<fps>/report.md` and
`report.json`.

## Setup

- Intel Core Ultra 5 250K Plus with its integrated GPU (Arrow Lake, Vulkan),
  62 GiB of RAM, Arch Linux, release build.
- Rune runs headless and draws every frame at the given rate (60 fps, as a
  60 Hz monitor would at worst; a real window draws only when something
  changed, so idle numbers here are an upper bound).
- Three web services (the local test page as Messenger, WhatsApp and X) in one
  Chromium, Telegram and Zalo stand-ins (`foot`), a Slack stand-in that crashes
  and restarts.
- A sampler reads `/proc` every 0.25 s: CPU time (user + system) and PSS
  (proportional set size: shared pages split between the processes that map
  them) for Chathub's own process, Chromium's processes, and the apps.

The phases of the script:

1. a desktop app on screen, idle (9–16 s);
2. that app printing as fast as it can (`seq 1 999999999` in foot, 19–27 s),
   a worst case for a desktop app: a full-window redraw every frame;
3. a web service on screen, idle (31–40 s);
4. split view, web service and desktop app side by side, idle (43–50 s).

## Results

CPU is % of one core; memory is mean PSS in the phase.

### 2560×1440 monitor at 1.25× (window 2048×1152 logical), 60 fps

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS (10 processes) | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 2.7% | 0.3% | 0.1% | 269 MiB | 230 MiB | 74 MiB |
| Desktop app printing non-stop | 106% | 0.6% | 272% | 302 MiB | 230 MiB | 84 MiB |
| Web service, idle | 3.0% | 0.2% | 0.1% | 269 MiB | 232 MiB | 84 MiB |
| Split view, idle | 3.0% | 0.3% | 0.1% | 225 MiB | 233 MiB | 58 MiB |

Frame CPU on the UI thread: p50 0.42 ms, p95 12.8 ms, p99 13.2 ms; 1 frame of
3420 over the 16.7 ms budget. The p95 comes from the printing phase.

### 1200×800 at 1×, 60 fps

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS (10 processes) | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 1.6% | 0.4% | 0.0% | 71 MiB | 223 MiB | 27 MiB |
| Desktop app printing non-stop | 8.2% | 0.4% | 203% | 75 MiB | 223 MiB | 32 MiB |
| Web service, idle | 1.6% | 0.1% | 0.1% | 75 MiB | 226 MiB | 32 MiB |
| Split view, idle | 2.4% | 0.2% | 0.2% | 73 MiB | 227 MiB | 29 MiB |

Frame CPU: p50 0.22 ms, p95 0.75 ms, p99 0.82 ms; none of 3420 frames over
budget.

At 2 fps (closer to a real window at rest), the same window: Chathub 0.2–0.3%
idle, 4.4% while the app prints.

### Startup

With the stand-ins, the compositor listens 0.26 s after launch, and the first
desktop app and web service windows are on screen by the next sample (within
0.25 s after that); the first page icon reaches the sidebar at 0.8 s. Real apps
take longer to start themselves (Telegram and Slack: a few seconds), which is
outside Chathub.

### Binary

48 MB stripped. The release profile keeps line tables (`debug = 1`) for
readable backtraces, which makes the unstripped binary 415 MB; packages strip
it.

## Web services on real sites

Measured during development (`LEAN_FLAGS` in `src/web.rs`): one service's
login page went from 489 to 370 MiB PSS with the lean flags and
`--disable-gpu`; each further service on a real site adds 264–283 MiB PSS,
because services share one browser, GPU and network process and add only a
renderer. Left out on purpose: `--single-process`, `--no-zygote`,
`--no-sandbox`, `--disable-site-isolation-trials` (unsafe or unstable) and
`--enable-low-end-device-mode` (draws pages banded and off color).

Sleeping (off by default) closes a service's window after 15 minutes out of
sight and frees its renderer.

## Known costs

- **Client buffers are copied on the CPU.** Rune cannot import a client's GPU
  buffer yet, so every commit copies the whole surface into a Rune image (shm
  directly, dmabuf through a mapped read) before it is uploaded. An idle app
  costs nothing, but an app that redraws its whole window every frame at
  2560×1440 keeps about one core busy in Chathub (the printing phase above),
  and frames on the UI thread reach 12–13 ms. Copying only the damaged region,
  and importing dmabufs on the GPU once Rune can, are the planned fixes.
- **Memory grows with the window size**, because each surface keeps its own
  copy: about 270 MiB for Chathub at 2560×1440 against 75 MiB at 1200×800.
- Chromium's own processes stay at about 230 MiB for three light pages; real
  sites cost more (above).
