#!/bin/sh
# Start the spike. From a shell, without taking focus:
#   hyprctl dispatch "hl.dsp.exec_cmd([[$PWD/run.sh]], { workspace = '19 silent', float = true, size = '1280 820', render_unfocused = true })"
cd "$(dirname "$0")"
# linux-dmabuf v4 (with feedback), so clients' Mesa finds the GPU; Mesa no longer
# has EGL_WL_bind_wayland_display, so Qt's default wayland-egl cannot work.
export QT_WAYLAND_HARDWARE_INTEGRATION="${QT_WAYLAND_HARDWARE_INTEGRATION:-linux-dmabuf-v1}"
# the dmabuf plugin needs the GL context on the GUI thread
export QSG_RENDER_LOOP="${QSG_RENDER_LOOP:-basic}"
# Round the window's DPR up to an integer (1.25 -> 2; Hyprland downscales the
# window). Then window DPR == wl_output scale, which Qt's QWaylandQuickItem
# assumes: otherwise hover positions are off and viewport-scaled buffers
# (Chromium) are drawn cropped.
export QT_SCALE_FACTOR_ROUNDING_POLICY="${QT_SCALE_FACTOR_ROUNDING_POLICY:-Ceil}"
export QT_FORCE_STDERR_LOGGING=1 QSG_INFO=1
./nested-compositor "$@" > /tmp/ncspike.log 2>&1
echo "exit status $?" >> /tmp/ncspike.log
