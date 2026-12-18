#!/bin/sh
set -eu

REPO="gravityhub-app/gravityhub"
VERSION="${GHUB_VERSION:-latest}"
INSTALL_SKILL="${GHUB_INSTALL_SKILL:-0}"
INSTALL_DAEMON="${GHUB_INSTALL_DAEMON:-0}"

resolve_install_dir() {
  if [ -n "${GHUB_INSTALL_DIR:-}" ]; then
    printf '%s' "$GHUB_INSTALL_DIR"
    return
  fi
  if [ -d "/usr/local/bin" ] && [ -w "/usr/local/bin" ]; then
    printf '%s' "/usr/local/bin"
    return
  fi
  printf '%s' "${HOME}/.local/bin"
}

OS_NAME="$(uname -s)"
ARCH_NAME="$(uname -m)"

case "$OS_NAME" in
  Darwin)
    ARCHIVE_NAME="ghub-macos-universal.tar.gz"
    DAEMON_ARCHIVE=""
    ;;
  Linux)
    case "$ARCH_NAME" in
      x86_64|amd64)
        ARCHIVE_NAME="ghub-linux-x86_64.tar.gz"
        DAEMON_ARCHIVE="gravityhubd-linux-x86_64.tar.gz"
        ;;
      *)
        echo "Prebuilt Linux binary currently supports x86_64 (got ${ARCH_NAME})." >&2
        echo "Install via Cargo instead:" >&2
        echo "  cargo install --git https://github.com/${REPO}.git gravityhub-cli --locked" >&2
        exit 1
        ;;
    esac
    ;;
  *)
    echo "Prebuilt binary installer currently supports macOS & Linux x86_64 (got ${OS_NAME})." >&2
    exit 1
    ;;
esac

for cmd in curl tar awk mktemp; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Missing required command: $cmd" >&2
    exit 1
  fi
done

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    echo "Missing sha256sum or shasum" >&2
    exit 1
  fi
}

if [ "$VERSION" = "latest" ]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  TAG="$VERSION"
  case "$TAG" in
    v*) ;;
    *) TAG="v${TAG}" ;;
  esac
  BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

SUMS_PATH="${TMP_DIR}/SHA256SUMS.txt"
curl -fsSL -o "$SUMS_PATH" "${BASE_URL}/SHA256SUMS.txt"

download_and_verify() {
  _name="$1"
  _dest="${TMP_DIR}/${_name}"
  echo "Downloading ${_name} from ${BASE_URL}..."
  curl -fsSL -o "$_dest" "${BASE_URL}/${_name}"
  _expected="$(awk -v f="$_name" '$2 == f || $2 == ("*" f) { print $1; exit }' "$SUMS_PATH")"
  if [ -z "$_expected" ]; then
    echo "Checksum entry for ${_name} not found in SHA256SUMS.txt" >&2
    exit 1
  fi
  _actual="$(sha256_of "$_dest")"
  if [ "$_expected" != "$_actual" ]; then
    echo "SHA-256 verification failed for ${_name}! expected=${_expected} actual=${_actual}" >&2
    exit 1
  fi
  echo "SHA-256 verified (${_name}): ${_actual}"
}

DEST_DIR="$(resolve_install_dir)"
mkdir -p "$DEST_DIR"

download_and_verify "$ARCHIVE_NAME"
tar -xzf "${TMP_DIR}/${ARCHIVE_NAME}" -C "$TMP_DIR"
BIN_SRC="${TMP_DIR}/ghub"
if [ ! -f "$BIN_SRC" ]; then
  echo "Extracted archive missing ghub binary" >&2
  exit 1
fi
if command -v xattr >/dev/null 2>&1; then
  xattr -d com.apple.quarantine "$BIN_SRC" >/dev/null 2>&1 || true
fi
cp "$BIN_SRC" "${DEST_DIR}/ghub"
chmod 755 "${DEST_DIR}/ghub"
echo "Installed ghub -> ${DEST_DIR}/ghub"
"${DEST_DIR}/ghub" --version

if [ "$OS_NAME" = "Linux" ] && [ "$INSTALL_DAEMON" = "1" ] && [ -n "$DAEMON_ARCHIVE" ]; then
  download_and_verify "$DAEMON_ARCHIVE"
  tar -xzf "${TMP_DIR}/${DAEMON_ARCHIVE}" -C "$TMP_DIR"
  DAEMON_SRC="${TMP_DIR}/gravityhubd"
  if [ ! -f "$DAEMON_SRC" ]; then
    echo "Extracted archive missing gravityhubd binary" >&2
    exit 1
  fi
  cp "$DAEMON_SRC" "${DEST_DIR}/gravityhubd"
  chmod 755 "${DEST_DIR}/gravityhubd"
  echo "Installed gravityhubd -> ${DEST_DIR}/gravityhubd"
  "${DEST_DIR}/gravityhubd" --version
fi

if [ "$INSTALL_SKILL" = "1" ]; then
  for sk_dir in "${HOME}/.gemini/config/skills/gravityhub" "${HOME}/.agents/skills/gravityhub"; do
    mkdir -p "$sk_dir"
    curl -fsSL -o "${sk_dir}/SKILL.md" "https://raw.githubusercontent.com/${REPO}/main/skills/gravityhub/SKILL.md"
  done
  echo "Installed Official Agent Skill -> ~/.gemini/config/skills/gravityhub/SKILL.md"
fi

case ":${PATH}:" in
  *":${DEST_DIR}:"*) ;;
  *)
    echo ""
    echo "Add to PATH to run 'ghub' anywhere:"
    echo "  export PATH=\"${DEST_DIR}:\$PATH\""
    ;;
esac
