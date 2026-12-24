#!/usr/bin/env bash
#
# Run a command on an X display with a window manager running (#2343).
#
# Xvfb on its own has no window manager, and without one nothing gives a
# window the focus. In the Electron tests the page then never reports
# document.hasFocus(), and the browser refuses its clipboard writes. This
# starts a window manager on $DISPLAY, waits until it manages the display,
# runs the command, and stops the window manager again.
#
# Usage, inside the display xvfb-run makes:
#   xvfb-run -a tools/with-window-manager.sh openbox npm test
#
# The first argument is the window manager's command: openbox (what ci.yml and
# release.yml install), fluxbox, metacity, or any other that sets the EWMH
# _NET_SUPPORTING_WM_CHECK property, which is how this tells it is up.
# Needs xprop (Debian and Ubuntu: x11-utils).
#
# It runs nothing and exits 2 when DISPLAY is unset, when xprop or the window
# manager can't be found, when the display already has a window manager, or
# when the window manager exits or doesn't manage the display within
# FIELDGLASS_WM_WAIT seconds (default 30: Fluxbox took about 9 s to start on
# a fresh Ubuntu 24.04). A run that would go on without a
# window manager is the failure this exists to prevent, so it never falls
# back to the bare display. It also exits 2 if the window manager is gone by
# the time the command ends. Otherwise it exits with the command's status.
# A TERM or INT sent to it is passed on to the command as a TERM.
set -uo pipefail

die() { printf 'with-window-manager: %s\n' "$*" >&2; exit 2; }

[ "$#" -ge 2 ] || die "usage: $0 WINDOW_MANAGER COMMAND [ARG...]"
wm="$1"
shift
[ -n "${DISPLAY:-}" ] || die "DISPLAY is not set; run this inside xvfb-run"
command -v xprop >/dev/null || die "xprop not found (Debian and Ubuntu: apt install x11-utils)"
command -v "$wm" >/dev/null || die "window manager '$wm' not found"
wait_s="${FIELDGLASS_WM_WAIT:-30}"
case "$wait_s" in
  '' | *[!0-9]*) die "FIELDGLASS_WM_WAIT must be a whole number of seconds, not '$wait_s'" ;;
esac

# The window that a running EWMH window manager names on the root window,
# when that window names itself back (the spec's check that the property
# is not left over from one that has gone). Empty when there is none.
wm_check_window() {
  local id self
  id="$(xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | sed -n 's/^_NET_SUPPORTING_WM_CHECK(WINDOW): window id # \(0x[0-9a-fA-F]*\)$/\1/p')"
  [ -n "$id" ] || return 0
  self="$(xprop -id "$id" _NET_SUPPORTING_WM_CHECK 2>/dev/null | sed -n 's/^_NET_SUPPORTING_WM_CHECK(WINDOW): window id # \(0x[0-9a-fA-F]*\)$/\1/p')"
  [ "$self" = "$id" ] && printf '%s\n' "$id"
}

xprop -root >/dev/null 2>&1 || die "can't reach the X display $DISPLAY"
# One already running would be left in charge, and taken for the one
# started here.
[ -z "$(wm_check_window)" ] || die "the display $DISPLAY already has a window manager"

# Started without the session manager or the session bus a desktop shell
# may have exported, which belong to another display.
env -u SESSION_MANAGER -u DBUS_SESSION_BUS_ADDRESS "$wm" &
wm_pid=$!
# shellcheck disable=SC2317  # run by the EXIT trap below, which shellcheck can't follow
stop_wm() {
  kill -0 "$wm_pid" 2>/dev/null || return 0
  kill -TERM "$wm_pid" 2>/dev/null
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    kill -0 "$wm_pid" 2>/dev/null || { wait "$wm_pid" 2>/dev/null; return 0; }
    sleep 0.2
  done
  kill -KILL "$wm_pid" 2>/dev/null
  wait "$wm_pid" 2>/dev/null
}
trap stop_wm EXIT
# A TERM or INT (a CI step canceled, Ctrl+C) is passed on to the command
# once it runs, as a TERM, and the wrapper waits for it to end. INT goes as
# TERM because a command a script starts in the background ignores INT.
# Before the command runs, either ends the wrapper, which stops the window
# manager on the way out.
cmd_pid=
# shellcheck disable=SC2317  # run by the TERM and INT traps below
on_signal() {
  if [ -n "$cmd_pid" ]; then
    kill -TERM "$cmd_pid" 2>/dev/null
  else
    exit "$1"
  fi
}
trap 'on_signal 143' TERM
trap 'on_signal 130' INT

deadline=$((SECONDS + wait_s))
until [ -n "$(wm_check_window)" ]; do
  kill -0 "$wm_pid" 2>/dev/null || die "the window manager '$wm' exited before it managed $DISPLAY"
  [ "$SECONDS" -lt "$deadline" ] || die "the window manager '$wm' didn't manage $DISPLAY within ${wait_s}s"
  sleep 0.1
done
printf 'with-window-manager: %s manages %s (pid %s)\n' "$wm" "$DISPLAY" "$wm_pid" >&2

# In the background so the traps above can run while it does, with the
# wrapper's own stdin (a background command would otherwise get /dev/null).
"$@" <&0 &
cmd_pid=$!
# A trapped signal ends a wait early (status above 128) while the command
# may still be running, so wait again until it has ended, and take the
# status it ended with.
wait "$cmd_pid"
rc=$?
while kill -0 "$cmd_pid" 2>/dev/null; do
  wait "$cmd_pid"
  rc=$?
done
if [ "$rc" -gt 128 ]; then
  wait "$cmd_pid" 2>/dev/null
  late=$?
  [ "$late" -eq 127 ] || rc=$late
fi
kill -0 "$wm_pid" 2>/dev/null || die "the window manager '$wm' exited while the command ran (its status was $rc)"
exit "$rc"
