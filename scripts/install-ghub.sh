#!/bin/sh
set -eu

REPO="gravityhub-app/gravityhub"
VERSION="${GHUB_VERSION:-latest}"
INSTALL_SKILL="${GHUB_INSTALL_SKILL:-0}"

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
if [ "$OS_NAME" != "Darwin" ]; then
  echo "Prebuilt binary installer currently supports macOS (Universal arm64/x86_64)." >&2
  echo "On ${OS_NAME}, install via Cargo:" >&2
  echo "  cargo install --git https://github.com/${REPO}.git gravityhub-cli --locked" >&2
  exit 1
fi

for cmd in curl tar shasum awk mktemp; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Missing required command: $cmd" >&2
    exit 1
  fi
done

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

ARCHIVE_NAME="ghub-macos-universal.tar.gz"
ARCHIVE_PATH="${TMP_DIR}/${ARCHIVE_NAME}"
SUMS_PATH="${TMP_DIR}/SHA256SUMS.txt"

echo "Downloading ${ARCHIVE_NAME} from ${BASE_URL}..."
curl -fsSL -o "$ARCHIVE_PATH" "${BASE_URL}/${ARCHIVE_NAME}"
curl -fsSL -o "$SUMS_PATH" "${BASE_URL}/SHA256SUMS.txt"

EXPECTED_SHA="$(awk -v f="$ARCHIVE_NAME" '$2 == f || $2 == ("*" f) { print $1; exit }' "$SUMS_PATH")"
if [ -z "$EXPECTED_SHA" ]; then
  echo "Checksum entry for ${ARCHIVE_NAME} not found in SHA256SUMS.txt" >&2
  exit 1
fi

ACTUAL_SHA="$(shasum -a 256 "$ARCHIVE_PATH" | awk '{print $1}')"
if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
  echo "SHA-256 verification failed! expected=${EXPECTED_SHA} actual=${ACTUAL_SHA}" >&2
  exit 1
fi
echo "SHA-256 verified: ${ACTUAL_SHA}"

tar -xzf "$ARCHIVE_PATH" -C "$TMP_DIR"
BIN_SRC="${TMP_DIR}/ghub"
if [ ! -f "$BIN_SRC" ]; then
  echo "Extracted archive missing ghub binary" >&2
  exit 1
fi

if command -v xattr >/dev/null 2>&1; then
  xattr -d com.apple.quarantine "$BIN_SRC" >/dev/null 2>&1 || true
fi

DEST_DIR="$(resolve_install_dir)"
mkdir -p "$DEST_DIR"
DEST_BIN="${DEST_DIR}/ghub"
cp "$BIN_SRC" "$DEST_BIN"
chmod 755 "$DEST_BIN"

if [ "$INSTALL_SKILL" = "1" ]; then
  for sk_dir in "${HOME}/.gemini/config/skills/gravityhub" "${HOME}/.agents/skills/gravityhub"; do
    mkdir -p "$sk_dir"
    curl -fsSL -o "${sk_dir}/SKILL.md" "https://raw.githubusercontent.com/${REPO}/main/skills/gravityhub/SKILL.md"
  done
  echo "Installed Official Agent Skill -> ~/.gemini/config/skills/gravityhub/SKILL.md"
fi

echo "Installed ghub -> ${DEST_BIN}"
"${DEST_BIN}" --version

case ":${PATH}:" in
  *":${DEST_DIR}:"*) ;;
  *)
    echo ""
    echo "Add to PATH to run 'ghub' anywhere:"
    echo "  export PATH=\"${DEST_DIR}:\$PATH\""
    ;;
esac
