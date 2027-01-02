#!/usr/bin/env bash
# Build (and optionally GPG-sign) a static APT repository for cqradio.app.
#
# Expected inputs:
#   --deb-dir <path>   Directory containing *.deb files built by nfpm
#   --out-dir <path>   Output directory for static APT repo (default: apt-repo)
#   --suite <name>     Debian suite name (default: stable)
#   --component <name> Component name (default: main)
#
# Optional environment variables for GPG signing:
#   APT_GPG_PRIVATE_KEY  ASCII-armored private key
#   APT_GPG_KEY_ID       Key ID / fingerprint to sign with
#   APT_GPG_PASSPHRASE   Passphrase for the private key (if any)

set -euo pipefail

DEB_DIR=""
OUT_DIR="apt-repo"
SUITE="stable"
COMPONENT="main"
ARCHITECTURES="amd64 arm64 armhf"

while [ $# -gt 0 ]; do
  case "$1" in
    --deb-dir)
      DEB_DIR="$2"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="$2"
      shift 2
      ;;
    --suite)
      SUITE="$2"
      shift 2
      ;;
    --component)
      COMPONENT="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,13p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

if [ -z "$DEB_DIR" ] || [ ! -d "$DEB_DIR" ]; then
  echo "Error: --deb-dir must point to an existing directory containing .deb files." >&2
  exit 1
fi

if ! command -v dpkg-scanpackages >/dev/null 2>&1; then
  echo "Error: dpkg-scanpackages not found (install dpkg-dev)." >&2
  exit 1
fi

mkdir -p "${OUT_DIR}/pool/${COMPONENT}"
find "$DEB_DIR" -maxdepth 1 -name '*.deb' -exec cp -f {} "${OUT_DIR}/pool/${COMPONENT}/" \;

if ! ls "${OUT_DIR}/pool/${COMPONENT}/"*.deb >/dev/null 2>&1; then
  echo "Error: no .deb packages found in ${DEB_DIR}." >&2
  exit 1
fi

for ARCH in $ARCHITECTURES; do
  BIN_DIR="${OUT_DIR}/dists/${SUITE}/${COMPONENT}/binary-${ARCH}"
  mkdir -p "$BIN_DIR"
  (
    cd "$OUT_DIR"
    dpkg-scanpackages --arch "$ARCH" --multiversion "pool/${COMPONENT}" > "dists/${SUITE}/${COMPONENT}/binary-${ARCH}/Packages"
    gzip -9 -c "dists/${SUITE}/${COMPONENT}/binary-${ARCH}/Packages" > "dists/${SUITE}/${COMPONENT}/binary-${ARCH}/Packages.gz"
  )
done

RELEASE_FILE="${OUT_DIR}/dists/${SUITE}/Release"
{
  echo "Origin: CQ Project"
  echo "Label: CQ Sentinel"
  echo "Suite: ${SUITE}"
  echo "Codename: ${SUITE}"
  echo "Date: $(LC_ALL=C date -Ru)"
  echo "Architectures: ${ARCHITECTURES}"
  echo "Components: ${COMPONENT}"
  echo "Description: Official APT repository for CQ Sentinel (https://cqradio.app)"
  echo "SHA256:"
  (
    cd "${OUT_DIR}/dists/${SUITE}"
    find "${COMPONENT}" -type f \( -name 'Packages' -o -name 'Packages.gz' \) | sort | while read -r f; do
      SUM="$(sha256sum "$f" | awk '{print $1}')"
      SIZE="$(wc -c < "$f" | tr -d ' ')"
      printf " %s %16d %s\n" "$SUM" "$SIZE" "$f"
    done
  )
} > "$RELEASE_FILE"

if [ -n "${APT_GPG_PRIVATE_KEY:-}" ] && [ -n "${APT_GPG_KEY_ID:-}" ]; then
  if ! command -v gpg >/dev/null 2>&1; then
    echo "Error: gpg not found but APT_GPG_* variables are set." >&2
    exit 1
  fi
  GNUPGHOME="$(mktemp -d)"
  export GNUPGHOME
  trap 'rm -rf "$GNUPGHOME"' EXIT

  printf '%s\n' "$APT_GPG_PRIVATE_KEY" | gpg --batch --import

  GPG_ARGS=(--batch --yes --digest-algo SHA256 --default-key "$APT_GPG_KEY_ID")
  if [ -n "${APT_GPG_PASSPHRASE:-}" ]; then
    GPG_ARGS+=(--pinentry-mode loopback --passphrase "$APT_GPG_PASSPHRASE")
  fi

  gpg "${GPG_ARGS[@]}" --armor --detach-sign --output "${OUT_DIR}/dists/${SUITE}/Release.gpg" "$RELEASE_FILE"
  gpg "${GPG_ARGS[@]}" --clearsign --output "${OUT_DIR}/dists/${SUITE}/InRelease" "$RELEASE_FILE"
  gpg --batch --armor --export "$APT_GPG_KEY_ID" > "${OUT_DIR}/cq-archive-keyring.gpg.asc"
  echo "Signed APT Release/InRelease with key ${APT_GPG_KEY_ID}."
else
  echo "Notice: APT_GPG_PRIVATE_KEY / APT_GPG_KEY_ID not set; generated unsigned static APT repo in ${OUT_DIR}."
fi

echo "APT repository ready at ${OUT_DIR}"
