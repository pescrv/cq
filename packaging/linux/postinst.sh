#!/bin/sh
set -eu
# cq-sentinel.service joins plugdev; Fedora and friends do not ship that group,
# and systemd refuses to start a unit that names a missing one.
if ! getent group plugdev >/dev/null 2>&1 && command -v groupadd >/dev/null 2>&1; then
  groupadd --system plugdev || true
fi
if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules || true
  udevadm trigger --subsystem-match=usb || true
fi
