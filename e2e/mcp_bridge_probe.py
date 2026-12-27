#!/usr/bin/env python3
"""Engine probe for sidecar tool_bridge=mcp end-to-end tests.

Reads the generated mcp.json, starts the MCP bridge, calls one platform tool,
then calls complete_step with an output payload accepted by platformd.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mcp-config", required=True)
    parser.add_argument("--tool", default="get_time")
    parser.add_argument("--tool-args", default="{}")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    with open(args.mcp_config, encoding="utf-8") as handle:
        config = json.load(handle)
    entry = (config.get("mcpServers") or {}).get("platform") or {}
    env = os.environ.copy()
    env.update(entry.get("env") or {})
    proc = subprocess.Popen(
        [entry["command"], *list(entry.get("args") or [])],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        bufsize=1,
    )
    counter = {"id": 0}

    def request(method: str, params: dict) -> dict:
        counter["id"] += 1
        request_id = counter["id"]
        assert proc.stdin is not None and proc.stdout is not None
        proc.stdin.write(
            json.dumps(
                {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
                ensure_ascii=False,
            )
            + "\n"
        )
        proc.stdin.flush()
        while True:
            line = proc.stdout.readline()
            if not line:
                raise RuntimeError(f"MCP bridge closed while waiting for {method}")
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            if message.get("id") != request_id:
                continue
            if "error" in message:
                raise RuntimeError(f"MCP {method} error: {message['error']}")
            return message.get("result") or {}

    def notify(method: str) -> None:
        assert proc.stdin is not None
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method}) + "\n")
        proc.stdin.flush()

    try:
        request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "bot-launcher-e2e-mcp-probe", "version": "0.1"},
            },
        )
        notify("notifications/initialized")
        tools = [item.get("name") for item in (request("tools/list", {}).get("tools") or [])]
        if args.tool not in tools or "complete_step" not in tools:
            raise RuntimeError(f"unexpected tools/list: {tools}")
        result = request(
            "tools/call",
            {"name": args.tool, "arguments": json.loads(args.tool_args)},
        )
        if result.get("isError"):
            detail = (result.get("content") or [{}])[0].get("text", "")
            raise RuntimeError(f"tool {args.tool} failed: {detail}")
        text = (result.get("content") or [{}])[0].get("text", "")
        try:
            tool_result = json.loads(text)
        except json.JSONDecodeError:
            tool_result = {"raw": text}
        output = {"summary": "mcp bridge ok", "toolResult": tool_result}
        completion = request(
            "tools/call",
            {"name": "complete_step", "arguments": output},
        )
        if completion.get("isError"):
            detail = (completion.get("content") or [{}])[0].get("text", "")
            raise RuntimeError(f"complete_step failed: {detail}")
        return 0
    finally:
        try:
            if proc.stdin is not None:
                proc.stdin.close()
        except Exception:
            pass
        try:
            proc.terminate()
            proc.wait(timeout=3)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:  # noqa: BLE001
        print(f"[mcp_bridge_probe] {exc}", file=sys.stderr)
        raise SystemExit(1)
