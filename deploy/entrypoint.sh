#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# License terms: https://www.mozilla.org/MPL/2.0/
#
# 容器入口：镜像内置 OpenCode。当 AGENT_RUNTIME=opencode 时，在同一容器内
# 启动一个只监听回环地址的 OpenCode HTTP 服务，然后用它作为 Agent Runtime。
# OpenCode 不获得 Shell、任意代码执行或宿主机文件修改权限；所有业务工具仍经
# MCP 回到 Rust，由 Rust 做权限与策略校验。

set -eu

generate_secret() {
  tr -dc 'a-f0-9' < /dev/urandom | head -c 32
}

start_opencode() {
  if [ "${OPENCODE_AUTOSTART:-true}" = "false" ]; then
    echo "[entrypoint] OPENCODE_AUTOSTART=false，跳过内置 OpenCode" >&2
    return 0
  fi

  server_url="${OPENCODE_SERVER_URL:-http://127.0.0.1:${OPENCODE_PORT:-4096}}"
  case "$server_url" in
    http://127.0.0.1:*|http://localhost:*)
      ;;
    *)
      echo "[entrypoint] OPENCODE_SERVER_URL 指向外部服务，跳过内置 OpenCode" >&2
      return 0
      ;;
  esac

  if ! command -v opencode >/dev/null 2>&1; then
    echo "[entrypoint] 镜像中找不到 opencode 可执行文件" >&2
    return 0
  fi

  port="${OPENCODE_PORT:-4096}"
  host="127.0.0.1"
  export OPENCODE_SERVER_URL="http://${host}:${port}"

  # 适配器要求密码；未配置时生成本次容器生命周期的随机密码。
  if [ -z "${OPENCODE_PASSWORD:-}" ]; then
    OPENCODE_PASSWORD="$(generate_secret)"
  fi
  export OPENCODE_PASSWORD
  export OPENCODE_SERVER_PASSWORD="$OPENCODE_PASSWORD"

  # 同一容器内 MCP 回连 Rust；未配置时生成独立令牌。
  if [ -z "${AGENT_MCP_TOKEN:-}" ]; then
    AGENT_MCP_TOKEN="$(generate_secret)"
    export AGENT_MCP_TOKEN
  fi

  mkdir -p /data/opencode
  export HOME=/data/opencode
  export XDG_CONFIG_HOME=/data/opencode/.config
  export XDG_DATA_HOME=/data/opencode/.local/share
  mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"

  config_path="${OPENCODE_CONFIG:-/data/opencode/opencode.json}"
  export OPENCODE_CONFIG="$config_path"

  # 用与 native 运行时相同的 OpenAI 兼容配置生成 OpenCode provider。
  if [ -n "${AGENT_BASE_URL:-}" ] && [ -n "${AGENT_MODEL:-}" ]; then
    api_key="${AGENT_API_KEY:-local}"
    steps="${AGENT_MAX_STEPS:-24}"
    jq -n \
      --arg base "$AGENT_BASE_URL" \
      --arg key "$api_key" \
      --arg model "$AGENT_MODEL" \
      --argjson steps "$steps" \
      '{
        "$schema": "https://opencode.ai/config.json",
        "provider": {
          "vn-patch": {
            "npm": "@ai-sdk/openai-compatible",
            "name": "VN Patch Gateway",
            "options": { "baseURL": $base, "apiKey": $key },
            "models": { ($model): { "name": $model } }
          }
        },
        "agent": {
          "vn-patch": {
            "description": "VN patch ingestion agent: MCP tools only",
            "mode": "primary",
            "steps": $steps,
            "permissions": [
              { "action": "*", "resource": "*", "effect": "deny" },
              { "action": "vn_patch_*", "resource": "*", "effect": "allow" }
            ]
          }
        },
        "model": ("vn-patch/" + $model)
      }' > "$config_path"
    # 适配器按 providerID/modelID 发送；provider 固定为 vn-patch。
    export OPENCODE_MODEL="vn-patch/${AGENT_MODEL}"
  else
    echo "[entrypoint] 未配置 AGENT_BASE_URL/AGENT_MODEL；OpenCode 需要已有的全局 provider 配置" >&2
  fi

  if [ -z "${OPENCODE_AGENT:-}" ]; then
    export OPENCODE_AGENT="vn-patch"
  fi

  echo "[entrypoint] 启动内置 OpenCode 服务 ${host}:${port}" >&2
  env -u VT_API_KEY -u TELEGRAM_BOT_TOKEN -u ADMIN_TOKEN -u GITHUB_TOKEN opencode serve --hostname "$host" --port "$port" &
  opencode_pid=$!

  i=0
  while [ "$i" -lt 60 ]; do
    if ! kill -0 "$opencode_pid" 2>/dev/null; then
      echo "[entrypoint] OpenCode 进程提前退出" >&2
      break
    fi
    if curl -sS --max-time 2 -o /dev/null "$OPENCODE_SERVER_URL/" 2>/dev/null; then
      echo "[entrypoint] OpenCode 已就绪" >&2
      break
    fi
    i=$((i + 1))
    sleep 1
  done
}

if [ "${AGENT_RUNTIME:-native}" = "opencode" ]; then
  start_opencode
fi

exec /usr/local/bin/vn-patch-auto
