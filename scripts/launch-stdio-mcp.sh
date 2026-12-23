#!/usr/bin/env bash
# Single stdio MCP bootstrap for the Claude plugin and project .mcp.json.
set -euo pipefail

HOME="${HOME:-${USERPROFILE:-}}"

# Claude Desktop often starts MCP with a stripped PATH. Prefer the cargo-installed
# binary so a stale unpacked snapshot cannot win via walk-up `target/`.
if [[ -z "${LEIO_CODE_BIN:-}" && -n "${HOME}" ]]; then
  if [[ -x "${HOME}/.cargo/bin/leio-code.exe" ]]; then
    export LEIO_CODE_BIN="${HOME}/.cargo/bin/leio-code.exe"
  elif [[ -x "${HOME}/.cargo/bin/leio-code" ]]; then
    export LEIO_CODE_BIN="${HOME}/.cargo/bin/leio-code"
  fi
fi
for dir in "${HOME}/.cargo/bin" "${HOME}/.local/bin" "/opt/homebrew/bin" "/usr/local/bin"; do
  if [[ -n "${dir}" && -d "${dir}" ]]; then
    case ":${PATH}:" in
      *":${dir}:"*) ;;
      *) export PATH="${dir}:${PATH}" ;;
    esac
  fi
done

if ! command -v node >/dev/null 2>&1; then
  for candidate in \
    "${HOME}"/.nvm/versions/node/*/bin \
    "${HOME}"/.local/share/fnm/node-versions/*/installation/bin \
    "${HOME}/Library/Application Support/fnm/node-versions"/*/installation/bin \
    "${HOME}/.volta/bin" \
    "/c/Program Files/nodejs" \
    "${PROGRAMFILES:-}/nodejs" \
    "${APPDATA:-}/nvm"/* \
    "${APPDATA:-}/fnm/node-versions"/*/installation \
    "${LOCALAPPDATA:-}/fnm_multishells"/*; do
    if [[ -n "${candidate}" ]] && [[ -x "${candidate}/node" || -x "${candidate}/node.exe" ]]; then
      export PATH="${candidate}:${PATH}"
    fi
  done
fi

if [[ -n "${CLAUDE_PLUGIN_ROOT:-}" && -f "${CLAUDE_PLUGIN_ROOT}/mcp/index.js" ]]; then
  ROOT="${CLAUDE_PLUGIN_ROOT}"
else
  ROOT="$(cd -- "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fi

MCP_DIR="${ROOT}/mcp"
if [[ ! -f "${MCP_DIR}/index.js" ]]; then
  echo "leio-code: mcp/index.js not found under ${ROOT}" >&2
  exit 1
fi

if [[ ! -d "${MCP_DIR}/node_modules/@modelcontextprotocol/sdk" ]] \
  || [[ ! -d "${MCP_DIR}/node_modules/@modelcontextprotocol/server" ]] \
  || [[ ! -d "${MCP_DIR}/node_modules/@modelcontextprotocol/ext-apps" ]] \
  || [[ ! -d "${MCP_DIR}/node_modules/zod" ]]; then
  if command -v pnpm >/dev/null 2>&1; then
    pnpm install --dir "${MCP_DIR}" --prod --ignore-scripts --ignore-workspace >/dev/null
  elif [[ -f "${MCP_DIR}/package-lock.json" ]]; then
    npm ci --prefix "${MCP_DIR}" --omit=dev --ignore-scripts >/dev/null
  else
    npm install --prefix "${MCP_DIR}" --omit=dev --ignore-scripts >/dev/null
  fi
fi

ENTRYPOINT="${MCP_DIR}/index.js"
if command -v cygpath >/dev/null 2>&1; then
  case "$(uname -s 2>/dev/null || true)" in
    MINGW*|MSYS*|CYGWIN*)
      ENTRYPOINT="$(cygpath -w "${ENTRYPOINT}")"
      ;;
  esac
fi

exec node "${ENTRYPOINT}"
