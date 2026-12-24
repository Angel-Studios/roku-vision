#!/usr/bin/env bash
# Run the local checks of the release packages.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/package-check.sh [--no-build]

Run the local checks of the release packages.

  (no option)  Run all checks that have their tools installed.
  --no-build   Skip step 2 and step 3. Use binaries from target/release/.
  -h, --help   Show this text.
EOF
}

no_build=0
if [ "$#" -eq 1 ]; then
    case "$1" in
        --no-build)
            no_build=1
            ;;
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

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"
cd "${repo_root}"

# A shared build host uses 12 jobs by default; set CARGO_BUILD_JOBS to change it.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-12}"

out_root="${repo_root}/target/package-check"
rm -rf "${out_root}"
mkdir -p "${out_root}"

current_step=""
passed_count=0
skipped_steps=()

step() {
    current_step="$1"
    printf '==> %s\n' "${current_step}"
}

skip() {
    local reason="$1"
    printf 'skip: %s\n' "${reason}"
    skipped_steps+=("${current_step}: ${reason}")
}

pass_step() {
    passed_count=$((passed_count + 1))
}

fail() {
    printf 'package-check: %s\n' "$*" >&2
    exit 1
}

require_cmd() {
    local cmd="$1"
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        fail "${cmd} is not installed"
    fi
}

require_release_binary() {
    local path="$1"
    if [ ! -f "${path}" ]; then
        fail "binary is absent: ${path} (run without --no-build to build it)"
    fi
}

has_rustup_target() {
    local target="$1"
    if ! command -v rustup >/dev/null 2>&1; then
        return 1
    fi
    grep -Fqx "${target}" < <(rustup target list --installed 2>/dev/null)
}

run_cargo() {
    nice -n 19 timeout 40m cargo "$@"
}

cli_bin="${repo_root}/target/release/roku-vision"
launcher_bin="${repo_root}/target/release/roku-vision-window"

# Step 1: shellcheck of the packaging scripts.
step "1: shellcheck"
if command -v shellcheck >/dev/null 2>&1; then
    if ! shellcheck scripts/package.sh scripts/make-icons.sh scripts/package-check.sh \
        scripts/tag-release.sh; then
        fail "shellcheck failed"
    fi
    pass_step
else
    skip "shellcheck is not installed"
fi

# Step 2: build the Linux release binaries.
step "2: build Linux release binaries"
if [ "${no_build}" -eq 1 ]; then
    skip "omitted by --no-build"
else
    if ! run_cargo build --release --locked -p roku-vision -p roku-vision-window; then
        fail "cargo build failed"
    fi
    pass_step
fi

# Step 3: run clippy on the launcher for x86_64-pc-windows-msvc.
step "3: clippy roku-vision-window for x86_64-pc-windows-msvc"
if [ "${no_build}" -eq 1 ]; then
    skip "omitted by --no-build"
elif has_rustup_target "x86_64-pc-windows-msvc"; then
    if ! run_cargo clippy --locked -p roku-vision-window \
        --target x86_64-pc-windows-msvc -- -D warnings; then
        fail "cargo clippy for x86_64-pc-windows-msvc failed"
    fi
    pass_step
else
    skip "rustup target x86_64-pc-windows-msvc is not installed"
fi

version="$(scripts/package.sh version)" || fail "scripts/package.sh version failed"
if [ -z "${version}" ]; then
    fail "scripts/package.sh version gave an empty string"
fi

# Step 4: make the macOS bundle with no dmg and no signature, then check it.
step "4: check macOS package layout and Info.plist"
require_cmd python3
require_release_binary "${cli_bin}"
if [ ! -f "${repo_root}/packaging/macos/roku-vision.icns" ]; then
    fail "icon file is absent: packaging/macos/roku-vision.icns"
fi
if ! scripts/package.sh macos \
    --binary "${cli_bin}" \
    --out "${out_root}/macos" \
    --no-dmg \
    --no-sign; then
    fail "scripts/package.sh macos failed"
fi
if ! python3 - "${out_root}/macos/Roku Vision.app" "${version}" "${repo_root}/crates/rv-gui/assets/fonts/OFL.txt" <<'EOF'
import os
import plistlib
import sys
from pathlib import Path

app_dir = Path(sys.argv[1])
version = sys.argv[2]
ofl_src = Path(sys.argv[3])

required_files = [
    "Contents/Info.plist",
    "Contents/PkgInfo",
    "Contents/MacOS/roku-vision",
    "Contents/Resources/roku-vision.icns",
    "Contents/Resources/LICENSE-MIT",
    "Contents/Resources/LICENSE-APACHE",
    "Contents/Resources/FONT-LICENSE-OFL-1.1.txt",
    "Contents/Resources/README.md",
]
for rel in required_files:
    path = app_dir / rel
    if not path.is_file():
        sys.exit(f"absent file in macOS bundle: {rel}")

if (app_dir / "Contents/Resources/FONT-LICENSE-OFL-1.1.txt").read_bytes() != ofl_src.read_bytes():
    sys.exit("FONT-LICENSE-OFL-1.1.txt in macOS bundle does not match assets/fonts/OFL.txt")

bin_path = app_dir / "Contents/MacOS/roku-vision"
if not os.access(bin_path, os.X_OK):
    sys.exit("macOS bundle binary is not executable")

pkg_info = (app_dir / "Contents/PkgInfo").read_bytes()
if pkg_info != b"APPL????":
    sys.exit(f"PkgInfo is {pkg_info!r}, expected b'APPL????'")

with (app_dir / "Contents/Info.plist").open("rb") as fh:
    plist = plistlib.load(fh)

expected = {
    "CFBundleDevelopmentRegion": "en",
    "CFBundleDisplayName": "Roku Vision",
    "CFBundleExecutable": "roku-vision",
    "CFBundleIconFile": "roku-vision",
    "CFBundleIdentifier": "com.angel.roku-vision",
    "CFBundleInfoDictionaryVersion": "6.0",
    "CFBundleName": "Roku Vision",
    "CFBundlePackageType": "APPL",
    "CFBundleShortVersionString": version,
    "CFBundleVersion": version,
    "LSApplicationCategoryType": "public.app-category.developer-tools",
    "LSMinimumSystemVersion": "11.0",
    "NSHighResolutionCapable": True,
    "NSHumanReadableCopyright": "MIT OR Apache-2.0. Roku, Inc. does not make or support this program.",
    "NSSupportsAutomaticGraphicsSwitching": True,
}
for key, want in expected.items():
    if key not in plist:
        sys.exit(f"Info.plist key is absent: {key}")
    got = plist[key]
    if type(got) is not type(want) or got != want:
        sys.exit(f"Info.plist key {key} is {got!r}, expected {want!r}")
EOF
then
    fail "macOS bundle check failed"
fi
pass_step

# Step 5: make the Windows zip with a stand-in notices file, then check it.
step "5: check Windows package zip layout"
require_cmd python3
require_release_binary "${cli_bin}"
require_release_binary "${launcher_bin}"
notices_stub="${out_root}/stand-in-notices.html"
printf '<!doctype html><title>Stand-in notices</title><p>Stand-in notices.</p>\n' \
    >"${notices_stub}"
if ! scripts/package.sh windows \
    --cli "${cli_bin}" \
    --launcher "${launcher_bin}" \
    --out "${out_root}/windows" \
    --notices "${notices_stub}"; then
    fail "scripts/package.sh windows failed"
fi
win_zip="${out_root}/windows/roku-vision-${version}-windows-x86_64.zip"
if ! python3 - "${win_zip}" "${version}" "${repo_root}/crates/rv-gui/assets/fonts/OFL.txt" <<'EOF'
import sys
import zipfile
from pathlib import Path

zip_path = Path(sys.argv[1])
version = sys.argv[2]
ofl_src = Path(sys.argv[3])
prefix = f"roku-vision-{version}-windows-x86_64"

if not zip_path.is_file():
    sys.exit(f"zip file is absent: {zip_path}")

expected = {
    f"{prefix}/roku-vision.exe",
    f"{prefix}/roku-vision-window.exe",
    f"{prefix}/LICENSE-MIT",
    f"{prefix}/LICENSE-APACHE",
    f"{prefix}/FONT-LICENSE-OFL-1.1.txt",
    f"{prefix}/README.md",
    f"{prefix}/THIRD-PARTY-LICENSES.html",
}

files = []
with zipfile.ZipFile(zip_path) as zf:
    for info in zf.infolist():
        name = info.filename
        if "\\" in name:
            sys.exit(f"zip entry uses a backslash: {name}")
        parts = [part for part in name.split("/") if part]
        if not parts or parts[0] != prefix:
            sys.exit(f"zip entry is outside {prefix}/: {name}")
        if info.is_dir():
            if len(parts) != 1:
                sys.exit(f"unexpected folder in zip: {name}")
            continue
        files.append(name)
    ofl_entry = f"{prefix}/FONT-LICENSE-OFL-1.1.txt"
    if ofl_entry in files and zf.read(ofl_entry) != ofl_src.read_bytes():
        sys.exit("FONT-LICENSE-OFL-1.1.txt in Windows zip does not match assets/fonts/OFL.txt")

if len(files) != len(set(files)):
    sys.exit("zip holds duplicate file entries")

got = set(files)
if got != expected:
    missing = sorted(expected - got)
    extra = sorted(got - expected)
    sys.exit(f"zip file list mismatch: absent={missing}, extra={extra}")
EOF
then
    fail "Windows zip check failed"
fi
pass_step

# Step 6: make the Linux packages with a stand-in notices file, then check them.
step "6: check Linux package layouts"
require_cmd python3
require_release_binary "${cli_bin}"
if command -v desktop-file-validate >/dev/null 2>&1; then
    if ! desktop-file-validate packaging/linux/roku-vision.desktop; then
        fail "desktop-file-validate failed"
    fi
fi
linux_args=(--binary "${cli_bin}" --out "${out_root}/linux" --notices "${notices_stub}")
linux_deb="${out_root}/linux/roku-vision_${version}_amd64.deb"
if ! command -v dpkg-deb >/dev/null 2>&1; then
    printf 'note: dpkg-deb is not installed; .deb check omitted\n'
    linux_args+=(--no-deb)
    linux_deb=""
fi
if ! scripts/package.sh linux "${linux_args[@]}"; then
    fail "scripts/package.sh linux failed"
fi
if ! python3 - "${out_root}/linux/roku-vision-${version}-linux-x86_64.tar.gz" \
    "${linux_deb}" "${version}" <<'EOF'
import io
import subprocess
import sys
import tarfile

tar_path, deb_path, version = sys.argv[1:]
docs = {
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "FONT-LICENSE-OFL-1.1.txt",
    "README.md",
    "THIRD-PARTY-LICENSES.html",
}


def check(tar, expected, program, label):
    files = {}
    for info in tar.getmembers():
        name = info.name.removeprefix("./").rstrip("/")
        if info.uid != 0 or info.gid != 0:
            sys.exit(f"{label}: owner is not root: {name}")
        if info.isdir():
            if info.mode != 0o755:
                sys.exit(f"{label}: folder mode is {info.mode:o}: {name}")
        elif info.isfile():
            files[name] = info.mode
        else:
            sys.exit(f"{label}: entry is not a file or a folder: {name}")
    if set(files) != expected:
        absent = sorted(expected - set(files))
        extra = sorted(set(files) - expected)
        sys.exit(f"{label}: file list mismatch: absent={absent}, extra={extra}")
    for name, mode in files.items():
        want = 0o755 if name == program else 0o644
        if mode != want:
            sys.exit(f"{label}: file mode is {mode:o}, expected {want:o}: {name}")


prefix = f"roku-vision-{version}-linux-x86_64"
names = docs | {"roku-vision", "roku-vision.desktop", "roku-vision.png"}
with tarfile.open(tar_path, "r:gz") as tar:
    check(tar, {f"{prefix}/{name}" for name in names}, f"{prefix}/roku-vision", ".tar.gz")

if deb_path:
    data = subprocess.run(
        ["dpkg-deb", "--fsys-tarfile", deb_path], check=True, capture_output=True
    ).stdout
    expected = {f"usr/share/doc/roku-vision/{name}" for name in docs | {"copyright"}} | {
        "usr/bin/roku-vision",
        "usr/share/applications/roku-vision.desktop",
        "usr/share/icons/hicolor/256x256/apps/roku-vision.png",
        "usr/share/icons/hicolor/scalable/apps/roku-vision.svg",
    }
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        check(tar, expected, "usr/bin/roku-vision", ".deb")
    control = subprocess.run(
        ["dpkg-deb", "--field", deb_path], check=True, capture_output=True, text=True
    ).stdout
    if f"Version: {version}\n" not in control or "@" in control:
        sys.exit(f".deb: control file is not correct:\n{control}")
EOF
then
    fail "Linux package check failed"
fi
pass_step

# Step 7: write the third-party license notices when cargo-about is installed.
step "7: write third-party license notices"
if cargo about --version >/dev/null 2>&1; then
    macos_notices="${out_root}/THIRD-PARTY-LICENSES-macos.html"
    windows_notices="${out_root}/THIRD-PARTY-LICENSES-windows.html"
    linux_notices="${out_root}/THIRD-PARTY-LICENSES-linux.html"
    if ! run_cargo about generate --locked \
        -c about.toml \
        -m crates/roku-vision/Cargo.toml \
        --target aarch64-apple-darwin \
        -o "${macos_notices}" \
        packaging/about.hbs; then
        fail "cargo about generate failed for macOS"
    fi
    if ! run_cargo about generate --locked \
        -c about.toml \
        -m crates/roku-vision/Cargo.toml \
        --target x86_64-pc-windows-msvc \
        -o "${windows_notices}" \
        packaging/about.hbs; then
        fail "cargo about generate failed for Windows"
    fi
    if ! run_cargo about generate --locked \
        -c about.toml \
        -m crates/roku-vision/Cargo.toml \
        --target x86_64-unknown-linux-gnu \
        -o "${linux_notices}" \
        packaging/about.hbs; then
        fail "cargo about generate failed for Linux"
    fi
    for notice_file in "${macos_notices}" "${windows_notices}" "${linux_notices}"; do
        if ! grep -Fq "epaint_default_fonts" "${notice_file}"; then
            fail "${notice_file} does not name epaint_default_fonts"
        fi
        if ! grep -Fq "SIL OPEN FONT LICENSE" "${notice_file}"; then
            fail "${notice_file} does not hold SIL OPEN FONT LICENSE"
        fi
    done
    pass_step
else
    skip "cargo-about is not installed"
fi

# Step 8: check the GitHub workflow files.
step "8: check GitHub workflows"
if command -v actionlint >/dev/null 2>&1; then
    if ! actionlint .github/workflows/ci.yml .github/workflows/release.yml \
            .github/workflows/tag-release.yml; then
        fail "actionlint failed"
    fi
    pass_step
elif command -v docker >/dev/null 2>&1 \
    && docker image inspect rhysd/actionlint:1.7.12 >/dev/null 2>&1; then
    if ! docker run --rm \
        -v "${repo_root}:/repo:ro" \
        --workdir /repo \
        rhysd/actionlint:1.7.12 \
        -no-color .github/workflows/ci.yml .github/workflows/release.yml \
            .github/workflows/tag-release.yml; then
        fail "actionlint in docker failed"
    fi
    pass_step
else
    if command -v yamllint >/dev/null 2>&1; then
        if ! yamllint -d relaxed .github/workflows/ci.yml .github/workflows/release.yml \
            .github/workflows/tag-release.yml; then
            fail "yamllint failed"
        fi
    fi
    require_cmd python3
    if ! python3 - ".github/workflows/release.yml" <<'EOF'
import re
import sys
from pathlib import Path

try:
    import yaml
except ModuleNotFoundError:
    sys.exit("PyYAML is not installed")

path = Path(sys.argv[1])
with path.open("r", encoding="utf-8") as fh:
    data = yaml.safe_load(fh)

if not isinstance(data, dict):
    sys.exit("release.yml root is not a mapping")

# PyYAML reads the YAML 1.1 key "on" as the boolean True.
triggers = data.get(True) if True in data else data.get("on")
if not isinstance(triggers, dict):
    sys.exit("release.yml has no trigger mapping")

push = triggers.get("push")
if not isinstance(push, dict) or not push.get("tags"):
    sys.exit("release.yml has no push.tags trigger")

if "workflow_dispatch" not in triggers:
    sys.exit("release.yml has no workflow_dispatch trigger")

jobs = data.get("jobs")
if not isinstance(jobs, dict):
    sys.exit("release.yml has no jobs mapping")

for job_name in ("version", "macos", "windows", "linux", "release"):
    if job_name not in jobs:
        sys.exit(f"release.yml job is absent: {job_name}")

uses_re = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+@[0-9a-f]{40}$")
uses_count = 0

def check_node(node, where):
    global uses_count
    if isinstance(node, dict):
        if "uses" in node:
            val = node["uses"]
            uses_count += 1
            if not isinstance(val, str) or not uses_re.match(val):
                sys.exit(f"unpinned uses at {where}: {val!r}")
        for key, value in node.items():
            check_node(value, f"{where}.{key}")
    elif isinstance(node, list):
        for idx, value in enumerate(node):
            check_node(value, f"{where}[{idx}]")

check_node(jobs, "jobs")
if uses_count == 0:
    sys.exit("release.yml has no uses entry")
EOF
    then
        fail "Python check of release.yml failed"
    fi
    pass_step
fi

# Step 9: build and run the Windows launcher in wine.
step "9: run roku-vision-window in wine"
wine_missing=""
if ! command -v wine >/dev/null 2>&1; then
    wine_missing="${wine_missing} wine"
fi
if ! command -v zig >/dev/null 2>&1; then
    wine_missing="${wine_missing} zig"
fi
if ! has_rustup_target "x86_64-pc-windows-gnu"; then
    wine_missing="${wine_missing} x86_64-pc-windows-gnu"
fi

if [ -n "${wine_missing}" ]; then
    skip "absent:${wine_missing}"
else
    wine_dir="${out_root}/wine"
    wine_prefix="${wine_dir}/prefix"
    wine_target="${wine_dir}/target"
    zig_wrapper="${wine_dir}/zigcc.sh"
    stand_in_rs="${wine_dir}/stand_in.rs"
    wine_launcher="${wine_dir}/roku-vision-window.exe"
    wine_child="${wine_dir}/roku-vision.exe"
    mkdir -p "${wine_dir}"

    cat <<'EOF' >"${zig_wrapper}"
#!/usr/bin/env bash
args=()
for a in "$@"; do
  case "$a" in
    -lgcc_eh) args+=("-lunwind") ;;
    -lgcc_s|-lgcc|-l:libpthread.a|-lmsvcrt|-Wl,--disable-auto-image-base|-fno-use-linker-plugin) ;;
    *) args+=("$a") ;;
  esac
done
exec zig cc -target x86_64-windows-gnu "${args[@]}"
EOF
    chmod 755 "${zig_wrapper}"

    if ! CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${zig_wrapper}" \
        run_cargo build --release --locked \
        -p roku-vision-window \
        --target x86_64-pc-windows-gnu \
        --target-dir "${wine_target}"; then
        fail "Windows launcher build for x86_64-pc-windows-gnu failed"
    fi
    cp "${wine_target}/x86_64-pc-windows-gnu/release/roku-vision-window.exe" \
        "${wine_launcher}"

    cat <<'EOF' >"${stand_in_rs}"
fn main() {
    for arg in std::env::args().skip(1) {
        eprintln!("{arg}");
    }
    std::process::exit(3);
}
EOF
    if ! nice -n 19 timeout 40m rustc --edition 2024 \
        --target x86_64-pc-windows-gnu \
        -C "linker=${zig_wrapper}" \
        -o "${wine_child}" \
        "${stand_in_rs}"; then
        fail "stand-in child build for x86_64-pc-windows-gnu failed"
    fi

    readobj_tool=""
    for candidate in llvm-readobj llvm-readobj-21 llvm-readobj-20 llvm-readobj-19 llvm-readobj-18; do
        if command -v "${candidate}" >/dev/null 2>&1; then
            readobj_tool="${candidate}"
            break
        fi
    done
    if [ -n "${readobj_tool}" ]; then
        launcher_headers="$("${readobj_tool}" --file-headers "${wine_launcher}")" \
            || fail "${readobj_tool} failed on ${wine_launcher}"
        if ! grep -Fq "IMAGE_SUBSYSTEM_WINDOWS_GUI" <<<"${launcher_headers}"; then
            fail "launcher subsystem is not IMAGE_SUBSYSTEM_WINDOWS_GUI"
        fi
        child_headers="$("${readobj_tool}" --file-headers "${wine_child}")" \
            || fail "${readobj_tool} failed on ${wine_child}"
        if ! grep -Fq "IMAGE_SUBSYSTEM_WINDOWS_CUI" <<<"${child_headers}"; then
            fail "stand-in child subsystem is not IMAGE_SUBSYSTEM_WINDOWS_CUI"
        fi
    else
        printf 'note: llvm-readobj is not installed; subsystem check omitted\n'
    fi

    wine_status=0
    WINEDEBUG=-all WINEPREFIX="${wine_prefix}" timeout 180 \
        wine "${wine_launcher}" open "a b" || wine_status=$?
    if [ "${wine_status}" -ne 3 ]; then
        fail "wine launcher exited with ${wine_status}, expected 3"
    fi

    log_file=""
    if [ -d "${wine_prefix}/drive_c/users" ]; then
        log_file="$(find "${wine_prefix}/drive_c/users" -type f \
            \( -path '*/AppData/Local/Temp/roku-vision-window.log' \
               -o -path '*/Temp/roku-vision-window.log' \) \
            -print -quit)"
    fi
    if [ -z "${log_file}" ] || [ ! -f "${log_file}" ]; then
        fail "roku-vision-window.log is absent under ${wine_prefix}"
    fi
    log_text="$(tr -d '\r' <"${log_file}")"
    if ! grep -Fqx "open" <<<"${log_text}"; then
        fail "wine launcher log does not hold the line open: ${log_file}"
    fi
    if ! grep -Fqx "a b" <<<"${log_text}"; then
        fail "wine launcher log does not hold the line a b: ${log_file}"
    fi
    pass_step
fi

printf '\npackage-check: %d passed, %d skipped\n' "${passed_count}" "${#skipped_steps[@]}"
if [ "${#skipped_steps[@]}" -gt 0 ]; then
    printf 'package-check: skipped steps:\n'
    for item in "${skipped_steps[@]}"; do
        printf '  - %s\n' "${item}"
    done
fi
