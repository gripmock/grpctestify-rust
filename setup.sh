#!/bin/sh

set -eu

repo=gripmock/grpctestify-rust
api_url="https://api.github.com/repos/$repo/releases/latest"
install_dir=
if [ -n "${HOME:-}" ]; then
	install_dir="$HOME/.local/bin"
fi
tmp_dir=
staged=

fail() {
	printf 'Error: %s\n' "$1" >&2
	exit 1
}

cleanup() {
	[ -z "$staged" ] || rm -f "$staged"
	[ -z "$tmp_dir" ] || rm -rf "$tmp_dir"
}

trap cleanup 0
trap 'exit 1' HUP INT TERM

while [ "$#" -gt 0 ]; do
	case "$1" in
	--install-dir)
		[ "$#" -ge 2 ] || fail "--install-dir requires a directory"
		install_dir=$2
		shift 2
		;;
	--install-dir=*)
		install_dir=${1#*=}
		shift
		;;
	*)
		fail "unknown argument: $1"
		;;
	esac
done

[ -n "$install_dir" ] || fail "HOME is not set; pass --install-dir"
command -v curl >/dev/null 2>&1 || fail "curl is required"
command -v tar >/dev/null 2>&1 || fail "tar is required"

os=$(uname -s)
case "$os" in
Linux) os=linux ;;
Darwin) os=macos ;;
FreeBSD) os=freebsd ;;
*) fail "unsupported operating system: $os" ;;
esac

arch=$(uname -m)
case "$arch" in
x86_64 | amd64) arch=amd64 ;;
aarch64 | arm64) arch=arm64 ;;
*) fail "unsupported architecture: $arch" ;;
esac

case "$os" in
freebsd)
	[ "$arch" = amd64 ] || fail "FreeBSD is currently supported on amd64 only"
	asset="grpctestify-freebsd-amd64.tar.gz"
	;;
macos)
	asset="grpctestify-macos-$arch.tar.gz"
	;;
linux)
	suffix=
	for loader in /lib/ld-musl-*.so.1 /lib64/ld-musl-*.so.1; do
		if [ -e "$loader" ]; then
			suffix=-musl
			break
		fi
	done
	if [ -z "$suffix" ] && command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
		suffix=-musl
	fi
	asset="grpctestify-linux-$arch$suffix.tar.gz"
	;;
esac

if command -v sha256sum >/dev/null 2>&1; then
	checksum_command=sha256sum
elif command -v shasum >/dev/null 2>&1; then
	checksum_command=shasum
elif command -v sha256 >/dev/null 2>&1; then
	checksum_command=sha256
else
	fail "a SHA-256 checksum utility is required"
fi

github_api_get() {
	if [ -n "${GITHUB_TOKEN:-}" ]; then
		case "$GITHUB_TOKEN" in
		*[!A-Za-z0-9._-]*) fail "GITHUB_TOKEN contains unsupported characters" ;;
		esac
		printf 'header = "Authorization: Bearer %s"\n' "$GITHUB_TOKEN" | curl -fsSL -K - "$1"
	else
		curl -fsSL "$1"
	fi
}

release=$(github_api_get "$api_url") || fail "could not resolve the latest release"
version=$(printf '%s\n' "$release" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\{0,1\}\([^"]*\)".*/\1/p' | sed -n '1p')
case "$version" in
"" | *[!A-Za-z0-9.+_-]*) fail "latest release response has an invalid tag" ;;
esac

base_url="https://github.com/$repo/releases/download/v$version"
tmp_dir=$(mktemp -d "${TMPDIR:-/tmp}/grpctestify-install.XXXXXX") || fail "could not create a temporary directory"
checksums="$tmp_dir/checksums.txt"
archive="$tmp_dir/$asset"
extract_dir="$tmp_dir/extracted"
curl -fsSL "$base_url/checksums.txt" -o "$checksums" || fail "could not download checksums"
curl -fsSL "$base_url/$asset" -o "$archive" || fail "could not download $asset"

expected=$(awk -v name="$asset" '$2 == name { print $1; exit }' "$checksums")
[ "${#expected}" -eq 64 ] || fail "checksum for $asset was not found"
expected=$(printf '%s' "$expected" | tr '[:upper:]' '[:lower:]')
case "$expected" in
*[!0-9a-f]*) fail "checksum for $asset is malformed" ;;
esac

case "$checksum_command" in
sha256sum) actual=$(sha256sum "$archive" | awk '{ print $1 }') ;;
shasum) actual=$(shasum -a 256 "$archive" | awk '{ print $1 }') ;;
sha256) actual=$(sha256 -q "$archive") ;;
esac
actual=$(printf '%s' "$actual" | tr '[:upper:]' '[:lower:]')
[ "$actual" = "$expected" ] || fail "checksum mismatch for $asset"

mkdir -p "$extract_dir"
tar -xzf "$archive" -C "$extract_dir" grpctestify || fail "could not extract grpctestify"
binary="$extract_dir/grpctestify"
[ -f "$binary" ] || fail "grpctestify was not present in the archive"

target="$install_dir/grpctestify"
[ ! -d "$target" ] || fail "install target is a directory: $target"
mkdir -p "$install_dir" || fail "could not create install directory"
staged="$install_dir/.grpctestify.$$"
cp "$binary" "$staged" || fail "could not stage grpctestify"
chmod 755 "$staged" || fail "could not make grpctestify executable"
mv -f "$staged" "$target" || fail "could not install grpctestify"
staged=

printf 'Installed grpctestify %s to %s\n' "$version" "$target"
case ":${PATH:-}:" in
*":$install_dir:"*) ;;
*) printf 'Add %s to PATH to run grpctestify from any directory.\n' "$install_dir" ;;
esac
