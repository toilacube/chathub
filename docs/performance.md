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
- A sampler reads `/proc` every 0.25 s: CPU time (user + system) per process,
  and every second PSS (proportional set size: shared pages split between the
  processes that map them), grouped as Chathub's own process, Chromium's
  processes, and the apps. The harness's fake clipboard helper is left out.
  CPU is counted per process, so an app that crashes and restarts inside a
  phase is counted too.

The phases of the script:

1. a desktop app on screen, idle (9–16 s);
2. that app printing as fast as it can (`seq 1 999999999` in foot, 19–27.5 s),
   a worst case for a desktop app: a full-window redraw every frame;
3. a web service on screen, idle (31–40 s);
4. split view, web service and desktop app side by side, idle (43–50 s).

## Results

CPU is % of one core; memory is mean PSS in the phase.

### 2560×1440 monitor at 1.25× (window 2048×1152 logical), 60 fps

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS (10 processes) | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 2.4% | 0.4% | 0.0% | 268 MiB | 226 MiB | 68 MiB |
| Desktop app printing non-stop | 138% | 0.7% | 258% | 310 MiB | 226 MiB | 77 MiB |
| Web service, idle | 2.6% | 0.2% | 0.0% | 269 MiB | 229 MiB | 77 MiB |
| Split view, idle | 2.7% | 0.6% | 0.0% | 208 MiB | 229 MiB | 51 MiB |

Frame CPU on the UI thread: p50 0.32 ms, p95 15.1 ms, p99 16.3 ms; 16 frames
of 3420 over the 16.7 ms budget. Rune counts frames for the whole run, not per
phase; the slow frames are most likely the printing phase's (at 1200×800 no
frame comes near the budget). The printing phase varies from run to run with
how fast `seq` floods the terminal: about 1.4 cores for Chathub in this run,
about 1.1 in an earlier one.

### 1200×800 at 1×, 60 fps

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS (10 processes) | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 2.5% | 0.3% | 0.0% | 70 MiB | 221 MiB | 21 MiB |
| Desktop app printing non-stop | 9.6% | 0.7% | 200% | 74 MiB | 222 MiB | 26 MiB |
| Web service, idle | 2.5% | 0.3% | 0.0% | 74 MiB | 225 MiB | 26 MiB |
| Split view, idle | 2.4% | 0.1% | 0.0% | 72 MiB | 225 MiB | 23 MiB |

Frame CPU: p50 0.32 ms, p95 0.91 ms, p99 1.07 ms; none of 3420 frames over
budget.

### 1200×800 at 1×, 2 fps

Closer to a real window at rest, which draws only on change:

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS (10 processes) | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 0.2% | 0.5% | 0.0% | 71 MiB | 224 MiB | 20 MiB |
| Desktop app printing non-stop | 4.7% | 0.2% | 201% | 74 MiB | 224 MiB | 26 MiB |
| Web service, idle | 0.2% | 0.6% | 0.0% | 74 MiB | 227 MiB | 25 MiB |
| Split view, idle | 0.3% | 0.2% | 0.0% | 73 MiB | 228 MiB | 24 MiB |

### Startup

The harness reads the log about every 0.25 s, so these times are upper bounds.
With the stand-ins at 60 fps, the compositor listens and the first desktop app
and web service windows are on screen by 0.27 s after launch, and the first
page icon reaches the sidebar by 0.79 s (in the 2 fps run: windows by 0.80 s,
the icon by 1.34 s). Real apps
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
  2560×1440 keeps 1–1.4 cores busy in Chathub (the printing phase above),
  and frames on the UI thread reach 15–16 ms. Copying only the damaged region,
  and importing dmabufs on the GPU once Rune can, are the planned fixes.
- **Memory grows with the window size**, because each surface keeps its own
  copy: about 270 MiB for Chathub at 2560×1440 (310 MiB while an app redraws,
  339 MiB at peak) against 70–75 MiB at 1200×800.
- Chromium's own processes stay at about 225–230 MiB for three light pages; real
  sites cost more (above).
