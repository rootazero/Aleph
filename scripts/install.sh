#!/usr/bin/env bash
# Aleph standalone server installer. Source this file to share the provider
# layout with the desktop packager.
# Usage: curl -fsSL https://github.com/rootazero/Aleph/releases/latest/download/install.sh | bash

install_fail() {
  echo "Aleph install: $*" >&2
  exit 1
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum < "$1"
  else
    shasum -a 256 < "$1"
  fi | cut -d ' ' -f 1
}

check_install_entry() {
  local path="$1" kind="$2" ancestor="${3:-0}" mode owner
  [ ! -L "$path" ] || install_fail "unexpected symbolic link: $path"
  if [ "$kind" = directory ]; then
    [ -d "$path" ] || install_fail "expected directory: $path"
  else
    [ -f "$path" ] || install_fail "expected file: $path"
  fi
  case "$(uname -s)" in
    Darwin) read -r owner mode <<< "$(stat -f '%u %Lp' "$path")" ;;
    Linux)  read -r owner mode <<< "$(stat -c '%u %a' "$path")" ;;
    *) return ;; # Windows deployment uses inherited ACLs and the runtime ACL checks.
  esac
  (( (owner == 0 || owner == EUID) && ((8#$mode & 022) == 0 || (8#$mode & 01000) != 0 && ancestor == 1) )) && { [ "$kind" = directory ] || (( (8#$mode & 06000) == 0 )); } ||
    install_fail "entry is outside the installation trust boundary: $path"
  if [ "$(uname -s)" = Darwin ] && LC_ALL=C ls -led "$path" | grep -q '^[[:space:]]*[0-9].*:.* allow '; then
    install_fail "installation entry grants extended ACL rights: $path"
  fi
}

# The locks live on the destination filesystem. The OS releases the lock when
# the last inherited descriptor closes, including after an interrupted install.
lock_install() {
  local lock="$1/.aleph-install-lock"
  if [ -e "$lock" ] || [ -L "$lock" ]; then check_install_entry "$lock" file; fi
  (umask 077; touch "$lock")
  exec 9>>"$lock"
  case "$(uname -s)" in
    Linux) flock -n 9 ;;
    Darwin) /usr/bin/perl -MFcntl=:flock -e 'open(my $fh, "<&=9") or die $!; exit !flock($fh, LOCK_EX | LOCK_NB)' ;;
  esac || install_fail "another installer holds $lock"
}

check_incumbent_provider() {
  local terminal="$1/aleph-providers/terminal" platform="$2" protocol="$3"
  local selector="$1/aleph-providers/terminal/default-revision" revision manifest header checksum
  for dir in "$1/aleph-providers" "$terminal"; do
    if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then return; fi
    check_install_entry "$dir" directory
  done
  if [ ! -e "$selector" ] && [ ! -L "$selector" ]; then return; fi
  check_install_entry "$selector" file
  revision="$(cat "$selector")"
  # Verify the release-managed manifest in its canonical on-disk format.
  [[ $revision =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && ${#revision} -le 128 ]] || install_fail "invalid incumbent revision"
  check_install_entry "$terminal/$revision" directory
  check_install_entry "$terminal/$revision/manifest.json" file
  check_install_entry "$terminal/$revision/aleph-terminal-provider" file
  header="{\"revision\":\"$revision\",\"platform\":\"$platform\",\"protocol\":$protocol,\"sha256\":\""
  manifest="$(cat "$terminal/$revision/manifest.json")"
  [[ $manifest == "$header"*'"}' ]] || install_fail "incumbent manifest or protocol is incompatible with this release"
  checksum="${manifest#"$header"}"
  checksum="${checksum%\"\}}"
  [[ $checksum =~ ^[0-9a-f]{64}$ ]] && [ -x "$terminal/$revision/aleph-terminal-provider" ] &&
    [ "$(sha256_file "$terminal/$revision/aleph-terminal-provider")" = "$checksum" ] ||
    install_fail "incumbent provider SHA-256 or executable mode mismatch"
}

# The staging area belongs to the caller, sits on the installation filesystem,
# and is cleaned up on exit. An existing revision may only be reused verbatim.
stage_terminal_provider() {
  local dest="$1" work="$2" provider="$3" platform="$4" revision="$5" protocol="$6" checksum="$7"
  local executable="aleph-terminal-provider" terminal="$1/aleph-providers/terminal"
  local staged="$2/$5" installed="$terminal/$5"
  [[ $platform =~ ^(macos|linux|windows)-(aarch64|x86_64)$ ]] || install_fail "invalid provider platform"
  [[ $revision =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && ${#revision} -le 128 ]] || install_fail "invalid release revision"
  [[ $protocol =~ ^[1-9][0-9]{0,4}$ ]] && (( protocol <= 65535 )) || install_fail "invalid provider protocol"
  [[ $checksum =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid provider SHA-256"
  [ "$platform" != "windows-x86_64" ] || executable+=.exe
  check_install_entry "$dest" directory
  for dir in "$dest/aleph-providers" "$terminal"; do
    if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then
      mkdir -m 755 "$dir" || [ -d "$dir" ]
    fi
    check_install_entry "$dir" directory
  done
  mkdir -m 755 "$staged"
  install -m 755 "$provider" "$staged/$executable"
  [ "$(sha256_file "$staged/$executable")" = "$checksum" ] || install_fail "provider SHA-256 mismatch"
  printf '{"revision":"%s","platform":"%s","protocol":%s,"sha256":"%s"}\n' \
    "$revision" "$platform" "$protocol" "$checksum" > "$staged/manifest.json"
  chmod 644 "$staged/manifest.json"

  # Passing the parent directory to mv makes its rename target exactly
  # <terminal>/<revision>. A concurrent nonempty revision cannot be replaced.
  if [ ! -e "$installed" ] && [ ! -L "$installed" ]; then
    mv "$staged" "$terminal" 2>/dev/null || [ -d "$installed" ]
  fi
  check_install_entry "$installed" directory
  check_install_entry "$installed/manifest.json" file
  check_install_entry "$installed/$executable" file
  if [ -d "$staged" ]; then
    cmp -s "$staged/manifest.json" "$installed/manifest.json" || install_fail "revision $revision already has a different manifest"
  fi
  [ -x "$installed/$executable" ] && [ "$(sha256_file "$installed/$executable")" = "$checksum" ] ||
    install_fail "installed provider SHA-256 or executable mode mismatch"
  printf '%s\n' "$revision" > "$work/default-revision"
  chmod 644 "$work/default-revision"
}

select_terminal_provider() {
  local selector="$1/aleph-providers/terminal/default-revision"
  if [ -e "$selector" ] || [ -L "$selector" ]; then
    check_install_entry "$selector" file
  fi
  mv -f "$2/default-revision" "$selector"
}

install_main() {
  set -euo pipefail
  local repo="${ALEPH_REPO:-rootazero/Aleph}" tag="${ALEPH_VERSION:-latest}"
  local platform triple base resolved dest work server companion revision protocol
  local manifest_revision server_hash provider_hash file extra os arch ancestor
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os-$arch" in
    Darwin-arm64) platform=macos-aarch64; triple=aarch64-apple-darwin ;;
    Linux-x86_64) platform=linux-x86_64; triple=x86_64-unknown-linux-gnu ;;
    MINGW*|MSYS*|CYGWIN*)
      install_fail 'On Windows use install.ps1 from GitHub Releases.' ;;
    *) install_fail "unsupported platform: $os/$arch" ;;
  esac
  base="https://github.com/$repo/releases"
  if [ "$tag" = latest ]; then
    resolved="$(curl -fsSL -o /dev/null -w '%{url_effective}' "$base/latest")"
    [[ $resolved == "$base/tag/"* ]] || install_fail "could not resolve the latest release tag"
    tag="${resolved##*/}"
  fi
  [[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || install_fail "invalid release tag: $tag"
  revision="${tag#v}"
  base="$base/download/$tag"
  server="aleph-server-$triple"
  companion="aleph-terminal-provider-$triple"

  dest="${ALEPH_INSTALL_DIR:-/usr/local/bin}"
  if [ -z "${ALEPH_INSTALL_DIR:-}" ] && [ ! -w "$dest" ]; then
    dest="$HOME/.local/bin"
  fi
  mkdir -p "$dest"
  dest="$(cd "$dest" && pwd -P)"
  check_install_entry "$dest" directory
  ancestor="${dest%/*}"
  while [ -n "$ancestor" ]; do
    check_install_entry "$ancestor" directory 1
    ancestor="${ancestor%/*}"
  done
  check_install_entry / directory 1
  work="$(mktemp -d "$dest/.aleph-install.XXXXXX")"
  # EXIT runs after this function's local variables go out of scope.
  trap 'rm -rf -- "${install_work:?}"' EXIT
  install_work="$work"
  trap 'exit 130' INT
  trap 'exit 143' TERM
  curl -fsSL "$base/aleph-checksums-$triple.txt" -o "$work/checksums"
  {
    read -r manifest_revision protocol extra && [ "$manifest_revision" = "$revision" ] && [ -z "$extra" ] ||
      install_fail "release metadata does not match $tag"
    read -r server_hash file extra && [ "$file" = "$server" ] && [ -z "$extra" ] || install_fail "invalid server checksum entry"
    read -r provider_hash file extra && [ "$file" = "$companion" ] && [ -z "$extra" ] || install_fail "invalid provider checksum entry"
    if read -r extra || [ -n "$extra" ]; then install_fail "unexpected release metadata"; fi
  } < "$work/checksums"
  [[ $server_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid server SHA-256"
  curl -fsSL "$base/$server" -o "$work/aleph-server"
  curl -fsSL "$base/$companion" -o "$work/provider"
  [ "$(sha256_file "$work/aleph-server")" = "$server_hash" ] || install_fail "server SHA-256 mismatch"
  chmod 755 "$work/aleph-server"
  lock_install "$dest"
  check_incumbent_provider "$dest" "$platform" "$protocol"
  stage_terminal_provider "$dest" "$work" "$work/provider" "$platform" "$revision" "$protocol" "$provider_hash"
  if [ -e "$dest/aleph-server" ] || [ -L "$dest/aleph-server" ]; then
    check_install_entry "$dest/aleph-server" file
  fi
  # Rename keeps the running inode intact. Publish the selector last.
  mv -f "$work/aleph-server" "$dest/aleph-server"
  [ "$(sha256_file "$dest/aleph-server")" = "$server_hash" ] || install_fail "installed server SHA-256 mismatch"
  select_terminal_provider "$dest" "$work"
  exec 9>&-

  echo "Installed Aleph $revision in $dest."
  if [ -z "${ALEPH_INSTALL_DIR:-}" ] && [ "${ALEPH_AUTOSTART:-1}" = "1" ] && [ "$EUID" != 0 ]; then
    echo "Enabling start-on-boot (set ALEPH_AUTOSTART=0 to skip)…"
    if ! "$dest/aleph-server" service install; then
      echo "  Could not enable autostart; run '$dest/aleph-server service install' later."
    fi
  else
    echo "Start it with: $dest/aleph-server start"
  fi
  echo 'LAN access: set [gateway] host = "0.0.0.0" in ~/.aleph/config.toml (trusts your whole LAN).'
}

if [ "${BASH_SOURCE[0]:-}" = "$0" ] || [ -z "${BASH_SOURCE[0]:-}" ]; then
  install_main
fi
