#!/bin/sh
# Installs or updates Rhythm on Ubuntu or Debian (amd64) from the project's server:
#
#   curl -fsSL https://rhythm.type-allegro.dev/download/install.sh | sh
#
# It downloads the .deb, checks its SHA-256 against the published one and hands it
# to apt (which asks for the sudo password). Removing: sudo apt remove ohmyrhythm
# (the data in ~/.local/share/io.github.eflat4617.ohmyrhythm stays).
set -eu

BASE="${RHYTHM_DOWNLOAD_BASE:-https://rhythm.type-allegro.dev/download}"

fail() { echo "$1" >&2; exit 1; }

command -v apt-get >/dev/null 2>&1 || fail "apt가 있는 배포판(Ubuntu, Debian)에서만 설치할 수 있습니다."
command -v curl >/dev/null 2>&1 || fail "curl이 필요합니다: sudo apt install curl"
arch=$(dpkg --print-architecture 2>/dev/null || echo unknown)
[ "$arch" = "amd64" ] || fail "Rhythm의 Linux 설치 파일은 amd64(x86_64)용입니다. 이 기기는 $arch 입니다."

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
chmod 755 "$tmp"

echo "Rhythm을 내려받는 중입니다..."
curl -fsSL "$BASE/Rhythm.deb" -o "$tmp/Rhythm.deb"
want=$(curl -fsSL "$BASE/Rhythm.deb.sha256" | cut -d' ' -f1)
got=$(sha256sum "$tmp/Rhythm.deb" | cut -d' ' -f1)
[ -n "$want" ] && [ "$want" = "$got" ] || fail "내려받은 파일이 올바르지 않습니다(SHA-256 불일치). 다시 시도해 주세요."
chmod 644 "$tmp/Rhythm.deb"

echo "설치하는 중입니다..."
if [ "$(id -u)" -eq 0 ]; then
    apt-get install -y --reinstall "$tmp/Rhythm.deb"
else
    sudo apt-get install -y --reinstall "$tmp/Rhythm.deb"
fi

echo "Rhythm을 설치했습니다. 앱 목록에서 Rhythm을 여세요. (열려 있었다면 종료했다 다시 여세요.)"
