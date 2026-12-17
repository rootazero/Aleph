#!/usr/bin/env bash
set -euo pipefail
umask 077
if [[ $# != 5 ]]; then
    echo "Usage: $0 ARCHIVE SHA256_MANIFEST CARGO_LOCK SQLITE_SOURCE_DIR PRIVATE_EVIDENCE_PARENT" >&2
    exit 2
fi
script_dir=$(cd -- "$(dirname -- "$0")" && pwd)
archive=$(realpath -e -- "$1")
manifest=$(realpath -e -- "$2")
cargo_lock=$(realpath -e -- "$3")
sqlite_source=$(realpath -e -- "$4")
evidence_parent=$(realpath -e -- "$5")
[[ $(id -u) != 0 ]]
source /etc/os-release
[[ $ID == debian && $VERSION_ID == 13 && $(uname -m) == x86_64 ]]
[[ -z $(ss -H -ltn 'sport = :18790') ]] || { echo 'Port 18790 is occupied in this network namespace' >&2; exit 2; }
ip -o link show dev lo | grep -q '<LOOPBACK,UP,'
[[ $(stat -c '%u %a' "$evidence_parent") == "$(id -u) 700" ]]
run=$(mktemp -d "$evidence_parent/gtk-motion.XXXXXX")
printf 'GTK replay evidence: %s\n' "$run"
exec > "$run/result.log" 2>&1
private_runtime=$(mktemp -d "$HOME/.aleph-motion.XXXXXX")
finish() {
    local status=$? mount="$private_runtime/runtime/doc"
    if mountpoint -q "$mount"; then
        if ! fusermount3 -uz "$mount" && mountpoint -q "$mount"; then
            printf 'Could not unmount the fixture portal at %s\n' "$mount" >&2
            status=2
        fi
    fi
    if ! mountpoint -q "$mount"; then rm -r -- "$private_runtime" || status=2; fi
    printf '%s\n' "$status" > "$run/result.exit"
    exit "$status"
}
trap finish EXIT
printf 'uid=%s user=%s Debian=%s kernel=%s\n' "$(id -u)" "$(id -un)" "$(</etc/debian_version)" "$(uname -m)"
ip -o link show dev lo
mapfile -t checksums < "$manifest"
[[ ${#checksums[@]} == 1 ]]
read -r checksum filename <<< "${checksums[0]}"
[[ $checksum =~ ^[0-9a-f]{64}$ && $filename == "$(basename -- "$archive")" ]]
[[ $filename == Aleph-*-linux-x86_64.tar.gz ]]
(cd -- "$(dirname -- "$archive")"; printf '%s  %s\n' "$checksum" "$filename" | sha256sum --check --strict)
printf 'Archive SHA-256 %s\n' "$checksum"
tar -xzf "$archive" -C "$run"
install_dir="$run/Aleph"
launcher="$install_dir/Aleph"
core_exe="$install_dir/aleph-server"
[[ -x $launcher && -x $core_exe ]]
terminal=("$install_dir"/aleph-providers/terminal/*/aleph-terminal-provider)
[[ ${#terminal[@]} == 1 && -x ${terminal[0]} ]]
for path in "$launcher" "$core_exe" "${terminal[0]}"; do
    namei -l "$path"
    sha256sum "$path"
done
/usr/bin/python3 - "$install_dir" "$launcher" "$core_exe" "${terminal[0]}" <<'PERMISSIONS'
import os
from pathlib import Path
import stat
import sys

install = Path(sys.argv[1]).resolve(strict=True)
for raw in sys.argv[2:]:
    path = Path(raw).resolve(strict=True)
    assert path.is_relative_to(install) and path.is_file(), path
    for item in (path, *path.parents):
        info = item.stat()
        assert info.st_uid in (0, os.getuid()), item
        assert not info.st_mode & (stat.S_IWGRP | stat.S_IWOTH), item
print('Application, Core and Terminal provider have trusted path ownership and modes')
PERMISSIONS
for directory in home aleph config data; do install -d -m 700 "$run/$directory"; done
install -d -m 700 "$run/config/gtk-4.0" "$private_runtime/runtime" "$private_runtime/tmp" "$private_runtime/cache"
printf '[Settings]\ngtk-enable-animations=true\n' > "$run/config/gtk-4.0/settings.ini"
cat > "$run/aleph/config.toml" <<'CONFIG'
[gateway]
host = "127.0.0.1"
port = 18790
[gateway.tls]
enabled = false
[agents]
[[agents.list]]
id = "main"
name = "Main Agent"
default = true
[memory]
enabled = false
[heartbeat]
enabled = false
[mcp]
enabled = false
[skills.provider]
enabled = false
CONFIG
sqlite_crate=$(awk '/^name = "libsqlite3-sys"$/ {getline; gsub(/"/, "", $3); print "libsqlite3-sys-" $3; exit}' "$cargo_lock")
[[ -n $sqlite_crate && $(basename -- "$(dirname -- "$sqlite_source")") == "$sqlite_crate" ]]
sqlite_version=$(awk '/^#define SQLITE_VERSION / {gsub(/"/, "", $3); print $3; exit}' "$sqlite_source/sqlite3.h")
cc -O1 -fPIC -shared -Wl,-soname,libsqlite3.so.0 -o "$run/libsqlite3.so.0" "$sqlite_source/sqlite3.c" -lm -ldl -lpthread
[[ $(LD_PRELOAD="$run/libsqlite3.so.0" /usr/bin/python3 -c 'import sqlite3; print(sqlite3.sqlite_version)') == "$sqlite_version" ]]
printf 'SQLite matched to Core: %s\n' "$sqlite_version"
source "$script_dir/../lib/scratch_home.sh"
qa_redirect_home "$run"
export ALEPH_HOME="$run/aleph" XDG_CONFIG_HOME="$run/config" XDG_DATA_HOME="$run/data" XDG_CACHE_HOME="$private_runtime/cache" XDG_RUNTIME_DIR="$private_runtime/runtime" TMPDIR="$private_runtime/tmp"
export ALEPH_SHELL_HOTKEY=disabled NO_AT_BRIDGE=0 GTK_MODULES=gail:atk-bridge GTK_IM_MODULE=ibus XMODIFIERS=@im=ibus
export PYTHONPATH="$script_dir"
unset IBUS_ADDRESS
export launcher core_exe run sqlite_version script_dir
# Core's signal path and its cron join can complete at different times.
timeout -k 10 220 dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24' bash -euo pipefail -s <<'INNER'
wm='' ibus_pid='' provider='' host='' core=''
owned() {
  [[ -n $1 && $(readlink "/proc/$1/exe" || :) == "$2" ]] && grep -zFxq "ALEPH_HOME=$ALEPH_HOME" "/proc/$1/environ"
}
stop_child() {
    local pid=$1 executable=$2 i
    [[ -n $pid ]] || return 0
    if owned "$pid" "$executable"; then
        kill -TERM "$pid" 2>/dev/null || :
        for ((i=0;i<15;i++)); do if ! owned "$pid" "$executable"; then break; fi; sleep .2; done
        if owned "$pid" "$executable"; then kill -KILL "$pid" 2>/dev/null || :; fi
    elif kill -0 "$pid" 2>/dev/null; then
        printf 'Could not verify cleanup process %s for %s\n' "$pid" "$executable" >&2
        return 2
    fi
    wait "$pid" 2>/dev/null || :
}
cleanup() {
    local status=$? pid
    trap - EXIT
    for pid in $(pgrep -u "$(id -u)" -x aleph-server || :); do
        if owned "$pid" "$core_exe"; then kill -INT "$pid" 2>/dev/null || :; fi
    done
    stop_child "$host" "$launcher" || status=2
    stop_child "$provider" "$(readlink -f /usr/bin/python3)" || status=2
    stop_child "$ibus_pid" /usr/bin/ibus-daemon || status=2
    stop_child "$wm" /usr/bin/openbox || status=2
    exit "$status"
}
trap cleanup EXIT
dbus-update-activation-environment DISPLAY XAUTHORITY
openbox > "$run/openbox.log" 2>&1 & wm=$!
for ((i=0;i<50;i++)); do if wmctrl -m > "$run/wm.txt" 2>/dev/null; then break; fi; sleep .1; done
grep -q '^Name: Openbox' "$run/wm.txt"
ibus-daemon --xim --panel=disable --cache=refresh > "$run/ibus-daemon.log" 2>&1 & ibus_pid=$!
for ((i=0;i<60;i++)); do
    kill -0 "$ibus_pid"
    IBUS_ADDRESS=$(timeout 2 ibus address 2>/dev/null || :)
    [[ $IBUS_ADDRESS != unix:* ]] || break
    sleep .2
done
[[ $IBUS_ADDRESS == unix:* ]] || { echo 'IBus did not publish its session address'; exit 1; }
export IBUS_ADDRESS
engine=''
for ((i=0;i<60;i++)); do
    ibus engine libpinyin > "$run/ibus.log" 2>&1 || :
    engine=$(ibus engine 2>/dev/null || :)
    [[ $engine != libpinyin ]] || break
    sleep .25
done
[[ $engine == libpinyin ]]; echo 'IBus engine: libpinyin'
/usr/bin/python3 - "$run" > "$run/provider-process.log" 2>&1 <<'PROVIDER' &
from pathlib import Path
import signal
import sys
from fixture_provider import install
root = Path(sys.argv[1])
provider = install(root / 'aleph', root / 'reply-ready', root / 'reply-release',
                   root / 'unused-web-release', root / 'provider.log')
(root / 'provider-started').touch()
signal.pause()
PROVIDER
provider=$!
for ((i=0;i<60;i++)); do [[ ! -f "$run/provider-started" ]] || break; kill -0 "$provider"; sleep .1; done
[[ -f "$run/provider-started" ]]
setsid "$launcher" > "$run/desktop.log" 2>&1 & host=$!
for ((i=0;i<160;i++)); do
    if curl -fs --max-time 1 http://127.0.0.1:18790/health > "$run/health.json"; then break; fi
    kill -0 "$host"; sleep .4
done
if [[ ! -s $run/health.json ]]; then
    echo 'The archive Core did not become healthy on the isolated loopback'
    for log in "$ALEPH_HOME"/logs/aleph-server.log.* "$run/desktop.log"; do
        if [[ -f $log ]]; then tail -20 "$log"; fi
    done
    exit 1
fi
for ((i=0;i<60;i++)); do
    window=$(wmctrl -lGp | awk -v p="$host" '$3==p && $6>=600 && $7>=400 && $0 ~ /Aleph/ {print;exit}' || :)
    [[ -z $window ]] || break
    kill -0 "$host"; sleep .25
done
wmctrl -lGp > "$run/windows.txt" || :
[[ -n $window ]] || { echo 'No visible, large Aleph GTK window'; exit 1; }
read -r xid _ _ _ _ width height _ <<< "$window"
wmctrl -ia "$xid"
xwininfo -id "$xid" > "$run/window-state.txt"
grep -q 'Map State: IsViewable' "$run/window-state.txt"
for pid in $(pgrep -u "$(id -u)" -x aleph-server); do if owned "$pid" "$core_exe"; then [[ -z $core ]]; core=$pid; fi; done
[[ -n $core ]]; printf 'owned native host=%s Core=%s window=%s\n' "$host" "$core" "$window"
[[ $(readlink "/proc/$host/ns/net") == "$(readlink /proc/self/ns/net)" ]]
[[ $(readlink "/proc/$core/ns/net") == "$(readlink /proc/self/ns/net)" ]]
printf 'Native window and Core network namespace: %s\n' "$(readlink /proc/self/ns/net)"
ipc=("$TMPDIR"/aleph-ipc-*/gw.sock)
[[ ${#ipc[@]} == 1 && -S ${ipc[0]} ]]
curl -fsSL http://127.0.0.1:18790/ > "$run/index.html"
grep -q 'nsh-start' "$run/index.html"
LD_PRELOAD="$run/libsqlite3.so.0" /usr/bin/python3 "$script_dir/motion_native_linux.py" \
    "$run" "$host" "$xid" "$width" "$height" "$sqlite_version" "${ipc[0]}" "$core"
wmctrl -ic "$xid"
for ((i=0;i<40;i++)); do if ! wmctrl -lp | grep -q "^$xid "; then break; fi; sleep .25; done
! wmctrl -lp | grep -q "^$xid "
curl -fsS --max-time 2 http://127.0.0.1:18790/health >/dev/null
printf 'Native close hid the window and the Core remained healthy\n'
started=$(date +%s%3N)
kill -INT "$core"
listener=''; exited=''
for ((i=0;i<720;i++)); do
    now=$(date +%s%3N)
    if [[ -z $listener && -z $(ss -H -ltn 'sport = :18790') ]]; then listener=$((now-started)); printf 'Core listener closed after %s ms\n' "$listener"; fi
    if [[ -z $exited ]] && ! owned "$core" "$core_exe"; then exited=$((now-started)); printf 'Core process exited after %s ms\n' "$exited"; fi
    if [[ -n $listener && -n $exited ]]; then break; fi
    sleep .1
done
printf '{"listener_closed_ms": %s, "process_exited_ms": %s}\n' "${listener:-null}" "${exited:-null}" > "$run/shutdown.json"
[[ -n $listener && -n $exited ]]
INNER
