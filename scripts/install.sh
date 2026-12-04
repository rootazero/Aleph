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
  if [[ ${9:-} == development && ( $kind == graph || $kind == feishu || $kind == browser || $kind == skills || $kind == subagents || $kind == sandbox || $kind == mcp ) ]]; then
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
  local platform triple base resolved dest work server revision explicit_tag=0
  local manifest_revision server_hash helper helper_hash file extra os arch ancestor
  local kind protocol checksum last_kind=-1 computer_use=0 webhook=0 mcp=0 index position
  local -a fields kinds hashes ordered_kinds=(terminal computer-use webhook graph a2a feishu browser skills subagents sandbox voice mcp)
  if [ "$tag" != latest ]; then explicit_tag=1; fi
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
  helper="aleph-bridge-$triple"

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
    read -r -a fields && [[ ${fields[0]:-} == "$revision" && ${#fields[@]} -ge 3 && ${#fields[@]} -le 13 ]] ||
      install_fail "release metadata does not match $tag"
    read -r server_hash file extra && [[ $file == "$server" && -z $extra && $server_hash =~ ^[0-9a-f]{64}$ ]] ||
      install_fail "invalid server checksum entry"
    for ((index = 1; index < ${#fields[@]}; index++)); do
      protocol="${fields[$index]}"
      [[ $protocol =~ ^[1-9][0-9]{0,4}$ ]] && (( protocol <= 65535 )) || install_fail "invalid provider protocol"
      read -r checksum file extra && [[ -z $extra && $checksum =~ ^[0-9a-f]{64}$ ]] ||
        install_fail "invalid companion checksum entry"
      # The asset name distinguishes manifests with and without Computer Use.
      for ((position = last_kind + 1; position < ${#ordered_kinds[@]}; position++)); do
        kind="${ordered_kinds[$position]}"
        [[ $file == "aleph-$kind-provider-$triple" ]] && break
      done
      (( position < ${#ordered_kinds[@]} )) || install_fail "unexpected provider asset: $file"
      last_kind="$position"
      kinds[$index]="$kind"
      hashes[$index]="$checksum"
      case "$kind" in
        computer-use) computer_use=1 ;;
        webhook) webhook=1 ;;
        mcp) mcp=1 ;;
      esac
    done
    [[ ${kinds[1]} == terminal && $webhook == 1 ]] || install_fail "missing terminal or webhook checksum entry"
    if [[ $mcp != 1 ]]; then
      if (( explicit_tag )); then
        local source_status source_url tag_ref_status tag_ref_url
        tag_ref_url="https://api.github.com/repos/$repo/git/ref/tags/$tag"
        if ! tag_ref_status="$(curl -sS -o "$work/tag-ref.json" -w '%{http_code}' "$tag_ref_url")"; then
          install_fail "could not verify exact GitHub tag $tag"
        fi
        [[ $tag_ref_status == 200 ]] || install_fail "could not verify exact GitHub tag $tag (HTTP $tag_ref_status)"
        grep -Fq "\"ref\": \"refs/tags/$tag\"" "$work/tag-ref.json" ||
          install_fail "GitHub did not confirm exact tag refs/tags/$tag"
        source_url="https://raw.githubusercontent.com/$repo/refs/tags/$tag/crates/aleph-mcp-provider-ipc/src/lib.rs"
        if ! source_status="$(curl -sS -o "$work/mcp-provider-ipc.rs" -w '%{http_code}' "$source_url")"; then
          install_fail "could not inspect MCP IPC source at pinned release $tag"
        fi
        case "$source_status" in
          404) ;; # The pinned source predates the MCP provider.
          200)
            grep -Eq '^pub const PROTOCOL_VERSION: u16 = [1-9][0-9]*;$' "$work/mcp-provider-ipc.rs" &&
              grep -Fq 'pub const PROVIDER_ID: &str = "aleph-mcp-provider";' "$work/mcp-provider-ipc.rs" ||
              install_fail "unrecognized MCP IPC source at pinned release $tag"
            install_fail "pinned release $tag has MCP source but omits its checksum entry"
            ;;
          *) install_fail "could not establish MCP support at pinned release $tag (HTTP $source_status)" ;;
        esac
      else
        install_fail "latest release metadata is missing the MCP checksum entry"
      fi
    fi
    if [[ $computer_use == 1 && $platform == macos-aarch64 ]]; then
      read -r helper_hash file extra && [[ $file == "$helper" && -z $extra && $helper_hash =~ ^[0-9a-f]{64}$ ]] ||
        install_fail "invalid bridge checksum entry"
    fi
    if read -r extra || [ -n "$extra" ]; then install_fail "unexpected release metadata"; fi
  } < "$work/checksums"
  curl -fsSL "$base/$server" -o "$work/aleph-server"
  [ "$(sha256_file "$work/aleph-server")" = "$server_hash" ] || install_fail "server SHA-256 mismatch"
  for ((index = 1; index < ${#fields[@]}; index++)); do
    kind="${kinds[$index]}"
    curl -fsSL "$base/aleph-$kind-provider-$triple" -o "$work/$kind"
    [ "$(sha256_file "$work/$kind")" = "${hashes[$index]}" ] || install_fail "$kind SHA-256 mismatch"
  done
  if [[ $computer_use == 1 && $platform == macos-aarch64 ]]; then
    curl -fsSL "$base/$helper" -o "$work/AlephBridge"
    [ "$(sha256_file "$work/AlephBridge")" = "$helper_hash" ] || install_fail "AlephBridge SHA-256 mismatch"
  fi
  chmod 755 "$work/aleph-server"
  lock_install "$dest"
  for ((index = 1; index < ${#fields[@]}; index++)); do
    kind="${kinds[$index]}"
    protocol="${fields[$index]}"
    case "$kind" in
      terminal|a2a) ;;
      *) check_incumbent_provider "$dest" "$platform" "$protocol" "$kind" ;;
    esac
    if [[ $kind == computer-use && $platform == macos-aarch64 ]]; then
      stage_provider "$dest" "$work" "$work/$kind" "$platform" "$revision" "$protocol" "${hashes[$index]}" "$kind" "$work/AlephBridge"
    else
      stage_provider "$dest" "$work" "$work/$kind" "$platform" "$revision" "$protocol" "${hashes[$index]}" "$kind"
    fi
  done
  if [ -e "$dest/aleph-server" ] || [ -L "$dest/aleph-server" ]; then
    check_install_entry "$dest/aleph-server" file
  fi
  # Rename keeps the running inode intact. Publish the selector last.
  mv -f "$work/aleph-server" "$dest/aleph-server"
  [ "$(sha256_file "$dest/aleph-server")" = "$server_hash" ] || install_fail "installed server SHA-256 mismatch"
  for kind in "${kinds[@]}"; do
    # A2A resolves its release revision from the server build.
    if [ "$kind" != a2a ]; then select_provider "$dest" "$work" "$kind"; fi
  done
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
