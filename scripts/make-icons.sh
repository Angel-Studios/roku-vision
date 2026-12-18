#!/usr/bin/env bash
# Make the program icon files of the release packages.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/make-icons.sh

Make the PNG, .icns, .ico, .rc, and .res files from packaging/icon/roku-vision.svg.

  (no option)  Make each icon file from the SVG source.
  -h, --help   Show this text.
EOF
}

if [ "$#" -eq 1 ]; then
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            exit 2
            ;;
    esac
elif [ "$#" -gt 1 ]; then
    usage >&2
    exit 2
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."

svg="packaging/icon/roku-vision.svg"
out_png="packaging/icon/roku-vision-256.png"
out_icns="packaging/macos/roku-vision.icns"
out_ico="packaging/windows/roku-vision.ico"
out_rc="packaging/windows/roku-vision.rc"
out_res="packaging/windows/roku-vision.res"

if [ ! -f "${svg}" ]; then
    printf 'make-icons: %s does not exist\n' "${svg}" >&2
    exit 1
fi

require_cmd() {
    local cmd="$1"
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        printf 'make-icons: %s is not installed\n' "${cmd}" >&2
        exit 1
    fi
}

# ImageMagick strips the 256 PNG metadata and writes the .ico file.
require_cmd magick

if command -v inkscape >/dev/null 2>&1; then
    svg_tool="inkscape"
else
    svg_tool="magick"
fi

if command -v iconutil >/dev/null 2>&1; then
    icns_tool="iconutil"
elif command -v png2icns >/dev/null 2>&1; then
    icns_tool="png2icns"
else
    printf 'make-icons: iconutil or png2icns is not installed\n' >&2
    exit 1
fi

rc_tool=""
for candidate in llvm-rc llvm-rc-22 llvm-rc-21 llvm-rc-20 llvm-rc-19 llvm-rc-18 llvm-rc-17 rc.exe; do
    if command -v "${candidate}" >/dev/null 2>&1; then
        rc_tool="${candidate}"
        break
    fi
done
if [ -z "${rc_tool}" ]; then
    printf 'make-icons: llvm-rc (or rc.exe) is not installed\n' >&2
    exit 1
fi

tmp_dir="$(mktemp -d)"
cleanup() {
    rm -rf "${tmp_dir}"
}
trap cleanup EXIT

mkdir -p packaging/icon packaging/macos packaging/windows

sizes=(16 24 32 48 64 128 256 512 1024)
printf '==> make PNG set with %s\n' "${svg_tool}"
for size in "${sizes[@]}"; do
    png="${tmp_dir}/icon-${size}.png"
    if [ "${svg_tool}" = "inkscape" ]; then
        inkscape \
            --export-type=png \
            --export-width="${size}" \
            --export-filename="${png}" \
            "${svg}"
    else
        magick -background none -density 192 "${svg}" -resize "${size}x${size}" "${png}"
    fi
done

printf '==> write %s\n' "${out_png}"
magick "${tmp_dir}/icon-256.png" -strip -define png:exclude-chunks=date,time "${out_png}"

printf '==> write %s with %s\n' "${out_icns}" "${icns_tool}"
if [ "${icns_tool}" = "iconutil" ]; then
    iconset_dir="${tmp_dir}/roku-vision.iconset"
    mkdir -p "${iconset_dir}"
    cp "${tmp_dir}/icon-16.png" "${iconset_dir}/icon_16x16.png"
    cp "${tmp_dir}/icon-32.png" "${iconset_dir}/icon_16x16@2x.png"
    cp "${tmp_dir}/icon-32.png" "${iconset_dir}/icon_32x32.png"
    cp "${tmp_dir}/icon-64.png" "${iconset_dir}/icon_32x32@2x.png"
    cp "${tmp_dir}/icon-128.png" "${iconset_dir}/icon_128x128.png"
    cp "${tmp_dir}/icon-256.png" "${iconset_dir}/icon_128x128@2x.png"
    cp "${tmp_dir}/icon-256.png" "${iconset_dir}/icon_256x256.png"
    cp "${tmp_dir}/icon-512.png" "${iconset_dir}/icon_256x256@2x.png"
    cp "${tmp_dir}/icon-512.png" "${iconset_dir}/icon_512x512.png"
    cp "${tmp_dir}/icon-1024.png" "${iconset_dir}/icon_512x512@2x.png"
    iconutil -c icns "${iconset_dir}" -o "${out_icns}"
else
    icns_sizes=(16 32 128 256 512 1024)
    icns_pngs=()
    for size in "${icns_sizes[@]}"; do
        icns_pngs+=("${tmp_dir}/icon-${size}.png")
    done
    rm -f "${out_icns}"
    png2icns "${out_icns}" "${icns_pngs[@]}"
fi

printf '==> write %s with magick\n' "${out_ico}"
ico_sizes=(16 24 32 48 64 256)
ico_pngs=()
for size in "${ico_sizes[@]}"; do
    ico_pngs+=("${tmp_dir}/icon-${size}.png")
done
magick "${ico_pngs[@]}" -strip -define png:exclude-chunks=date,time "${out_ico}"

if [ ! -f "${out_rc}" ]; then
    printf '==> write %s\n' "${out_rc}"
    cat <<'EOF' >"${out_rc}"
/* Program icon resource for Roku Vision on Windows. */
1 ICON "roku-vision.ico"
EOF
fi

printf '==> compile %s with %s\n' "${out_res}" "${rc_tool}"
(
    cd packaging/windows
    MSYS_NO_PATHCONV=1 "${rc_tool}" /fo roku-vision.res roku-vision.rc
)
if [ ! -s "${out_res}" ]; then
    printf 'make-icons: %s is absent or empty\n' "${out_res}" >&2
    exit 1
fi

outputs=(
    "${out_png}"
    "${out_icns}"
    "${out_ico}"
    "${out_rc}"
    "${out_res}"
)
printf 'make-icons: wrote %s files\n' "${#outputs[@]}"
for file in "${outputs[@]}"; do
    size="$(wc -c <"${file}" | tr -d '[:space:]')"
    printf '  %s (%s bytes)\n' "${file}" "${size}"
done
