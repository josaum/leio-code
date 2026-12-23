#!/usr/bin/env bash
# Pack a Claude Desktop MCP Bundle (.mcpb). Does not include the Rust crate.
set -euo pipefail
ROOT="$(cd -- "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(python3 -c "import json; print(json.load(open('${ROOT}/manifest.json'))['version'])")"
OUT="${1:-${ROOT}/releases/leio-code-${VERSION}.mcpb}"
ASSETS="${2:-}"
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/leio-mcpb.XXXXXX")"
cleanup() { rm -rf "${STAGE}"; }
trap cleanup EXIT

mkdir -p "$(dirname "${OUT}")"
cp "${ROOT}/LICENSE" "${ROOT}/LICENSE-MIT" "${ROOT}/LICENSE-APACHE" "${ROOT}/THIRD_PARTY.md" "${STAGE}/"
cp "${ROOT}/manifest.json" "${STAGE}/manifest.json"
cp "${ROOT}/assets/icon.png" "${STAGE}/icon.png"
python3 - "${ROOT}" "${ASSETS}" "${STAGE}" <<'PY'
import shutil
import sys
import zipfile
from pathlib import Path

root = Path(sys.argv[1])
stage = Path(sys.argv[3])
sys.path.insert(0, str(root / "scripts"))
from build_packages import PLATFORMS, VERSION, release_binary, stage_server

server = stage / "mcp"
stage_server(server, with_modules=True)
shutil.copy2(root / "mcp" / "desktop-launch.mjs", server)
if not sys.argv[2]:
    sys.exit(0)
assets = Path(sys.argv[2])
for files in PLATFORMS:
    platform = files["node_platform"]
    vendor = server / "vendor" / platform
    vendor.mkdir(parents=True)
    suffix = ".exe" if platform == "win32-x64" else ""
    shutil.copy2(release_binary(files["code"], assets), vendor / f"leio-code{suffix}")
    shutil.copy2(release_binary(files["harness"], assets), vendor / f"leio-harness{suffix}")
    if not suffix:
        for executable in vendor.iterdir():
            executable.chmod(0o755)
with zipfile.ZipFile(assets / f"leio-code-{VERSION}-windows-amd64-portable.zip") as archive:
    archive.extractall(stage / "portable", [n for n in archive.namelist() if n.startswith("leio-code/runtime/git/")])
runtime = stage / "mcp" / "runtime" / "win32-x64"
runtime.mkdir(parents=True)
shutil.move(stage / "portable" / "leio-code" / "runtime" / "git", runtime / "git")
shutil.rmtree(stage / "portable")
PY

npx --yes @anthropic-ai/mcpb@2.1.2 validate "${STAGE}/manifest.json"
npx --yes @anthropic-ai/mcpb@2.1.2 pack "${STAGE}" "${OUT}"
ls -lh "${OUT}"
echo "${OUT}"
