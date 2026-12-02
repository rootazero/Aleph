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
  local provider_dir="$1/aleph-providers/$4" platform="$2" protocol="$3"
  local executable="aleph-$4-provider" dir
  local selector="$provider_dir/default-revision" revision manifest header checksum helper_hash
  for dir in "$1/aleph-providers" "$provider_dir"; do
    if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then return; fi
    check_install_entry "$dir" directory
  done
  if [ ! -e "$selector" ] && [ ! -L "$selector" ]; then return; fi
  check_install_entry "$selector" file
  revision="$(cat "$selector")"
  # Verify the release-managed manifest in its canonical on-disk format.
  [[ $revision =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && ${#revision} -le 128 ]] || install_fail "invalid incumbent revision"
  check_install_entry "$provider_dir/$revision" directory
  check_install_entry "$provider_dir/$revision/manifest.json" file
  check_install_entry "$provider_dir/$revision/$executable" file
  header="{\"revision\":\"$revision\",\"platform\":\"$platform\",\"protocol\":$protocol,\"sha256\":\""
  manifest="$(cat "$provider_dir/$revision/manifest.json")"
  if [[ $4 == computer-use && $manifest == "$header"*'","helper_sha256":"'*'"}' ]]; then
    checksum="${manifest#"$header"}"
    helper_hash="${checksum#*\",\"helper_sha256\":\"}"
    checksum="${checksum%%\",\"helper_sha256\":*}"
    helper_hash="${helper_hash%\"\}}"
    [[ $helper_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "incumbent AlephBridge SHA-256 is invalid"
    check_install_entry "$provider_dir/$revision/AlephBridge" file
    [ "$(sha256_file "$provider_dir/$revision/AlephBridge")" = "$helper_hash" ] || install_fail "incumbent AlephBridge SHA-256 mismatch"
  else
    [[ $manifest == "$header"*'"}' ]] || install_fail "incumbent manifest or protocol is incompatible with this release"
    checksum="${manifest#"$header"}"
    checksum="${checksum%\"\}}"
  fi
  [[ $checksum =~ ^[0-9a-f]{64}$ ]] && [ -x "$provider_dir/$revision/$executable" ] &&
    [ "$(sha256_file "$provider_dir/$revision/$executable")" = "$checksum" ] ||
    install_fail "incumbent provider SHA-256 or executable mode mismatch"
}

# The staging area belongs to the caller, sits on the installation filesystem,
# and is cleaned up on exit. An existing revision may only be reused verbatim.
stage_provider() {
  local dest="$1" work="$2" provider="$3" platform="$4" revision="$5" protocol="$6" checksum="$7"
  local kind="$8" dir helper_hash=""
  local executable="aleph-$kind-provider" provider_dir="$dest/aleph-providers/$kind"
  local staging_dir="$work/stage-$kind" installed="$provider_dir/$revision"
  local staged="$staging_dir/$revision"
  [[ $platform =~ ^(macos|linux|windows)-(aarch64|x86_64)$ ]] || install_fail "invalid provider platform"
  if [[ ${9:-} == development && ( $kind == graph || $kind == feishu ) ]]; then
    [[ $revision == "dev-$checksum" ]] || install_fail "invalid development revision"
  else
    [[ $revision =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && ${#revision} -le 128 ]] || install_fail "invalid release revision"
  fi
  [[ $protocol =~ ^[1-9][0-9]{0,4}$ ]] && (( protocol <= 65535 )) || install_fail "invalid provider protocol"
  [[ $checksum =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid provider SHA-256"
  [[ $platform != windows-* ]] || executable+=.exe
  check_install_entry "$dest" directory
  for dir in "$dest/aleph-providers" "$provider_dir"; do
    if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then
      mkdir -m 755 "$dir" || [ -d "$dir" ]
    fi
    check_install_entry "$dir" directory
  done
  mkdir -m 755 "$staging_dir" "$staged"
  install -m 755 "$provider" "$staged/$executable"
  [ "$(sha256_file "$staged/$executable")" = "$checksum" ] || install_fail "provider SHA-256 mismatch"
  if [[ $kind == computer-use && -n ${9:-} ]]; then
    install -m 755 "${9}" "$staged/AlephBridge"
  fi
  printf '{"revision":"%s","platform":"%s","protocol":%s,"sha256":"%s"}\n' \
    "$revision" "$platform" "$protocol" "$checksum" > "$staged/manifest.json"
  if [[ $kind == computer-use && -f "$staged/AlephBridge" ]]; then
    helper_hash="$(sha256_file "$staged/AlephBridge")"
    [[ $helper_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid AlephBridge SHA-256"
    printf '{"revision":"%s","platform":"%s","protocol":%s,"sha256":"%s","helper_sha256":"%s"}\n' \
      "$revision" "$platform" "$protocol" "$checksum" "$helper_hash" > "$staged/manifest.json"
  fi
  chmod 644 "$staged/manifest.json"

  # Passing the parent to mv makes its target exactly <kind>/<revision>.
  # A concurrent nonempty revision cannot be replaced.
  if [ ! -e "$installed" ] && [ ! -L "$installed" ]; then
    mv "$staged" "$provider_dir" 2>/dev/null || [ -d "$installed" ]
  fi
  check_install_entry "$installed" directory
  check_install_entry "$installed/manifest.json" file
  check_install_entry "$installed/$executable" file
  if [ -d "$staged" ]; then
    cmp -s "$staged/manifest.json" "$installed/manifest.json" || install_fail "revision $revision already has a different manifest"
  fi
  if [[ $kind == computer-use && -f "$staged/AlephBridge" ]]; then
    cmp -s "$staged/AlephBridge" "$installed/AlephBridge" || install_fail "revision $revision already has a different AlephBridge"
  fi
  [ -x "$installed/$executable" ] && [ "$(sha256_file "$installed/$executable")" = "$checksum" ] ||
    install_fail "installed provider SHA-256 or executable mode mismatch"
  if [[ $kind == computer-use && -n $helper_hash ]]; then
    check_install_entry "$installed/AlephBridge" file
    [ "$(sha256_file "$installed/AlephBridge")" = "$helper_hash" ] || install_fail "installed AlephBridge SHA-256 mismatch"
  fi
  printf '%s\n' "$revision" > "$work/default-revision-$kind"
  chmod 644 "$work/default-revision-$kind"
}

select_provider() {
  local selector="$1/aleph-providers/$3/default-revision"
  if [ -e "$selector" ] || [ -L "$selector" ]; then
    check_install_entry "$selector" file
  fi
  mv -f "$2/default-revision-$3" "$selector"
}

install_main() {
  set -euo pipefail
  local repo="${ALEPH_REPO:-rootazero/Aleph}" tag="${ALEPH_VERSION:-latest}"
  local platform triple base resolved dest work server companion revision protocol webhook_protocol
  local manifest_revision server_hash provider_hash webhook_hash webhook file extra os arch ancestor
  local a2a a2a_protocol a2a_hash feishu feishu_protocol feishu_hash graph graph_protocol graph_hash computer_use computer_use_protocol computer_use_hash helper helper_hash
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
  computer_use="aleph-computer-use-provider-$triple"
  helper="aleph-bridge-$triple"
  webhook="aleph-webhook-provider-$triple"
  graph="aleph-graph-provider-$triple"
  a2a="aleph-a2a-provider-$triple"
  feishu="aleph-feishu-provider-$triple"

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
    read -r manifest_revision protocol computer_use_protocol webhook_protocol graph_protocol a2a_protocol feishu_protocol extra && [ "$manifest_revision" = "$revision" ] && [ -z "$extra" ] ||
      install_fail "release metadata does not match $tag"
    local declared_protocol
    for declared_protocol in "$protocol" "$computer_use_protocol" "$webhook_protocol" ${graph_protocol:+"$graph_protocol"} ${a2a_protocol:+"$a2a_protocol"} ${feishu_protocol:+"$feishu_protocol"}; do
      [[ $declared_protocol =~ ^[1-9][0-9]{0,4}$ ]] && (( declared_protocol <= 65535 )) ||
        install_fail "invalid provider protocol"
    done
    read -r server_hash file extra && [ "$file" = "$server" ] && [ -z "$extra" ] || install_fail "invalid server checksum entry"
    read -r provider_hash file extra && [ "$file" = "$companion" ] && [ -z "$extra" ] || install_fail "invalid provider checksum entry"
    read -r computer_use_hash file extra && [ "$file" = "$computer_use" ] && [ -z "$extra" ] || install_fail "invalid computer-use checksum entry"
    read -r webhook_hash file extra && [ "$file" = "$webhook" ] && [ -z "$extra" ] || install_fail "invalid webhook checksum entry"
    if [ -n "$graph_protocol" ]; then
      read -r graph_hash file extra && [ "$file" = "$graph" ] && [ -z "$extra" ] || install_fail "invalid graph checksum entry"
      [[ $graph_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid graph SHA-256"
    fi
    if [ -n "$a2a_protocol" ]; then
      read -r a2a_hash file extra && [ "$file" = "$a2a" ] && [ -z "$extra" ] || install_fail "invalid A2A checksum entry"
      [[ $a2a_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid A2A SHA-256"
    fi
    if [ -n "$feishu_protocol" ]; then
      read -r feishu_hash file extra && [ "$file" = "$feishu" ] && [ -z "$extra" ] || install_fail "invalid Feishu checksum entry"
      [[ $feishu_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid Feishu SHA-256"
    fi
    if [ "$platform" = macos-aarch64 ]; then
      read -r helper_hash file extra && [ "$file" = "$helper" ] && [ -z "$extra" ] || install_fail "invalid bridge checksum entry"
      [[ $helper_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid bridge SHA-256"
    fi
    if read -r extra || [ -n "$extra" ]; then install_fail "unexpected release metadata"; fi
  } < "$work/checksums"
  [[ $server_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid server SHA-256"
  [[ $provider_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid terminal SHA-256"
  [[ $computer_use_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid computer-use SHA-256"
  if [ "$platform" = macos-aarch64 ]; then [[ $helper_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid bridge SHA-256"; fi
  [[ $webhook_hash =~ ^[0-9a-f]{64}$ ]] || install_fail "invalid webhook SHA-256"
  curl -fsSL "$base/$server" -o "$work/aleph-server"
  curl -fsSL "$base/$companion" -o "$work/provider"
  curl -fsSL "$base/$computer_use" -o "$work/computer-use-provider"
  if [ "$platform" = macos-aarch64 ]; then curl -fsSL "$base/$helper" -o "$work/AlephBridge"; fi
  curl -fsSL "$base/$webhook" -o "$work/webhook"
  [ "$(sha256_file "$work/aleph-server")" = "$server_hash" ] || install_fail "server SHA-256 mismatch"
  [ "$(sha256_file "$work/computer-use-provider")" = "$computer_use_hash" ] || install_fail "computer-use SHA-256 mismatch"
  if [ "$platform" = macos-aarch64 ]; then [ "$(sha256_file "$work/AlephBridge")" = "$helper_hash" ] || install_fail "AlephBridge SHA-256 mismatch"; fi
  [ "$(sha256_file "$work/webhook")" = "$webhook_hash" ] || install_fail "webhook SHA-256 mismatch"
  if [ -n "$graph_protocol" ]; then
    curl -fsSL "$base/$graph" -o "$work/graph"
    [ "$(sha256_file "$work/graph")" = "$graph_hash" ] || install_fail "graph SHA-256 mismatch"
  fi
  if [ -n "$a2a_protocol" ]; then
    curl -fsSL "$base/$a2a" -o "$work/a2a"
    [ "$(sha256_file "$work/a2a")" = "$a2a_hash" ] || install_fail "A2A SHA-256 mismatch"
  fi
  if [ -n "$feishu_protocol" ]; then
    curl -fsSL "$base/$feishu" -o "$work/feishu"
    [ "$(sha256_file "$work/feishu")" = "$feishu_hash" ] || install_fail "Feishu SHA-256 mismatch"
  fi
  chmod 755 "$work/aleph-server"
  lock_install "$dest"
  check_incumbent_provider "$dest" "$platform" "$computer_use_protocol" computer-use
  check_incumbent_provider "$dest" "$platform" "$webhook_protocol" webhook
  stage_provider "$dest" "$work" "$work/provider" "$platform" "$revision" "$protocol" "$provider_hash" terminal
  if [ "$platform" = macos-aarch64 ]; then
    stage_provider "$dest" "$work" "$work/computer-use-provider" "$platform" "$revision" "$computer_use_protocol" "$computer_use_hash" computer-use "$work/AlephBridge"
  else
    stage_provider "$dest" "$work" "$work/computer-use-provider" "$platform" "$revision" "$computer_use_protocol" "$computer_use_hash" computer-use
  fi
  stage_provider "$dest" "$work" "$work/webhook" "$platform" "$revision" "$webhook_protocol" "$webhook_hash" webhook
  if [ -n "$graph_protocol" ]; then
    check_incumbent_provider "$dest" "$platform" "$graph_protocol" graph
    stage_provider "$dest" "$work" "$work/graph" "$platform" "$revision" "$graph_protocol" "$graph_hash" graph
  fi
  if [ -n "$a2a_protocol" ]; then
    stage_provider "$dest" "$work" "$work/a2a" "$platform" "$revision" "$a2a_protocol" "$a2a_hash" a2a
  fi
  if [ -n "$feishu_protocol" ]; then
    check_incumbent_provider "$dest" "$platform" "$feishu_protocol" feishu
    stage_provider "$dest" "$work" "$work/feishu" "$platform" "$revision" "$feishu_protocol" "$feishu_hash" feishu
  fi
  if [ -e "$dest/aleph-server" ] || [ -L "$dest/aleph-server" ]; then
    check_install_entry "$dest/aleph-server" file
  fi
  # Rename keeps the running inode intact. Publish the selector last.
  mv -f "$work/aleph-server" "$dest/aleph-server"
  [ "$(sha256_file "$dest/aleph-server")" = "$server_hash" ] || install_fail "installed server SHA-256 mismatch"
  select_provider "$dest" "$work" computer-use
  select_provider "$dest" "$work" terminal
  select_provider "$dest" "$work" webhook
  if [ -n "$graph_protocol" ]; then select_provider "$dest" "$work" graph; fi
  if [ -n "$feishu_protocol" ]; then select_provider "$dest" "$work" feishu; fi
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
