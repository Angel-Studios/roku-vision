#!/usr/bin/env bash
# Make the release packages (docs/architecture.md section 6).
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"

usage() {
    cat <<'EOF'
Usage: scripts/package.sh <command> [options]

Make the macOS, Windows, and Linux release packages for Roku Vision.

Commands:
  version
      Print the workspace version from the root Cargo.toml.

  tag-version <tag>
      Print the version of the release tag <tag>, which is v<number>.<number>.<number>.

  set-version <version>
      Write <version> to the root Cargo.toml and to the workspace crates in Cargo.lock.

  macos --binary <path> --out <dir> [--notices <file>] [--no-dmg] [--no-sign]
      Make <dir>/Roku Vision.app and <dir>/roku-vision-<version>-macos-universal.dmg.

  windows --cli <path> --launcher <path> --out <dir> [--notices <file>]
      Make <dir>/roku-vision-<version>-windows-x86_64.zip.

  linux --binary <path> --out <dir> [--notices <file>] [--no-deb]
      Make <dir>/roku-vision-<version>-linux-x86_64.tar.gz and
      <dir>/roku-vision_<version>_amd64.deb.

Options:
  -h, --help  Show this text.
EOF
}

log() {
    printf 'package: %s\n' "$*" >&2
}

die() {
    printf 'package: %s\n' "$*" >&2
    exit 1
}

usage_error() {
    printf 'package: %s\n' "$*" >&2
    usage >&2
    exit 2
}

require_cmd() {
    local cmd="$1"
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        die "${cmd} is not installed"
    fi
}

require_file() {
    local label="$1"
    local path="$2"
    if [ ! -f "${path}" ]; then
        die "${label} does not exist: ${path}"
    fi
}

abs_existing_file() {
    local path="$1"
    local dir
    local base
    dir="$(cd "$(dirname "${path}")" && pwd)"
    base="$(basename "${path}")"
    if [ "${dir}" = "/" ]; then
        printf '/%s\n' "${base}"
    else
        printf '%s/%s\n' "${dir}" "${base}"
    fi
}

read_version() {
    local cargo_toml="${repo_root}/Cargo.toml"
    require_file "Cargo.toml" "${cargo_toml}"

    local ver
    ver="$(awk '
        { sub(/\r$/, "") }
        /^\[workspace\.package\][[:space:]]*(#.*)?$/ { in_table = 1; next }
        /^\[/ { in_table = 0 }
        in_table && /^[[:space:]]*version[[:space:]]*=[[:space:]]*"[^"]+"/ {
            line = $0
            sub(/^[[:space:]]*version[[:space:]]*=[[:space:]]*"/, "", line)
            sub(/".*/, "", line)
            print line
            exit 0
        }
    ' "${cargo_toml}")"

    if [ -z "${ver}" ]; then
        die "version is absent from [workspace.package] in ${cargo_toml}"
    fi

    printf '%s\n' "${ver}"
}

cmd_version() {
    if [ "$#" -ne 0 ]; then
        usage_error "version takes no argument"
    fi
    read_version
}

require_version() {
    local number='(0|[1-9][0-9]*)'
    if ! [[ "$1" =~ ^${number}\.${number}\.${number}$ ]]; then
        die "not a version of the form <number>.<number>.<number>: $1"
    fi
}

cmd_tag_version() {
    if [ "$#" -ne 1 ]; then
        usage_error "tag-version needs one tag argument"
    fi

    local tag="$1"
    if [ "${tag}" = "${tag#v}" ]; then
        die "the tag ${tag} does not start with v"
    fi
    require_version "${tag#v}"
    printf '%s\n' "${tag#v}"
}

cmd_set_version() {
    if [ "$#" -ne 1 ]; then
        usage_error "set-version needs one version argument"
    fi

    local new_ver="$1"
    require_version "${new_ver}"
    require_cmd cargo

    # Stop here if the version line is absent.
    local old_ver
    old_ver="$(read_version)"

    local cargo_toml="${repo_root}/Cargo.toml"
    local temp_toml="${cargo_toml}.new"
    awk -v ver="${new_ver}" '
        /^\[/ { in_table = ($0 ~ /^\[workspace\.package\]/) }
        in_table && !changed && /^[[:space:]]*version[[:space:]]*=/ {
            sub(/"[^"]+"/, "\"" ver "\"")
            changed = 1
        }
        { print }
    ' "${cargo_toml}" >"${temp_toml}"
    mv "${temp_toml}" "${cargo_toml}"

    # This command changes only the workspace crates in Cargo.lock.
    (cd "${repo_root}" && cargo update --workspace --quiet) >&2
    log "changed the version from ${old_ver} to ${new_ver}"
}

cmd_macos() {
    local binary=""
    local out_dir=""
    local notices=""
    local no_dmg=0
    local no_sign=0

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --binary)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                binary="$2"
                shift 2
                ;;
            --out)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                out_dir="$2"
                shift 2
                ;;
            --notices)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                notices="$2"
                shift 2
                ;;
            --no-dmg)
                no_dmg=1
                shift
                ;;
            --no-sign)
                no_sign=1
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                usage_error "unknown option for macos: $1"
                ;;
        esac
    done

    if [ -z "${binary}" ]; then
        usage_error "macos needs --binary"
    fi
    if [ -z "${out_dir}" ]; then
        usage_error "macos needs --out"
    fi

    require_file "binary" "${binary}"
    binary="$(abs_existing_file "${binary}")"

    if [ -n "${notices}" ]; then
        require_file "notices file" "${notices}"
        notices="$(abs_existing_file "${notices}")"
    fi

    local plist_in="${repo_root}/packaging/macos/Info.plist.in"
    local icns="${repo_root}/packaging/macos/roku-vision.icns"
    local license_mit="${repo_root}/LICENSE-MIT"
    local license_apache="${repo_root}/LICENSE-APACHE"
    local font_license="${repo_root}/crates/rv-gui/assets/fonts/OFL.txt"
    local readme="${repo_root}/README.md"

    require_file "Info.plist template" "${plist_in}"
    require_file "icon file" "${icns}"
    require_file "license file" "${license_mit}"
    require_file "license file" "${license_apache}"
    require_file "font license file" "${font_license}"
    require_file "README file" "${readme}"

    if [ "${no_sign}" -eq 0 ]; then
        require_cmd codesign
    fi
    if [ "${no_dmg}" -eq 0 ]; then
        require_cmd hdiutil
    fi

    local ver
    ver="$(read_version)"

    mkdir -p "${out_dir}"
    out_dir="$(cd "${out_dir}" && pwd)"

    local app_dir="${out_dir}/Roku Vision.app"
    rm -rf "${app_dir}"
    mkdir -p "${app_dir}/Contents/MacOS" "${app_dir}/Contents/Resources"

    local escaped_ver
    escaped_ver="$(printf '%s' "${ver}" | sed 's/[\\/&]/\\&/g')"
    sed "s/@VERSION@/${escaped_ver}/g" "${plist_in}" >"${app_dir}/Contents/Info.plist"

    cp "${binary}" "${app_dir}/Contents/MacOS/roku-vision"
    chmod 755 "${app_dir}/Contents/MacOS/roku-vision"
    cp "${icns}" "${app_dir}/Contents/Resources/roku-vision.icns"
    cp "${license_mit}" "${app_dir}/Contents/Resources/LICENSE-MIT"
    cp "${license_apache}" "${app_dir}/Contents/Resources/LICENSE-APACHE"
    cp "${font_license}" "${app_dir}/Contents/Resources/FONT-LICENSE-OFL-1.1.txt"
    cp "${readme}" "${app_dir}/Contents/Resources/README.md"

    if [ -n "${notices}" ]; then
        cp "${notices}" "${app_dir}/Contents/Resources/THIRD-PARTY-LICENSES.html"
    fi

    printf 'APPL????' >"${app_dir}/Contents/PkgInfo"
    log "wrote ${app_dir}"

    if [ "${no_sign}" -eq 0 ]; then
        log "sign ${app_dir}"
        codesign --force --sign - "${app_dir}" >&2
        codesign --verify --strict --verbose=2 "${app_dir}" >&2
    fi

    local dmg_path=""
    if [ "${no_dmg}" -eq 0 ]; then
        local stage_dir="${out_dir}/dmg-staging"
        dmg_path="${out_dir}/roku-vision-${ver}-macos-universal.dmg"

        rm -rf "${stage_dir}"
        mkdir -p "${stage_dir}"

        if command -v ditto >/dev/null 2>&1; then
            ditto "${app_dir}" "${stage_dir}/Roku Vision.app"
        else
            cp -R "${app_dir}" "${stage_dir}/Roku Vision.app"
        fi
        ln -s /Applications "${stage_dir}/Applications"

        local attempt=1
        local max_attempts=3
        local created=0
        while [ "${attempt}" -le "${max_attempts}" ]; do
            log "make ${dmg_path} (try ${attempt} of ${max_attempts})"
            if hdiutil create -volname "Roku Vision" -srcfolder "${stage_dir}" \
                -format UDZO -ov "${dmg_path}" >&2; then
                created=1
                break
            fi
            if [ "${attempt}" -lt "${max_attempts}" ]; then
                sleep 5
            fi
            attempt=$((attempt + 1))
        done

        rm -rf "${stage_dir}"
        if [ "${created}" -ne 1 ]; then
            die "hdiutil failed after ${max_attempts} tries"
        fi
    fi

    printf '%s\n' "${app_dir}"
    if [ -n "${dmg_path}" ]; then
        printf '%s\n' "${dmg_path}"
    fi
}

cmd_windows() {
    local cli_bin=""
    local launcher_bin=""
    local out_dir=""
    local notices=""

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --cli)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                cli_bin="$2"
                shift 2
                ;;
            --launcher)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                launcher_bin="$2"
                shift 2
                ;;
            --out)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                out_dir="$2"
                shift 2
                ;;
            --notices)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                notices="$2"
                shift 2
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                usage_error "unknown option for windows: $1"
                ;;
        esac
    done

    if [ -z "${cli_bin}" ]; then
        usage_error "windows needs --cli"
    fi
    if [ -z "${launcher_bin}" ]; then
        usage_error "windows needs --launcher"
    fi
    if [ -z "${out_dir}" ]; then
        usage_error "windows needs --out"
    fi

    require_file "CLI binary" "${cli_bin}"
    cli_bin="$(abs_existing_file "${cli_bin}")"

    require_file "launcher binary" "${launcher_bin}"
    launcher_bin="$(abs_existing_file "${launcher_bin}")"

    if [ -n "${notices}" ]; then
        require_file "notices file" "${notices}"
        notices="$(abs_existing_file "${notices}")"
    fi

    local license_mit="${repo_root}/LICENSE-MIT"
    local license_apache="${repo_root}/LICENSE-APACHE"
    local font_license="${repo_root}/crates/rv-gui/assets/fonts/OFL.txt"
    local readme="${repo_root}/README.md"

    require_file "license file" "${license_mit}"
    require_file "license file" "${license_apache}"
    require_file "font license file" "${font_license}"
    require_file "README file" "${readme}"

    local zip_tool=""
    if command -v 7z >/dev/null 2>&1; then
        zip_tool="7z"
    elif command -v zip >/dev/null 2>&1; then
        zip_tool="zip"
    else
        die "7z or zip is not installed"
    fi

    local ver
    ver="$(read_version)"

    mkdir -p "${out_dir}"
    out_dir="$(cd "${out_dir}" && pwd)"

    local stage_name="roku-vision-${ver}-windows-x86_64"
    local stage_dir="${out_dir}/${stage_name}"
    local zip_name="${stage_name}.zip"
    local zip_path="${out_dir}/${zip_name}"

    rm -rf "${stage_dir}"
    mkdir -p "${stage_dir}"

    cp "${cli_bin}" "${stage_dir}/roku-vision.exe"
    cp "${launcher_bin}" "${stage_dir}/roku-vision-window.exe"
    cp "${license_mit}" "${stage_dir}/LICENSE-MIT"
    cp "${license_apache}" "${stage_dir}/LICENSE-APACHE"
    cp "${font_license}" "${stage_dir}/FONT-LICENSE-OFL-1.1.txt"
    cp "${readme}" "${stage_dir}/README.md"

    if [ -n "${notices}" ]; then
        cp "${notices}" "${stage_dir}/THIRD-PARTY-LICENSES.html"
    fi

    rm -f "${zip_path}"
    log "make ${zip_path} with ${zip_tool}"
    (
        cd "${out_dir}"
        if [ "${zip_tool}" = "7z" ]; then
            7z a -tzip "${zip_name}" "${stage_name}" >&2
        else
            zip -r -q "${zip_name}" "${stage_name}" >&2
        fi
    )
    rm -rf "${stage_dir}"

    printf '%s\n' "${zip_path}"
}

cmd_linux() {
    local binary=""
    local out_dir=""
    local notices=""
    local no_deb=0

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --binary)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                binary="$2"
                shift 2
                ;;
            --out)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                out_dir="$2"
                shift 2
                ;;
            --notices)
                if [ "$#" -lt 2 ]; then
                    usage_error "option $1 needs a value"
                fi
                notices="$2"
                shift 2
                ;;
            --no-deb)
                no_deb=1
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                usage_error "unknown option for linux: $1"
                ;;
        esac
    done

    if [ -z "${binary}" ]; then
        usage_error "linux needs --binary"
    fi
    if [ -z "${out_dir}" ]; then
        usage_error "linux needs --out"
    fi

    require_file "binary" "${binary}"
    binary="$(abs_existing_file "${binary}")"

    if [ -n "${notices}" ]; then
        require_file "notices file" "${notices}"
        notices="$(abs_existing_file "${notices}")"
    fi

    local desktop="${repo_root}/packaging/linux/roku-vision.desktop"
    local control_in="${repo_root}/packaging/linux/control.in"
    local copyright="${repo_root}/packaging/linux/copyright"
    local icon_png="${repo_root}/packaging/icon/roku-vision-256.png"
    local icon_svg="${repo_root}/packaging/icon/roku-vision.svg"
    local license_mit="${repo_root}/LICENSE-MIT"
    local license_apache="${repo_root}/LICENSE-APACHE"
    local font_license="${repo_root}/crates/rv-gui/assets/fonts/OFL.txt"
    local readme="${repo_root}/README.md"

    require_file "desktop file" "${desktop}"
    require_file "control template" "${control_in}"
    require_file "copyright file" "${copyright}"
    require_file "icon file" "${icon_png}"
    require_file "icon file" "${icon_svg}"
    require_file "license file" "${license_mit}"
    require_file "license file" "${license_apache}"
    require_file "font license file" "${font_license}"
    require_file "README file" "${readme}"

    if [ "${no_deb}" -eq 0 ]; then
        require_cmd dpkg-deb
        require_cmd objdump
    fi

    local ver
    ver="$(read_version)"

    mkdir -p "${out_dir}"
    out_dir="$(cd "${out_dir}" && pwd)"

    local stage_name="roku-vision-${ver}-linux-x86_64"
    local stage_dir="${out_dir}/${stage_name}"
    local tar_path="${out_dir}/${stage_name}.tar.gz"

    # The parent folders of `install -D` use the umask, and each user must read them.
    umask 022

    rm -rf "${stage_dir}"
    install -d -m 755 "${stage_dir}"
    install -m 755 "${binary}" "${stage_dir}/roku-vision"
    install -m 644 "${desktop}" "${stage_dir}/roku-vision.desktop"
    install -m 644 "${icon_png}" "${stage_dir}/roku-vision.png"
    install -m 644 "${license_mit}" "${stage_dir}/LICENSE-MIT"
    install -m 644 "${license_apache}" "${stage_dir}/LICENSE-APACHE"
    install -m 644 "${font_license}" "${stage_dir}/FONT-LICENSE-OFL-1.1.txt"
    install -m 644 "${readme}" "${stage_dir}/README.md"
    if [ -n "${notices}" ]; then
        install -m 644 "${notices}" "${stage_dir}/THIRD-PARTY-LICENSES.html"
    fi

    log "make ${tar_path}"
    tar -C "${out_dir}" --owner=0 --group=0 --numeric-owner -czf "${tar_path}" "${stage_name}"
    rm -rf "${stage_dir}"
    printf '%s\n' "${tar_path}"

    if [ "${no_deb}" -eq 1 ]; then
        return 0
    fi

    local deb_dir="${out_dir}/deb-staging"
    local deb_path="${out_dir}/roku-vision_${ver}_amd64.deb"
    local doc_dir="${deb_dir}/usr/share/doc/roku-vision"
    local icons_dir="${deb_dir}/usr/share/icons/hicolor"

    rm -rf "${deb_dir}"
    install -d -m 755 "${deb_dir}"
    install -D -m 755 "${binary}" "${deb_dir}/usr/bin/roku-vision"
    install -D -m 644 "${desktop}" "${deb_dir}/usr/share/applications/roku-vision.desktop"
    install -D -m 644 "${icon_png}" "${icons_dir}/256x256/apps/roku-vision.png"
    install -D -m 644 "${icon_svg}" "${icons_dir}/scalable/apps/roku-vision.svg"
    install -D -m 644 "${copyright}" "${doc_dir}/copyright"
    install -m 644 "${license_mit}" "${doc_dir}/LICENSE-MIT"
    install -m 644 "${license_apache}" "${doc_dir}/LICENSE-APACHE"
    install -m 644 "${font_license}" "${doc_dir}/FONT-LICENSE-OFL-1.1.txt"
    install -m 644 "${readme}" "${doc_dir}/README.md"
    if [ -n "${notices}" ]; then
        install -m 644 "${notices}" "${doc_dir}/THIRD-PARTY-LICENSES.html"
    fi

    # The newest symbol version of glibc in the binary gives the minimum glibc.
    local glibc
    glibc="$(objdump -T "${binary}" | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' \
        | sed 's/^GLIBC_//' | sort -Vu | tail -n 1)"
    if [ -z "${glibc}" ]; then
        die "cannot read the glibc version of ${binary}"
    fi

    local size
    size="$(du -sk "${deb_dir}/usr" | cut -f1)"

    install -d -m 755 "${deb_dir}/DEBIAN"
    sed -e "s/@VERSION@/${ver}/" -e "s/@GLIBC@/${glibc}/" -e "s/@INSTALLED_SIZE@/${size}/" \
        "${control_in}" >"${deb_dir}/DEBIAN/control"
    chmod 644 "${deb_dir}/DEBIAN/control"

    log "make ${deb_path} (glibc ${glibc} or later)"
    rm -f "${deb_path}"
    dpkg-deb --root-owner-group -Zxz --build "${deb_dir}" "${deb_path}" >&2
    rm -rf "${deb_dir}"
    printf '%s\n' "${deb_path}"
}

if [ "$#" -eq 0 ]; then
    usage >&2
    exit 2
fi

command_name="$1"
shift

case "${command_name}" in
    version)
        cmd_version "$@"
        ;;
    tag-version)
        cmd_tag_version "$@"
        ;;
    set-version)
        cmd_set_version "$@"
        ;;
    macos)
        cmd_macos "$@"
        ;;
    windows)
        cmd_windows "$@"
        ;;
    linux)
        cmd_linux "$@"
        ;;
    -h|--help)
        usage
        exit 0
        ;;
    *)
        usage_error "unknown command: ${command_name}"
        ;;
esac
