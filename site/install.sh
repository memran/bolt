#!/usr/bin/env sh
set -eu

REPO="${BOLT_REPO:-memran/bolt}"
VERSION="${BOLT_VERSION:-latest}"
INSTALL_DIR="${BOLT_INSTALL_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}"

log() {
  printf '%s\n' "$*"
}

fail() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

command -v uname >/dev/null 2>&1 || fail "uname is required"
command -v tar >/dev/null 2>&1 || fail "tar is required"

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1"; }
  download() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -qO- "$1"; }
  download() { wget -qO "$2" "$1"; }
else
  fail "curl or wget is required"
fi

os="$(uname -s)"
arch="$(uname -m)"

case "$os" in
  Linux)
    if [ -f /etc/alpine-release ] || { command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; }; then
      fail "prebuilt Linux binaries use glibc; for musl systems run: cargo install --git https://github.com/${REPO} --package bolt-cli"
    fi

    case "$arch" in
      x86_64 | amd64) target="x86_64-unknown-linux-gnu" ;;
      aarch64 | arm64) target="aarch64-unknown-linux-gnu" ;;
      *) fail "unsupported Linux architecture: ${arch}" ;;
    esac
    ;;
  Darwin)
    case "$arch" in
      x86_64 | amd64) target="x86_64-apple-darwin" ;;
      arm64 | aarch64) target="aarch64-apple-darwin" ;;
      *) fail "unsupported macOS architecture: ${arch}" ;;
    esac
    ;;
  *)
    fail "unsupported operating system: ${os} (Windows users: use install.ps1)"
    ;;
esac

if [ "$VERSION" = "latest" ]; then
  release_json="$(fetch "https://api.github.com/repos/${REPO}/releases/latest")" ||
    fail "could not query the latest release"
  tag="$(printf '%s' "$release_json" |
    sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' |
    head -n 1)"

  [ -n "$tag" ] || fail "could not determine the latest release tag"
else
  case "$VERSION" in
    v*) tag="$VERSION" ;;
    *) tag="v${VERSION}" ;;
  esac
fi

asset="bolt-${tag}-${target}.tar.gz"
release_url="https://github.com/${REPO}/releases/download/${tag}"
asset_url="${release_url}/${asset}"
checksums_url="${release_url}/SHA256SUMS"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/bolt-install.XXXXXX")"
cleanup() {
  rm -rf "$tmp"
}
trap cleanup EXIT HUP INT TERM

log "Downloading Bolt ${tag} for ${target}..."
download "$asset_url" "${tmp}/${asset}" || fail "download failed: ${asset_url}"

if checksums="$(fetch "$checksums_url" 2>/dev/null)"; then
  expected="$(printf '%s\n' "$checksums" |
    awk -v file="$asset" '$2 == file || $2 == ("*" file) { print $1; exit }')"

  [ -n "$expected" ] || fail "checksum for ${asset} not found in SHA256SUMS"

  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "${tmp}/${asset}" | awk '{ print $1 }')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "${tmp}/${asset}" | awk '{ print $1 }')"
  else
    actual=""
    log "warning: no SHA-256 tool found; skipping checksum verification"
  fi

  if [ -n "$actual" ] && [ "$actual" != "$expected" ]; then
    fail "checksum mismatch for ${asset}"
  fi
else
  log "warning: SHA256SUMS not available; skipping checksum verification"
fi

tar -xzf "${tmp}/${asset}" -C "$tmp" || fail "could not extract ${asset}"

source="${tmp}/bolt-${tag}-${target}/bolt"
[ -f "$source" ] || fail "bolt binary not found in ${asset}"

mkdir -p "$INSTALL_DIR" || fail "could not create ${INSTALL_DIR}"

if command -v install >/dev/null 2>&1; then
  install -m 755 "$source" "${INSTALL_DIR}/bolt"
else
  cp "$source" "${INSTALL_DIR}/bolt"
  chmod 755 "${INSTALL_DIR}/bolt"
fi

on_path=0
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) on_path=1 ;;
esac

log ""
log "Installed Bolt ${tag} to ${INSTALL_DIR}/bolt"
log ""

if [ "$on_path" -eq 1 ]; then
  log "Run:"
  log "  bolt new myapp && cd myapp && bolt run"
else
  log "Add Bolt to your PATH:"
  log "  export PATH=\"${INSTALL_DIR}:\$PATH\""
  log ""
  log "Then run:"
  log "  bolt new myapp && cd myapp && bolt run"
fi
