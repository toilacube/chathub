#!/bin/sh
d="$(cd "$(dirname "$0")" && pwd)"
"$d/ctl" quit 2>/dev/null; sleep 2
hyprctl dispatch "hl.dsp.exec_cmd([[$d/run.sh]], { workspace = '19 silent', float = true, size = '1280 820', render_unfocused = true })" >/dev/null
for i in 1 2 3 4 5 6 7 8 9 10; do [ -S "$XDG_RUNTIME_DIR/ncspike.sock" ] && "$d/ctl" eval 1 >/dev/null 2>&1 && break; sleep 0.5; done
echo restarted
