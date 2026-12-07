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
`report.json`. `CHATHUB_BIN=<binary>` measures another build, for a before and
after.

## Setup

- Intel Core Ultra 5 250K Plus with its integrated GPU (Arrow Lake, Vulkan),
  62 GiB of RAM, Arch Linux, release build.
- Rune runs headless and draws every frame at the given rate (60 fps, as a
  60 Hz monitor would at worst; a real window draws only when something
  changed, so idle numbers here are an upper bound).
- Three web services (the local test page as Messenger, WhatsApp and X) in one
  Chromium; a Zalo stand-in (`foot`, which draws into shm buffers); a Telegram
  stand-in that draws on the GPU like the real Telegram, Slack and Zalo
  (`tests/ui/web/animate.html`, a full-window canvas redrawn every frame, as a
  Chromium app window of its own); a Slack stand-in that crashes and restarts.
- A sampler reads `/proc` every 0.25 s: CPU time (user + system) per process,
  and every second PSS (proportional set size: shared pages split between the
  processes that map them), grouped as Chathub's own process, Chromium's
  processes (the services' Chromium and the Telegram stand-in's, about 20
  processes), and the apps. The harness's fake clipboard helper is left out.
  CPU is counted per process, so an app that crashes and restarts inside a
  phase is counted too.

The phases of the script:

1. a desktop app on screen, idle (9–16 s);
2. that app printing as fast as it can (`seq 1 999999999` in foot, 19–27.5 s),
   a full-window redraw every frame into shm buffers, which Chathub copies on
   the CPU;
3. a web service on screen, idle (31–40 s);
4. split view, web service and desktop app side by side, idle (43–50 s);
5. the GPU app on screen, drawing every frame (54–62 s): a full-window
   dmabuf every frame, as Telegram, Slack or Zalo send while they animate or
   scroll.

## Results

CPU is % of one core; memory is mean PSS in the phase. Measured on a busy
desktop (a VM and other programs running), so a few tenths of a percent are
noise.

### 2560×1440 monitor at 1.25× (window 2048×1152 logical), 60 fps

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 2.5% | 0.9% | 0.0% | 111 MiB | 472 MiB | 44 MiB |
| Desktop app printing non-stop | 121% | 0.6% | 266% | 149 MiB | 463 MiB | 54 MiB |
| Web service, idle | 2.5% | 0.5% | 0.0% | 112 MiB | 444 MiB | 54 MiB |
| Split view, idle | 2.3% | 0.6% | 0.0% | 68 MiB | 443 MiB | 28 MiB |
| GPU app drawing every frame | 4.3% | 11.0% | 0.0% | 70 MiB | 447 MiB | 28 MiB |

Frame CPU on the UI thread: p50 0.33 ms, p95 13.8 ms, p99 14.6 ms; 3 frames
of 4140 over the 16.7 ms budget. Rune counts frames for the whole run, not per
phase; the slow frames are the printing phase's (at 1200×800 no frame comes
near the budget). The printing phase varies from run to run with how fast
`seq` floods the terminal: 1.1 to 1.4 cores for Chathub.

### 1200×800 at 1×, 60 fps

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 2.8% | 0.6% | 0.0% | 48 MiB | 447 MiB | 13 MiB |
| Desktop app printing non-stop | 10.2% | 0.9% | 191% | 55 MiB | 452 MiB | 18 MiB |
| Web service, idle | 2.8% | 0.3% | 0.0% | 56 MiB | 415 MiB | 18 MiB |
| Split view, idle | 2.7% | 0.4% | 0.0% | 53 MiB | 433 MiB | 15 MiB |
| GPU app drawing every frame | 4.9% | 13.3% | 0.0% | 53 MiB | 439 MiB | 15 MiB |

Frame CPU: p50 0.41 ms, p95 0.94 ms, p99 1.12 ms; none of 4140 frames over
budget.

### 1200×800 at 1×, 2 fps

Closer to a real window at rest, which draws only on change:

| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS | Apps PSS |
| --- | --- | --- | --- | --- | --- | --- |
| Desktop app, idle | 0.3% | 1.2% | 0.0% | 48 MiB | 462 MiB | 13 MiB |
| Desktop app printing non-stop | 4.9% | 0.9% | 181% | 59 MiB | 442 MiB | 18 MiB |
| Web service, idle | 0.3% | 0.7% | 0.0% | 59 MiB | 431 MiB | 18 MiB |
| Split view, idle | 0.5% | 0.5% | 0.0% | 46 MiB | 432 MiB | 15 MiB |
| GPU app drawing every frame | 1.0% | 13.6% | 0.0% | 46 MiB | 429 MiB | 15 MiB |

### Before Rune read the apps' GPU buffers (0.4)

The same runs with 0.4's binary, one after the other with the runs above.
0.4 copied every dmabuf on the CPU, as `CHATHUB_DMABUF_COPY=1` still does:

| Setup | Phase | Chathub CPU 0.4 → now | Chathub PSS 0.4 → now |
| --- | --- | --- | --- |
| 2560×1440 at 1.25×, 60 fps | GPU app drawing every frame | 93.8% → 4.3% | 227 → 70 MiB |
| 2560×1440 at 1.25×, 60 fps | Desktop app, idle | 2.9% → 2.5% | 250 → 111 MiB |
| 1200×800, 60 fps | GPU app drawing every frame | 9.5% → 4.9% | 70 → 53 MiB |
| 1200×800, 2 fps | GPU app drawing every frame | 5.0% → 1.0% | 70 → 46 MiB |

At 2560×1440 Rune's frames over budget went from 139 of 4140 to 3, and frame
CPU p99 from 21.0 to 14.6 ms. Chathub's memory drops in every phase because it
no longer keeps a CPU copy of each web page's and app's window (peak at
2560×1440: 320 → 181 MiB).

### Startup

The harness reads the log about every 0.25 s, so these times are upper bounds.
With the stand-ins at 60 fps, the compositor listens and the first desktop app
and web service windows are on screen by 0.27 s after launch, and the first
page icon reaches the sidebar by 0.82 s (in the 2 fps run: windows by 0.81 s,
the icon by 1.37 s). Real apps take longer to start themselves (Telegram and
Slack: a few seconds), which is outside Chathub.

### Binary

48 MB stripped. The release profile keeps line tables (`debug = 1`) for
readable backtraces, which makes the unstripped binary 418 MB; packages strip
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

- **shm buffers are still copied on the CPU.** An app that draws without the
  GPU (foot here; XRGB dmabufs too) has every commit copied whole into a Rune
  image before it is uploaded. An idle app costs nothing, but one that redraws
  its whole window every frame at 2560×1440 keeps 1.1–1.4 cores busy in
  Chathub (the printing phase above), and frames on the UI thread reach
  14–16 ms. Copying only the damaged region is the planned fix. The real
  Telegram, Slack, Zalo and the web services draw on the GPU, so they take
  the dmabuf path (the GPU app phase).
- **Memory grows with the window size**, mostly for shm apps, whose surfaces
  keep their own copy: about 110 MiB for Chathub at 2560×1440 with foot on
  screen against about 50 MiB at 1200×800.
- Chromium's own processes stay at about 225–230 MiB for three light pages
  (the table's Chromium column adds the Telegram stand-in's Chromium); real
  sites cost more (above).
