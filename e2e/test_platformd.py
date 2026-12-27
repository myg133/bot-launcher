#!/usr/bin/env python3
"""platformd 集成测试：用本地 stub sidecar 驱动完整回调/状态机契约。

不启动真实 sidecar，只通过 HTTP 模拟 sidecar 的受理、取消与回调，
因此不依赖也不修改 agent_sidecar 源码。
"""

from __future__ import annotations

import http.client
import base64
import hashlib
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import xml.etree.ElementTree as ET
import zipfile
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLATFORMD = Path(os.environ.get("BOT_LAUNCHERD_BIN", ROOT / "target/release/bot-launcherd"))
CALLBACK_TOKEN = "test-callback-token"
SECRET_MODEL_TOKEN = "model-token-must-not-leak-7f3a"


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class StubSidecar:
    """记录 platformd 发来的请求，并按契约返回受理/取消回执。"""

    def __init__(self) -> None:
        self.requests: list[dict] = []
        self.cancelled: list[str] = []
        self.reject_runs_remaining = 0
        self.reject_runs_status = 503
        self.accept_delay = 0.0
        self.engine_refresh_count = 0
        self.required_token: str | None = None
        self.lock = threading.Condition()
        state = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def _read_body(self) -> dict:
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length) if length else b""
                if not raw:
                    return {}
                return json.loads(raw.decode("utf-8"))

            def _send(self, status: int, payload: dict) -> None:
                body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
                try:
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass

            def do_GET(self) -> None:  # noqa: N802
                if self.path == "/healthz":
                    self._send(200, {"ok": True})
                elif self.path == "/v1/capabilities":
                    if not state._authorized(self.headers):
                        self._send(
                            401,
                            {"error": {"code": "UNAUTHORIZED", "message": "unauthorized"}},
                        )
                        return
                    self._send(
                        200,
                        {
                            "protocolVersion": 2,
                            "protocolVersions": [1, 2],
                            "engines": state.engine_capabilities("1.10.0"),
                            "limits": {
                                "concurrencyTotal": 8,
                                "concurrencyPerEngine": 4,
                                "timeoutSeconds": 600,
                                "attachmentsMaxCount": 16,
                                "attachmentsMaxBytes": 33554432,
                            },
                            "deliveryModes": ["callback", "sse"],
                            "authRequired": state.required_token is not None,
                        },
                    )
                else:
                    self._send(404, {"error": {"code": "NOT_FOUND", "message": "not found"}})

            def do_POST(self) -> None:  # noqa: N802
                body = self._read_body()
                reject = False
                reject_status = 503
                accept_delay = 0.0
                with state.lock:
                    state.requests.append(
                        {
                            "path": self.path,
                            "headers": {k.lower(): v for k, v in self.headers.items()},
                            "body": body,
                        }
                    )
                    if self.path.startswith("/v1/runs/") and self.path.endswith("/cancel"):
                        state.cancelled.append(self.path.split("/")[3])
                    if self.path == "/v1/runs":
                        if state.reject_runs_remaining > 0:
                            state.reject_runs_remaining -= 1
                            reject = True
                            reject_status = state.reject_runs_status
                        accept_delay = state.accept_delay
                    state.lock.notify_all()
                if self.path == "/v1/runs" and accept_delay > 0:
                    time.sleep(accept_delay)
                if self.path == "/v1/runs":
                    if reject:
                        self._send(
                            reject_status,
                            {
                                "error": {
                                    "code": "SIDECAR_UNAVAILABLE",
                                    "message": "stub transient dispatch failure",
                                }
                            },
                        )
                        return
                    self._send(
                        202,
                        {
                            "protocolVersion": 2,
                            "runId": body.get("runId", ""),
                            "attemptId": body.get("attemptId", ""),
                            "status": "accepted",
                        },
                    )
                elif self.path == "/v1/admin/engines/refresh":
                    if not state._authorized(self.headers):
                        self._send(
                            401,
                            {"error": {"code": "UNAUTHORIZED", "message": "unauthorized"}},
                        )
                        return
                    with state.lock:
                        state.engine_refresh_count += 1
                        version = f"1.10.{state.engine_refresh_count}"
                    self._send(200, {"items": state.engine_capabilities(version)})
                elif self.path.startswith("/v1/runs/") and self.path.endswith("/cancel"):
                    self._send(
                        202,
                        {
                            "protocolVersion": 2,
                            "runId": self.path.split("/")[3],
                            "attemptId": body.get("attemptId", ""),
                            "status": "cancelling",
                        },
                    )
                else:
                    self._send(404, {"error": {"code": "NOT_FOUND", "message": "not found"}})

        self.port = free_port()
        self.server = ThreadingHTTPServer(("127.0.0.1", self.port), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def _authorized(self, headers: object) -> bool:
        if self.required_token is None:
            return True
        value = headers.get("Authorization") if hasattr(headers, "get") else None
        return value == f"Bearer {self.required_token}"

    def engine_capabilities(self, pi_version: str) -> list[dict]:
        return [
            {
                "name": "fake",
                "available": True,
                "version": "test",
                "parser": "pi",
                "source": "config",
            },
            {
                "name": "pi",
                "available": True,
                "version": pi_version,
                "parser": "pi",
                "source": "config",
                "executable": "/usr/local/bin/pi",
                "supportsResume": True,
                "supportsAttachments": True,
                "supportsMcp": True,
                "modelSource": "engine",
            },
            {
                "name": "omp",
                "available": True,
                "version": "omp 1.0.0",
                "parser": "omp",
                "source": "discovered",
                "executable": "/usr/local/bin/omp",
                "supportsResume": True,
                "supportsAttachments": False,
                "supportsMcp": False,
                "modelSource": "engine",
            },
            {
                "name": "missing-cli",
                "available": False,
                "unavailableReason": "可执行文件未找到: missing-cli",
                "parser": "generic",
                "source": "config",
            },
        ]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def set_reject_runs(self, count: int, status: int = 503) -> None:
        with self.lock:
            self.reject_runs_remaining = count
            self.reject_runs_status = status
            self.lock.notify_all()

    def set_accept_delay(self, seconds: float) -> None:
        with self.lock:
            self.accept_delay = seconds
            self.lock.notify_all()

    def wait_dispatches(
        self, run_id: str, count: int, timeout: float = 5.0
    ) -> list[dict]:
        deadline = time.monotonic() + timeout
        with self.lock:
            while True:
                matches = [
                    req
                    for req in self.requests
                    if req["path"] == "/v1/runs" and req["body"].get("runId") == run_id
                ]
                if len(matches) >= count:
                    return matches
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AssertionError(
                        f"未等到 run {run_id} 的 {count} 次派发请求（已收到 {len(matches)} 次）"
                    )
                self.lock.wait(remaining)

    def wait_dispatch(self, run_id: str, timeout: float = 5.0) -> dict:
        return self.wait_dispatches(run_id, 1, timeout)[0]

    def wait_cancel(self, run_id: str, timeout: float = 5.0) -> None:
        deadline = time.monotonic() + timeout
        with self.lock:
            while run_id not in self.cancelled:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AssertionError(f"未等到 run {run_id} 的取消请求")
                self.lock.wait(remaining)

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


class StubUpstream:
    def __init__(self, delay: float = 0.0) -> None:
        self.requests: list[dict] = []
        self.delay = delay
        self.lock = threading.Lock()
        state = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length) if length else b""
                try:
                    parsed = json.loads(raw.decode("utf-8")) if raw else {}
                except json.JSONDecodeError:
                    parsed = {"_raw": raw.decode("utf-8", errors="replace")}
                with state.lock:
                    state.requests.append(
                        {
                            "path": self.path,
                            "authorization": self.headers.get("Authorization"),
                            "x_test": self.headers.get("X-Test"),
                            "body": parsed,
                        }
                    )
                if state.delay > 0:
                    time.sleep(state.delay)
                payload = json.dumps(
                    {"ok": True, "model": parsed.get("model")}
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                try:
                    self.wfile.write(payload)
                except (BrokenPipeError, ConnectionResetError):
                    pass

        self.port = free_port()
        self.server = ThreadingHTTPServer(("127.0.0.1", self.port), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}/v1"

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


ALL_CAPABILITY_TOOLS = [
    "get_time",
    "list_notes",
    "write_note",
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "find_files",
    "search_text",
    "trash_file",
    "run_command",
    "web_search",
    "web_fetch",
    "browser_open",
    "browser_navigate",
    "browser_back",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_screenshot",
    "browser_tabs",
    "browser_wait",
    "browser_close",
    "screenshot",
    "keys",
    "pointer",
    "ui_tree",
    "ui_action",
    "open_app",
    "open_file",
    "list_apps",
    "office_capabilities",
    "office_inspect",
    "office_read",
    "office_preview",
    "office_validate",
    "office_create",
    "office_edit",
    "office_convert",
    "image_generation",
    "video_generation",
    "background_command",
    "write_stdin",
    "background_status",
    "background_list",
    "background_kill",
    "memory_add",
    "memory_update",
    "memory_remove",
    "memory_search",
    "memory_get",
    "knowledge_search",
    "knowledge_read",
    "knowledge_create",
    "knowledge_update",
    "knowledge_delete",
    "skill_list",
    "skill_read",
    "skill_propose",
    "routine_query",
    "routine_propose",
    "personal_todo",
    "todo_list",
    "todo_update",
    "apply_patch",
    "code_map",
    "code_symbols",
    "code_outline",
    "code_navigate",
    "browser_request",
    "browser_upload",
    "browser_download",
    "browser_cookies",
    "browser_new_tab",
    "browser_switch_tab",
    "computer_status",
    "office_template",
    "office_render_check",
    "office_to_pdf",
    "memory_link",
    "memory_relations",
    "memory_merge",
    "memory_extract",
    "memory_sync_project",
    "skill_run",
    "ask_bot",
    "ask_user",
    "send_to_bot",
    "read_bot_chats",
    "group_plan",
    "group_plan_status",
    "group_pause",
    "task_spawn",
    "assign_task",
    "task_status",
    "task_message",
    "task_cancel",
    "provider_list",
    "usage_query",
    "comfyui_workflow",
    "media_job_status",
    "auto_check_list",
    "attachment_store",
    "attachments_list",
    "attachment_read",
    "work_location_add",
    "work_location_list",
    "work_location_remove",
    "folder_lock_acquire",
    "folder_lock_release",
    "folder_lock_status",
    "calendar_list",
    "calendar_add",
    "calendar_delete",
    "contacts_list",
    "contacts_add",
    "contacts_search",
    "contacts_delete",
    "connector_call",
    "plugin_list",
    "channel_send",
    "remote_status",
    "acp_status",
    "chat_search",
    "sandbox_adapters",
    "python_run",
    "js_run",
    "background_recover",
]


class PlatformdCase(unittest.TestCase):
    xvfb: subprocess.Popen | None = None
    xvfb_display: str | None = None

    @classmethod
    def setUpClass(cls) -> None:
        if not shutil.which("Xvfb"):
            return
        read_fd, write_fd = os.pipe()
        try:
            proc = subprocess.Popen(
                [
                    "Xvfb",
                    "-displayfd",
                    str(write_fd),
                    "-screen",
                    "0",
                    "1024x768x24",
                    "-nolisten",
                    "tcp",
                    "-noreset",
                ],
                pass_fds=(write_fd,),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        finally:
            os.close(write_fd)
        try:
            with os.fdopen(read_fd, "r", encoding="utf-8") as reader:
                line = reader.readline().strip()
        except OSError:
            line = ""
        if line.isdigit():
            cls.xvfb = proc
            cls.xvfb_display = f":{line}"
        else:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()

    @classmethod
    def tearDownClass(cls) -> None:
        if cls.xvfb is not None and cls.xvfb.poll() is None:
            cls.xvfb.terminate()
            try:
                cls.xvfb.wait(timeout=5)
            except subprocess.TimeoutExpired:
                cls.xvfb.kill()
                cls.xvfb.wait(timeout=3)
        cls.xvfb = None
        cls.xvfb_display = None

    def setUp(self) -> None:
        if not PLATFORMD.exists():
            raise unittest.SkipTest(f"缺少 platformd 二进制: {PLATFORMD}")
        self.tmp = tempfile.TemporaryDirectory(prefix="bot-launcher-platform-test-")
        self.data_dir = Path(self.tmp.name) / "data"
        self.data_dir.mkdir()
        self.work_root = Path(self.tmp.name) / "sidecar-work"
        self.work_root.mkdir()
        self.stub = StubSidecar()
        self.port = free_port()
        self.extra_env: dict[str, str] = {}
        self.config_path = Path(self.tmp.name) / "config.json"
        self.write_config()
        self.log_path = Path(self.tmp.name) / "platformd.log"
        self.proc = self.start_platformd()

    def tearDown(self) -> None:
        self.stop_platformd()
        self.stub.close()
        self.tmp.cleanup()

    def write_config(
        self,
        sidecar_url: str | None = None,
        sidecar_token: str | None = None,
    ) -> None:
        config = {
            "listen": f"127.0.0.1:{self.port}",
            "dataDir": str(self.data_dir),
            "callbackUrl": f"http://127.0.0.1:{self.port}/internal/callbacks",
            "callbackToken": CALLBACK_TOKEN,
            "sandbox": {"mode": "auto", "network": False},
            "sidecar": {
                "url": sidecar_url or self.stub.url,
                "token": sidecar_token,
                "spawn": False,
                "workRoot": str(self.work_root),
            },
            "defaults": {
                "runtime": {
                    "engine": "fake",
                    "modelId": "local-test-model",
                    "modelTokenEnv": "BOT_LAUNCHER_TEST_MODEL_TOKEN",
                    "budgetSeconds": 60,
                    "heartbeatIntervalSeconds": 1,
                    "leaseSeconds": 3,
                },
                "policy": {
                    "allowedTools": ["get_time", "list_notes"],
                    "autoApproveTools": [],
                },
                "ui": {
                    "hotkey": "$mod+Shift+space",
                    "width": 680,
                    "height": 460,
                },
            },
        }
        self.config_path.write_text(json.dumps(config, ensure_ascii=False), encoding="utf-8")

    def start_platformd(self) -> subprocess.Popen:
        env = os.environ.copy()
        env["BOT_LAUNCHER_TEST_MODEL_TOKEN"] = SECRET_MODEL_TOKEN
        if self.xvfb_display:
            env["DISPLAY"] = self.xvfb_display
        env.update(self.extra_env)
        log = open(self.log_path, "ab")
        proc = subprocess.Popen(
            [str(PLATFORMD), str(self.config_path)],
            stdout=log,
            stderr=subprocess.STDOUT,
            env=env,
        )
        log.close()
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                self.fail(f"platformd 提前退出: {self.log_path.read_text(errors='replace')}")
            try:
                status, _ = self.request("GET", "/healthz")
                if status == 200:
                    return proc
            except OSError:
                time.sleep(0.05)
        self.fail(f"platformd 未就绪:\n{self.log_path.read_text(errors='replace')}")

    def stop_platformd(self) -> None:
        proc = getattr(self, "proc", None)
        if proc is None or proc.poll() is not None:
            return
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2)

    def request(
        self,
        method: str,
        path: str,
        body: dict | None = None,
        headers: dict | None = None,
        token: str | None = None,
    ) -> tuple[int, dict]:
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=60)
        payload = json.dumps(body, ensure_ascii=False).encode("utf-8") if body is not None else None
        hdrs = {"Accept": "application/json"}
        if payload is not None:
            hdrs["Content-Type"] = "application/json"
        if token is not None:
            hdrs["Authorization"] = f"Bearer {token}"
        if headers:
            hdrs.update(headers)
        conn.request(method, path, body=payload, headers=hdrs)
        resp = conn.getresponse()
        raw = resp.read()
        conn.close()
        try:
            parsed = json.loads(raw.decode("utf-8")) if raw else {}
        except json.JSONDecodeError:
            parsed = {"_raw": raw.decode("utf-8", errors="replace")}
        return resp.status, parsed

    def api(self, method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
        return self.request(method, path, body)

    def callback(self, event: dict, token: str | None = CALLBACK_TOKEN) -> tuple[int, dict]:
        return self.request("POST", "/internal/callbacks", event, token=token)

    def create_run(self, session_id: str | None = None, text: str = "你好") -> dict:
        if session_id is None:
            status, created = self.api("POST", "/api/sessions", {"title": "测试会话"})
            self.assertEqual(status, 201, created)
            session_id = created["session"]["id"]
        status, accepted = self.api("POST", f"/api/sessions/{session_id}/messages", {"text": text})
        self.assertEqual(status, 202, accepted)
        run_id = accepted["runId"]
        dispatch = self.stub.wait_dispatch(run_id)
        step = dispatch["body"]["step"]
        return {
            "session_id": session_id,
            "run_id": run_id,
            "attempt_id": accepted["attemptId"],
            "step_run_id": step["stepRunId"],
            "step": step,
            "request": dispatch["body"],
        }

    def base_event(self, run: dict, kind: str, callback_id: str) -> dict:
        return {
            "protocolVersion": 2,
            "kind": kind,
            "runId": run["run_id"],
            "attemptId": run["attempt_id"],
            "stepRunId": run["step_run_id"],
            "sessionId": run["session_id"],
            "callbackId": callback_id,
        }

    def run_view(self, run_id: str) -> dict:
        status, payload = self.api("GET", f"/api/runs/{run_id}")
        self.assertEqual(status, 200, payload)
        return payload["run"]

    def session_view(self, session_id: str) -> dict:
        status, payload = self.api("GET", f"/api/sessions/{session_id}")
        self.assertEqual(status, 200, payload)
        return payload

    def wait_run(self, run_id: str, predicate, timeout: float = 6.0) -> dict:
        deadline = time.monotonic() + timeout
        last = {}
        while time.monotonic() < deadline:
            last = self.run_view(run_id)
            if predicate(last):
                return last
            time.sleep(0.05)
        self.fail(f"等待 run 状态超时，最后状态: {json.dumps(last, ensure_ascii=False)}")

    def settings_payload(self) -> dict:
        status, payload = self.api("GET", "/api/settings")
        self.assertEqual(status, 200, payload)
        return payload["settings"]

    def pet_view(self) -> dict:
        status, payload = self.api("GET", "/api/pet/state")
        self.assertEqual(status, 200, payload)
        return payload

    def set_policy(self, allowed: list[str], auto_approve: list[str] | None = None) -> None:
        settings = self.settings_payload()
        settings["policy"]["securityPreset"] = "custom"
        settings["policy"]["allowedTools"] = list(allowed)
        settings["policy"]["autoApproveTools"] = list(auto_approve or [])
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)

    def set_mcp_permission(self, mode: str) -> None:
        settings = self.settings_payload()
        settings["policy"]["securityPreset"] = "custom"
        settings["policy"]["mcpPermission"] = mode
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)

    def apply_security_preset(self, level: str) -> dict:
        settings = self.settings_payload()
        settings["policy"]["securityPreset"] = level
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        return self.settings_payload()

    def create_session(self, payload: dict | None = None) -> dict:
        status, created = self.api("POST", "/api/sessions", payload or {})
        self.assertEqual(status, 201, created)
        return created["session"]

    def tool_call(self, run: dict, name: str, args: dict, callback_id: str) -> dict:
        event = self.base_event(run, "tool_call", callback_id)
        event.update({"toolName": name, "args": args})
        status, payload = self.callback(event)
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload.get("kind"), "tool_result", payload)
        return payload

    def complete_run(
        self,
        run: dict,
        text: str = "完成",
        usage: dict | None = None,
        prefix: str | None = None,
    ) -> dict:
        prefix = prefix or f"cb-{run['run_id'][-8:]}"
        step = self.base_event(run, "step_completed", f"{prefix}-step")
        step.update({"status": "submitted", "output": {"text": text}})
        if usage is not None:
            step["usage"] = usage
        status, receipt = self.callback(step)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "finish", receipt)
        settled = self.base_event(run, "settled", f"{prefix}-settled")
        settled["runtimeStatus"] = "completed"
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        return receipt

    def run_ctx_from_dispatch(self, dispatch: dict) -> dict:
        body = dispatch["body"]
        return {
            "run_id": body["runId"],
            "attempt_id": body["attemptId"],
            "step_run_id": body["step"]["stepRunId"],
            "session_id": body["sessionId"],
        }

    def approve_payload(self, payload: dict, scope: str = "once") -> dict:
        approval_id = payload["error"]["details"]["approvalId"]
        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": scope},
        )
        self.assertEqual(status, 200, decided)
        return decided

    # ---------------- tests ----------------

    def test_session_message_validation_and_dispatch(self) -> None:
        status, created = self.api("POST", "/api/sessions", {})
        self.assertEqual(status, 201, created)
        session = created["session"]
        self.assertEqual(session["title"], "新对话")
        sid = session["id"]

        status, renamed = self.api("PATCH", f"/api/sessions/{sid}", {"title": "  新标题  "})
        self.assertEqual(status, 200, renamed)
        self.assertEqual(renamed["session"]["title"], "新标题")

        for bad_title in ["   ", "x" * 121]:
            status, payload = self.api("PATCH", f"/api/sessions/{sid}", {"title": bad_title})
            self.assertEqual(status, 400, payload)
            self.assertEqual(payload["error"]["code"], "INVALID_TITLE")

        status, payload = self.api("POST", f"/api/sessions/{sid}/messages", {"text": "   "})
        self.assertEqual(status, 400, payload)
        self.assertEqual(payload["error"]["code"], "EMPTY_MESSAGE")
        status, payload = self.api("POST", f"/api/sessions/{sid}/messages", {"text": "x" * 32001})
        self.assertEqual(status, 400, payload)
        self.assertEqual(payload["error"]["code"], "MESSAGE_TOO_LONG")
        status, payload = self.api("POST", "/api/sessions/nope/messages", {"text": "hi"})
        self.assertEqual(status, 404, payload)
        self.assertEqual(payload["error"]["code"], "SESSION_NOT_FOUND")

        run = self.create_run(sid, "请回复")
        request = run["request"]
        self.assertEqual(request["protocolVersion"], 2)
        self.assertEqual(request["runtime"]["engine"], "fake")
        self.assertEqual(request["runtime"]["modelId"], "local-test-model")
        self.assertNotIn("modelToken", request["runtime"])
        self.assertNotIn("baseUrl", request["runtime"])
        self.assertEqual(request["step"]["outputSchema"]["type"], "object")
        self.assertEqual(
            [tool["name"] for tool in request["step"]["tools"]],
            ["get_time", "list_notes"],
        )

        # Token 不得出现在任何 API 输出中（请求只有内容，不落盘）
        status, sessions = self.api("GET", "/api/sessions")
        self.assertEqual(status, 200)
        self.assertNotIn(SECRET_MODEL_TOKEN, json.dumps(sessions, ensure_ascii=False))
        self.assertNotIn(SECRET_MODEL_TOKEN, json.dumps(self.settings_payload(), ensure_ascii=False))
        self.assertNotIn(SECRET_MODEL_TOKEN, json.dumps(self.session_view(sid), ensure_ascii=False))

        detail = self.session_view(sid)
        self.assertEqual(len(detail["messages"]), 1)
        self.assertEqual(detail["messages"][0]["role"], "user")
        self.assertEqual(detail["latestRun"]["status"], "running")
        sessions = self.api("GET", "/api/sessions")[1]["sessions"]
        self.assertTrue(any(s["id"] == sid and s["active"] for s in sessions))

        # 完成后可继续发消息
        run_event = self.base_event(run, "step_completed", "cb-step-1")
        run_event.update({"status": "submitted", "output": {"text": "收到"}})
        status, receipt = self.callback(run_event)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "finish")
        settled = self.base_event(run, "settled", "cb-settled-1")
        settled["runtimeStatus"] = "completed"
        status, receipt = self.callback(settled)
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt.get("ack"))
        final = self.run_view(run["run_id"])
        self.assertEqual(final["status"], "completed")
        self.assertEqual(final["output"]["text"], "收到")
        messages = self.session_view(sid)["messages"]
        self.assertEqual([m["role"] for m in messages], ["user", "assistant"])
        self.assertEqual(messages[-1]["text"], "收到")

    def test_message_attachments_forwarded_to_sidecar(self) -> None:
        session = self.create_session({"title": "附件消息"})
        sid = session["id"]
        image = b"\x89PNG\r\n\x1a\n" + b"vision-image-bytes"
        status, uploaded = self.api(
            "POST",
            f"/api/sessions/{sid}/attachments",
            {
                "name": "shot.png",
                "mime": "image/png",
                "contentBase64": base64.b64encode(image).decode("ascii"),
            },
        )
        self.assertEqual(status, 201, uploaded)
        attachment = uploaded["attachment"]
        self.assertEqual(attachment["name"], "shot.png")
        self.assertEqual(attachment["mime"], "image/png")

        status, missing = self.api(
            "POST", f"/api/sessions/{sid}/messages", {"text": "看图", "attachmentIds": ["att_missing"]}
        )
        self.assertEqual(status, 404, missing)
        self.assertEqual(missing["error"]["code"], "ATTACHMENT_NOT_FOUND")
        status, too_many = self.api(
            "POST",
            f"/api/sessions/{sid}/messages",
            {"text": "看图", "attachmentIds": [attachment["id"]] * 17},
        )
        self.assertEqual(status, 400, too_many)
        self.assertEqual(too_many["error"]["code"], "INVALID_ATTACHMENT")
        status, blank = self.api(
            "POST", f"/api/sessions/{sid}/messages", {"text": "看图", "attachmentIds": ["  "]}
        )
        self.assertEqual(status, 400, blank)
        self.assertEqual(blank["error"]["code"], "INVALID_ATTACHMENT")

        other = self.create_session({"title": "其他会话"})
        status, foreign = self.api(
            "POST",
            f"/api/sessions/{other['id']}/messages",
            {"text": "看图", "attachmentIds": [attachment["id"]]},
        )
        self.assertEqual(status, 404, foreign)
        self.assertEqual(foreign["error"]["code"], "ATTACHMENT_NOT_FOUND")

        status, accepted = self.api(
            "POST",
            f"/api/sessions/{sid}/messages",
            {"text": "看看这张图", "attachmentIds": [attachment["id"]]},
        )
        self.assertEqual(status, 202, accepted)
        dispatch = self.stub.wait_dispatch(accepted["runId"])
        step = dispatch["body"]["step"]
        self.assertEqual(
            step.get("attachments"),
            [
                {
                    "name": "shot.png",
                    "mimeType": "image/png",
                    "path": attachment["path"],
                }
            ],
        )
        self.assertEqual(Path(attachment["path"]).read_bytes(), image)
        run = {
            "session_id": sid,
            "run_id": accepted["runId"],
            "attempt_id": accepted["attemptId"],
            "step_run_id": step["stepRunId"],
            "step": step,
        }
        self.complete_run(run, "图片已收到", prefix="cb-attach-msg")

    def test_input_validation_and_callbacks(self) -> None:
        initial = self.settings_payload()
        status, payload = self.api("PUT", "/api/settings", {"runtime": initial["runtime"]})
        self.assertEqual(status, 400, payload)
        self.assertEqual(payload["error"]["code"], "INVALID_SETTINGS")

        updated = json.loads(json.dumps(initial))
        updated["runtime"]["budgetSeconds"] = 120
        updated["ui"]["width"] = 700
        updated["ui"]["quickHeight"] = 640
        updated["ui"]["scale"] = 1.25
        status, payload = self.api("PUT", "/api/settings", updated)
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload["settings"]["runtime"]["budgetSeconds"], 120)
        self.assertEqual(self.settings_payload()["ui"]["width"], 700)
        self.assertEqual(self.settings_payload()["ui"]["quickHeight"], 640)
        self.assertEqual(self.settings_payload()["ui"]["scale"], 1.25)

        for mutate in [
            lambda s: s["runtime"].__setitem__("engine", " "),
            lambda s: s["runtime"].__setitem__("heartbeatIntervalSeconds", 3),
            lambda s: s["runtime"].__setitem__("leaseSeconds", 1),
            lambda s: s["policy"].__setitem__("allowedTools", ["no_such_tool"]),
            lambda s: s["policy"].__setitem__("autoApproveTools", ["write_note"]),
            lambda s: s["ui"].__setitem__("width", 100),
            lambda s: s["ui"].__setitem__("quickHeight", 100),
            lambda s: s["ui"].__setitem__("quickHeight", 2000),
            lambda s: s["ui"].__setitem__("scale", 2.0),
        ]:
            candidate = json.loads(json.dumps(updated))
            mutate(candidate)
            status, payload = self.api("PUT", "/api/settings", candidate)
            self.assertEqual(status, 400, payload)
            self.assertEqual(payload["error"]["code"], "INVALID_SETTINGS")

    def test_callback_idempotency_auth_and_version(self) -> None:
        run = self.create_run()
        turn = self.base_event(run, "turn", "cb-turn-1")
        turn["text"] = "流式片段"
        status, payload = self.callback(turn, token=None)
        self.assertEqual(status, 401, payload)
        status, payload = self.callback(turn, token="wrong")
        self.assertEqual(status, 401, payload)
        status, payload = self.callback(turn)
        self.assertEqual(status, 200, payload)
        self.assertTrue(payload.get("ack"))
        self.assertEqual(self.run_view(run["run_id"])["provisionalText"], "流式片段")

        # 同 callbackId 同体重放 → 返回原回执，不重复追加文本
        status, replay = self.callback(turn)
        self.assertEqual(status, 200, replay)
        self.assertEqual(replay, payload)
        self.assertEqual(self.run_view(run["run_id"])["provisionalText"], "流式片段")
        # 同 callbackId 异体 → 409
        changed = dict(turn)
        changed["text"] = "不同的文本"
        status, conflict = self.callback(changed)
        self.assertEqual(status, 409, conflict)
        self.assertEqual(conflict["error"]["code"], "IDEMPOTENCY_CONFLICT")

        bad_version = self.base_event(run, "turn", "cb-turn-v")
        bad_version["protocolVersion"] = 99
        status, payload = self.callback(bad_version)
        self.assertEqual(status, 422, payload)
        self.assertEqual(payload["error"]["code"], "UNSUPPORTED_VERSION")

        stale = self.base_event(run, "turn", "cb-turn-stale")
        stale["attemptId"] = "att_wrong"
        status, payload = self.callback(stale)
        self.assertEqual(status, 409, payload)
        self.assertEqual(payload["error"]["code"], "STALE_ATTEMPT")

        status, payload = self.callback({"protocolVersion": 2})
        self.assertEqual(status, 400, payload)
        self.assertEqual(payload["error"]["code"], "INVALID_PAYLOAD")

    def test_step_completed_contract_and_error_preservation(self) -> None:
        # schema mismatch → 200 fail 回执 + OUTPUT_SCHEMA_MISMATCH 保留到终态
        run = self.create_run()
        bad = self.base_event(run, "step_completed", "cb-bad-schema")
        bad.update({"status": "submitted", "output": {"unexpected": 1}})
        status, receipt = self.callback(bad)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "fail")
        self.assertEqual(receipt["error"]["code"], "OUTPUT_SCHEMA_MISMATCH")
        mid = self.run_view(run["run_id"])
        self.assertEqual(mid["error"]["code"], "OUTPUT_SCHEMA_MISMATCH")
        self.assertEqual(mid["status"], "running")
        settled = self.base_event(run, "settled", "cb-bad-settled")
        settled.update(
            {"runtimeStatus": "failed", "error": {"code": "STEP_FAILED", "message": "平台裁决该步骤失败"}}
        )
        status, receipt = self.callback(settled)
        self.assertEqual(status, 200, receipt)
        final = self.run_view(run["run_id"])
        self.assertEqual(final["status"], "failed")
        self.assertEqual(final["error"]["code"], "OUTPUT_SCHEMA_MISMATCH")
        self.assertIn("OUTPUT_SCHEMA_MISMATCH", self.session_view(run["session_id"])["messages"][-1]["text"])

        # submitted 但无 output → OUTPUT_MISSING
        run = self.create_run()
        missing = self.base_event(run, "step_completed", "cb-missing-output")
        missing["status"] = "submitted"
        status, receipt = self.callback(missing)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "fail")
        self.assertEqual(receipt["error"]["code"], "OUTPUT_MISSING")
        self.assertEqual(self.run_view(run["run_id"])["error"]["code"], "OUTPUT_MISSING")

        # missing_output 状态 → 平台裁决 fail + MISSING_OUTPUT 保留
        run = self.create_run()
        no_output = self.base_event(run, "step_completed", "cb-no-output")
        no_output["status"] = "missing_output"
        status, receipt = self.callback(no_output)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "fail")
        self.assertEqual(receipt["error"]["code"], "MISSING_OUTPUT")
        settled = self.base_event(run, "settled", "cb-no-output-settled")
        settled.update(
            {"runtimeStatus": "failed", "error": {"code": "STEP_FAILED", "message": "平台裁决该步骤失败"}}
        )
        self.callback(settled)
        self.assertEqual(self.run_view(run["run_id"])["error"]["code"], "MISSING_OUTPUT")

        # completed 但平台没有已校验输出 → failed MISSING_OUTPUT
        run = self.create_run()
        settled = self.base_event(run, "settled", "cb-completed-no-output")
        settled["runtimeStatus"] = "completed"
        status, receipt = self.callback(settled)
        self.assertEqual(status, 200, receipt)
        final = self.run_view(run["run_id"])
        self.assertEqual(final["status"], "failed")
        self.assertEqual(final["error"]["code"], "MISSING_OUTPUT")

        # 终态 run 再收到不同 callbackId 的 settled → 幂等 ack，不覆盖状态
        again = self.base_event(run, "settled", "cb-completed-again")
        again["runtimeStatus"] = "completed"
        status, receipt = self.callback(again)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(self.run_view(run["run_id"])["status"], "failed")

    def test_tools_permissions_time_and_notes(self) -> None:
        run = self.create_run()
        self.assertEqual(
            [tool["name"] for tool in run["step"]["tools"]],
            ["get_time", "list_notes"],
        )

        def tool_call(name: str, args: dict, callback_id: str) -> dict:
            event = self.base_event(run, "tool_call", callback_id)
            event.update({"toolName": name, "args": args})
            status, payload = self.callback(event)
            self.assertEqual(status, 200, payload)
            self.assertEqual(payload["kind"], "tool_result")
            return payload

        payload = tool_call("get_time", {"timezone": "UTC"}, "cb-time-utc")
        self.assertTrue(payload["result"]["ok"])
        self.assertEqual(payload["result"]["timezone"], "UTC")
        self.assertIn("+00:00", payload["result"]["iso"])
        payload = tool_call("get_time", {"timezone": "Asia/Shanghai"}, "cb-time-sh")
        self.assertIn("+08:00", payload["result"]["iso"])
        payload = tool_call("get_time", {"timezone": "Mars/Olympus"}, "cb-time-bad")
        self.assertEqual(payload["error"]["code"], "UNSUPPORTED_TIMEZONE")
        payload = tool_call("get_time", {"timezone": "UTC", "extra": True}, "cb-time-extra")
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")

        payload = tool_call("get_time", {"runId": "forged"}, "cb-forbidden")
        self.assertEqual(payload["error"]["code"], "TOOL_ARGS_FORBIDDEN")
        payload = tool_call("write_note", {"title": "t", "body": "b"}, "cb-not-declared")
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_DECLARED")
        payload = tool_call("unknown_tool", {}, "cb-undeclared")
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_DECLARED")

        # 先允许 write_note 创建 run（进入 step.tools），再撤销允许 → TOOL_NOT_ALLOWED
        settings = self.settings_payload()
        settings["policy"]["allowedTools"] = ["get_time", "list_notes", "write_note"]
        settings["policy"]["autoApproveTools"] = []
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        run2 = self.create_run()
        settings["policy"]["allowedTools"] = ["get_time", "list_notes"]
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        event = self.base_event(run2, "tool_call", "cb-not-allowed")
        event.update({"toolName": "write_note", "args": {"title": "t", "body": "b"}})
        status, payload = self.callback(event)
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_ALLOWED")

        # 恢复允许但未自动批准：需要授权
        settings["policy"]["allowedTools"] = ["get_time", "list_notes", "write_note"]
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        event = self.base_event(run2, "tool_call", "cb-approval")
        event.update({"toolName": "write_note", "args": {"title": "t", "body": "b"}})
        status, payload = self.callback(event)
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

        settings["policy"]["autoApproveTools"] = ["write_note"]
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        run3 = self.create_run()
        event = self.base_event(run3, "tool_call", "cb-write-note")
        event.update(
            {
                "toolName": "write_note",
                "args": {"title": "端到端笔记", "body": "这是测试正文"},
            }
        )
        status, payload = self.callback(event)
        self.assertEqual(status, 200, payload)
        self.assertTrue(payload["result"]["ok"], payload)
        note_id = payload["result"]["noteId"]
        note_file = self.data_dir / "notes" / f"{note_id}.md"
        self.assertTrue(note_file.exists(), note_file)
        content = note_file.read_text(encoding="utf-8")
        self.assertIn("# 端到端笔记", content)
        self.assertIn("这是测试正文", content)

        event = self.base_event(run3, "tool_call", "cb-list-notes")
        event.update({"toolName": "list_notes", "args": {}})
        status, payload = self.callback(event)
        self.assertEqual(status, 200, payload)
        self.assertIn(f"{note_id}.md", payload["result"]["notes"])

        event = self.base_event(run3, "tool_call", "cb-list-notes-extra")
        event.update({"toolName": "list_notes", "args": {"x": 1}})
        status, payload = self.callback(event)
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")

    def test_heartbeat_cancel_and_lease_reaper(self) -> None:
        run = self.create_run()
        heartbeat = self.base_event(run, "heartbeat", "cb-hb-1")
        status, payload = self.callback(heartbeat)
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload["command"], "continue")
        lease_until = datetime.fromisoformat(payload["leaseUntil"].replace("Z", "+00:00"))
        self.assertGreater(lease_until, datetime.now(timezone.utc))

        status, payload = self.api("POST", f"/api/runs/{run['run_id']}/cancel")
        self.assertEqual(status, 200, payload)
        self.assertTrue(payload["sidecarNotified"])
        self.stub.wait_cancel(run["run_id"])
        self.assertTrue(self.run_view(run["run_id"])["cancelRequested"])

        heartbeat2 = self.base_event(run, "heartbeat", "cb-hb-2")
        status, payload = self.callback(heartbeat2)
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload["command"], "stop")

        settled = self.base_event(run, "settled", "cb-cancel-settled")
        settled["runtimeStatus"] = "cancelled"
        status, payload = self.callback(settled)
        self.assertEqual(status, 200, payload)
        final = self.run_view(run["run_id"])
        self.assertEqual(final["status"], "cancelled")
        self.assertEqual(self.session_view(run["session_id"])["messages"][-1]["text"], "（已取消）")
        status, payload = self.api("POST", f"/api/runs/{run['run_id']}/cancel")
        self.assertEqual(payload["status"], "already_terminal")

        # 租约过期自动重试：未达恢复上限时换新 attempt/stepRunId 重派
        run = self.create_run(text="请执行租约测试")
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            past = (datetime.now(timezone.utc) - timedelta(seconds=30)).isoformat().replace("+00:00", "Z")
            db.execute(
                "UPDATE runs SET lease_until = ?, resume_count = 2 WHERE run_id = ?",
                (past, run["run_id"]),
            )
            db.commit()
        finally:
            db.close()
        dispatches = self.stub.wait_dispatches(run["run_id"], 2, timeout=8)
        retry_body = dispatches[1]["body"]
        self.assertEqual(retry_body["runId"], run["run_id"])
        self.assertNotEqual(retry_body["attemptId"], run["attempt_id"])
        self.assertNotEqual(retry_body["step"]["stepRunId"], run["step_run_id"])
        retried = self.wait_run(
            run["run_id"],
            lambda r: r["status"] == "running" and r["attemptId"] == retry_body["attemptId"],
            timeout=6,
        )
        self.assertIsNone(retried["error"])
        # 恢复次数达到上限后再次租约过期 -> LEASE_EXPIRED
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            past = (datetime.now(timezone.utc) - timedelta(seconds=30)).isoformat().replace("+00:00", "Z")
            db.execute("UPDATE runs SET lease_until = ? WHERE run_id = ?", (past, run["run_id"]))
            db.commit()
        finally:
            db.close()
        final = self.wait_run(run["run_id"], lambda r: r["status"] == "failed", timeout=8)
        self.assertEqual(final["error"]["code"], "LEASE_EXPIRED")
        assistant = self.session_view(run["session_id"])["messages"][-1]
        self.assertEqual(assistant["role"], "assistant")
        self.assertIn("LEASE_EXPIRED", assistant["text"])

    def test_dispatch_retry_idempotency_and_cancel_during_dispatch(self) -> None:
        # 503 两次后成功：同一 attemptId + 完全相同请求体有界重试，sidecar 可幂等受理
        self.stub.set_reject_runs(2, 503)
        session = self.create_session({"title": "派发重试"})
        status, accepted = self.api(
            "POST", f"/api/sessions/{session['id']}/messages", {"text": "请重试派发"}
        )
        self.assertEqual(status, 202, accepted)
        run_id = accepted["runId"]
        dispatches = self.stub.wait_dispatches(run_id, 3, timeout=8)
        self.assertEqual(
            {item["body"]["attemptId"] for item in dispatches[:3]},
            {accepted["attemptId"]},
        )
        self.assertEqual(dispatches[0]["body"], dispatches[1]["body"])
        self.assertEqual(dispatches[1]["body"], dispatches[2]["body"])
        self.assertTrue(all(item["body"]["runId"] == run_id for item in dispatches[:3]))
        running = self.wait_run(run_id, lambda r: r["status"] == "running", timeout=6)
        self.assertEqual(running["attemptId"], accepted["attemptId"])
        body = dispatches[2]["body"]
        run = {
            "session_id": session["id"],
            "run_id": run_id,
            "attempt_id": body["attemptId"],
            "step_run_id": body["step"]["stepRunId"],
            "step": body["step"],
            "request": body,
        }
        self.complete_run(run, text="重试后完成", prefix="cb-dispatch-retry")
        final = self.run_view(run_id)
        self.assertEqual(final["status"], "completed")
        self.assertEqual(final["output"]["text"], "重试后完成")

        # 派发请求仍在途时取消：受理后补发取消通知并本地收敛为 cancelled
        self.stub.set_accept_delay(0.6)
        session2 = self.create_session({"title": "取消耗时派发"})
        status, accepted2 = self.api(
            "POST", f"/api/sessions/{session2['id']}/messages", {"text": "取消派发竞态"}
        )
        self.assertEqual(status, 202, accepted2)
        run_id2 = accepted2["runId"]
        self.stub.wait_dispatch(run_id2, timeout=3)
        status, cancel_resp = self.api("POST", f"/api/runs/{run_id2}/cancel")
        self.assertEqual(status, 200, cancel_resp)
        final2 = self.wait_run(run_id2, lambda r: r["status"] == "cancelled", timeout=6)
        self.assertTrue(final2["cancelRequested"])
        self.assertGreaterEqual(self.stub.cancelled.count(run_id2), 2)
        messages = self.session_view(session2["id"])["messages"]
        self.assertEqual(messages[-1]["role"], "assistant")
        self.assertEqual(messages[-1]["text"], "（已取消）")
        self.stub.set_accept_delay(0.0)
        status, next_accepted = self.api(
            "POST", f"/api/sessions/{session2['id']}/messages", {"text": "取消后继续"}
        )
        self.assertEqual(status, 202, next_accepted)

    def test_session_history_unavailable_degrades_and_caps(self) -> None:
        session = self.create_session({"title": "历史缺失降级"})
        sid = session["id"]

        # 第一轮记录旧 agentSessionId 绑定；第二轮派发应携带该绑定
        first = self.create_run(session_id=sid, text="建立会话绑定")
        turn = self.base_event(first, "turn", "cb-history-turn-1")
        turn.update({"text": "ok", "agentSessionId": "agent-session-stale"})
        status, payload = self.callback(turn)
        self.assertEqual(status, 200, payload)
        self.complete_run(first, text="第一轮完成", prefix="cb-history-first")
        self.assertEqual(self.run_view(first["run_id"])["status"], "completed")

        second = self.create_run(session_id=sid, text="继续旧会话")
        self.assertEqual(
            second["request"]["runtime"].get("agentSessionId"),
            "agent-session-stale",
        )
        missing = self.base_event(second, "settled", "cb-history-missing")
        missing.update(
            {
                "runtimeStatus": "failed",
                "error": {
                    "code": "SESSION_HISTORY_UNAVAILABLE",
                    "message": "会话历史缺失或与 agentSessionId 不匹配: agent-session-stale",
                },
            }
        )
        status, payload = self.callback(missing)
        self.assertEqual(status, 200, payload)
        dispatches = self.stub.wait_dispatches(second["run_id"], 2, timeout=6)
        retry_body = dispatches[1]["body"]
        self.assertEqual(retry_body["runId"], second["run_id"])
        self.assertNotEqual(retry_body["attemptId"], second["attempt_id"])
        self.assertNotEqual(retry_body["step"]["stepRunId"], second["step_run_id"])
        self.assertIsNone(retry_body["runtime"].get("agentSessionId"))
        retried = self.wait_run(
            second["run_id"],
            lambda r: r["status"] == "running" and r["attemptId"] == retry_body["attemptId"],
            timeout=6,
        )
        self.assertIsNone(retried["error"])
        retry_ctx = {
            "session_id": sid,
            "run_id": second["run_id"],
            "attempt_id": retry_body["attemptId"],
            "step_run_id": retry_body["step"]["stepRunId"],
            "step": retry_body["step"],
            "request": retry_body,
        }
        self.complete_run(retry_ctx, text="无历史重试完成", prefix="cb-history-retry")
        final_second = self.run_view(second["run_id"])
        self.assertEqual(final_second["status"], "completed")
        self.assertEqual(final_second["output"]["text"], "无历史重试完成")
        messages = self.session_view(sid)["messages"]
        self.assertEqual([m["role"] for m in messages], ["user", "assistant", "user", "assistant"])
        self.assertEqual(messages[-1]["text"], "无历史重试完成")
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            row = db.execute(
                "SELECT resume_count FROM runs WHERE run_id = ?", (second["run_id"],)
            ).fetchone()
            self.assertEqual(row[0], 1)
        finally:
            db.close()

        # 重新注入失效绑定并耗尽恢复上限：不再重派，直接失败但旧绑定仍被清除
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE runs SET agent_session_id = ? WHERE run_id = ?",
                ("agent-session-stale-cap", second["run_id"]),
            )
            db.commit()
        finally:
            db.close()
        third = self.create_run(session_id=sid, text="旧绑定再次失效")
        self.assertEqual(
            third["request"]["runtime"].get("agentSessionId"),
            "agent-session-stale-cap",
        )
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE runs SET resume_count = 3 WHERE run_id = ?",
                (third["run_id"],),
            )
            db.commit()
        finally:
            db.close()
        missing_cap = self.base_event(third, "settled", "cb-history-cap")
        missing_cap.update(
            {
                "runtimeStatus": "failed",
                "error": {
                    "code": "SESSION_HISTORY_UNAVAILABLE",
                    "message": "会话历史缺失或与 agentSessionId 不匹配: agent-session-stale-cap",
                },
            }
        )
        status, payload = self.callback(missing_cap)
        self.assertEqual(status, 200, payload)
        final_third = self.wait_run(
            third["run_id"], lambda r: r["status"] == "failed", timeout=4
        )
        self.assertEqual(final_third["error"]["code"], "SESSION_HISTORY_UNAVAILABLE")
        assistant = self.session_view(sid)["messages"][-1]
        self.assertEqual(assistant["role"], "assistant")
        self.assertIn("SESSION_HISTORY_UNAVAILABLE", assistant["text"])
        with self.stub.lock:
            third_dispatches = [
                req
                for req in self.stub.requests
                if req["path"] == "/v1/runs"
                and req["body"].get("runId") == third["run_id"]
            ]
        self.assertEqual(len(third_dispatches), 1)
        fourth = self.create_run(session_id=sid, text="重建上下文")
        self.assertIsNone(fourth["request"]["runtime"].get("agentSessionId"))

    def test_session_busy_race_and_unreachable_sidecar(self) -> None:
        run = self.create_run()
        sid = run["session_id"]

        # 并发发消息：恰有一个额外请求成功，另一个 SESSION_BUSY（run 仍活动）
        results: list[tuple[int, dict]] = []
        lock = threading.Lock()

        def post() -> None:
            outcome = self.api("POST", f"/api/sessions/{sid}/messages", {"text": "并发消息"})
            with lock:
                results.append(outcome)

        threads = [threading.Thread(target=post) for _ in range(4)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        # 原先 run 活动，四个并发都必须被拒
        self.assertTrue(all(status == 409 for status, _ in results), results)
        self.assertTrue(all(p["error"]["code"] == "SESSION_BUSY" for _, p in results), results)

        # 先结束原 run，再并发创建新 run：只允许一个成功
        settled = self.base_event(run, "settled", "cb-race-settled")
        settled["runtimeStatus"] = "cancelled"
        self.callback(settled)
        results.clear()
        barrier = threading.Barrier(4)

        def post_race() -> None:
            barrier.wait()
            outcome = self.api("POST", f"/api/sessions/{sid}/messages", {"text": "并发新 run"})
            with lock:
                results.append(outcome)

        threads = [threading.Thread(target=post_race) for _ in range(4)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        statuses = sorted(status for status, _ in results)
        self.assertEqual(statuses, [202, 409, 409, 409], results)
        active = self.api("GET", "/api/sessions")[1]["sessions"][0]
        self.assertTrue(active["active"])

        # sidecar 不可达：新的 platformd 实例指向关闭端口
        self.stop_platformd()
        self.port = free_port()
        unreachable = free_port()
        self.write_config(sidecar_url=f"http://127.0.0.1:{unreachable}")
        self.proc = self.start_platformd()
        status, created = self.api("POST", "/api/sessions", {"title": "不可达"})
        self.assertEqual(status, 201)
        sid = created["session"]["id"]
        status, accepted = self.api("POST", f"/api/sessions/{sid}/messages", {"text": "触发不可达"})
        self.assertEqual(status, 202, accepted)
        final = self.wait_run(accepted["runId"], lambda r: r["status"] == "failed", timeout=8)
        self.assertEqual(final["error"]["code"], "SIDECAR_UNREACHABLE")
        self.assertEqual(final["error"]["details"]["attempts"], 4)
        self.assertTrue(final["error"]["details"]["exhausted"])
        deadline = time.monotonic() + 3
        messages = self.session_view(sid)["messages"]
        while len(messages) < 2 and time.monotonic() < deadline:
            time.sleep(0.05)
            messages = self.session_view(sid)["messages"]
        self.assertEqual(len(messages), 2)
        self.assertEqual(messages[-1]["role"], "assistant")
        self.assertIn("SIDECAR_UNREACHABLE", messages[-1]["text"])

    def test_startup_reconciliation_and_sigterm(self) -> None:
        run = self.create_run()
        self.assertEqual(self.run_view(run["run_id"])["status"], "running")
        # SIGTERM 优雅退出
        self.proc.send_signal(signal.SIGTERM)
        self.assertEqual(self.proc.wait(timeout=5), 0)
        # 重启同一数据目录 → 遗留活动 run 被标记 RUN_INTERRUPTED，并通知 sidecar 取消
        self.proc = self.start_platformd()
        final = self.run_view(run["run_id"])
        self.assertEqual(final["status"], "failed")
        self.assertEqual(final["error"]["code"], "RUN_INTERRUPTED")
        self.stub.wait_cancel(run["run_id"], timeout=5)
        messages = self.session_view(run["session_id"])["messages"]
        self.assertEqual(messages[-1]["role"], "assistant")
        self.assertIn("RUN_INTERRUPTED", messages[-1]["text"])
        # 会话重新可用
        status, accepted = self.api(
            "POST", f"/api/sessions/{run['session_id']}/messages", {"text": "重启后继续"}
        )
        self.assertEqual(status, 202, accepted)


    def test_bots_groups_skills_and_prompt_injection(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS)
        status, bots = self.api("GET", "/api/bots")
        self.assertEqual(status, 200, bots)
        self.assertTrue(any(b["id"] == "pi" and b["builtin"] for b in bots["bots"]))

        skill_content = "---\nname: code-helper\ndescription: 编码助手技能\n---\n# 步骤\n按步骤执行检查。"
        status, created_skill = self.api(
            "POST",
            "/api/skills",
            {"name": "code-helper", "description": "编码助手技能", "content": skill_content},
        )
        self.assertEqual(status, 201, created_skill)
        status, dup = self.api(
            "POST",
            "/api/skills",
            {"name": "code-helper", "description": "重复", "content": "# dup"},
        )
        self.assertEqual(status, 409, dup)
        self.assertEqual(dup["error"]["code"], "SKILL_NAME_EXISTS")
        status, imported = self.api(
            "POST",
            "/api/skills/import",
            {"content": "---\nname: imported-skill\ndescription: 导入技能\n---\n# Imported\n内容"},
        )
        self.assertEqual(status, 201, imported)
        self.assertEqual(imported["skill"]["name"], "imported-skill")

        status, created_bot = self.api(
            "POST",
            "/api/bots",
            {
                "name": "测试 Bot",
                "description": "用于验证能力",
                "systemPrompt": "你是测试专用 Bot，回答必须简洁。",
                "engine": "custom-engine",
                "modelId": "custom-model",
                "skills": ["code-helper"],
                "permissionOverrides": {"run_command": "never"},
                "quickPrompts": ["帮我检查代码"],
            },
        )
        self.assertEqual(status, 201, created_bot)
        bot = created_bot["bot"]
        self.assertEqual(bot["name"], "测试 Bot")
        status, blank_engine = self.api(
            "POST",
            "/api/bots",
            {"name": "空白引擎 Bot", "engine": "   "},
        )
        self.assertEqual(status, 201, blank_engine)
        self.assertIsNone(blank_engine["bot"]["engine"])
        status, updated_bot = self.api(
            "PATCH", f"/api/bots/{bot['id']}", {"description": "更新后的描述"}
        )
        self.assertEqual(status, 200, updated_bot)
        self.assertEqual(updated_bot["bot"]["description"], "更新后的描述")

        status, created_group = self.api(
            "POST",
            "/api/groups",
            {
                "name": "测试群",
                "coordinatorBotId": bot["id"],
                "memberIds": ["pi", bot["id"]],
                "announcement": "群公告测试：先计划再执行。",
            },
        )
        self.assertEqual(status, 201, created_group)
        group = created_group["group"]

        session = self.create_session({"title": "Bot 会话", "botId": bot["id"]})
        self.assertEqual(session["botId"], bot["id"])
        run = self.create_run(session["id"], "请介绍自己")
        request = run["request"]
        self.assertEqual(request["runtime"]["engine"], "custom-engine")
        self.assertEqual(request["runtime"]["modelId"], "custom-model")
        instruction = request["step"]["instruction"]
        self.assertIn("你是测试专用 Bot", instruction)
        self.assertIn("code-helper", instruction)
        self.assertIn("按步骤执行检查", instruction)
        self.assertIn("请介绍自己", instruction)
        self.assertIn("工作目录", instruction)
        tool_names = [tool["name"] for tool in request["step"]["tools"]]
        self.assertIn("read_file", tool_names)
        self.assertIn("memory_search", tool_names)
        self.assertNotIn("run_command", tool_names)

        group_session = self.create_session({"title": "群会话", "groupId": group["id"]})
        self.assertEqual(group_session["kind"], "group")
        group_run = self.create_run(group_session["id"], "群内测试")
        group_instruction = group_run["request"]["step"]["instruction"]
        self.assertIn("群公告测试：先计划再执行。", group_instruction)
        self.assertIn("测试 Bot", group_instruction)
        self.assertIn("Bot", group_instruction)
        self.assertEqual(group_run["request"]["runtime"]["engine"], "custom-engine")

        status, patched = self.api(
            "PATCH",
            f"/api/sessions/{session['id']}",
            {"workdir": "custom-work"},
        )
        self.assertEqual(status, 200, patched)
        self.assertTrue(patched["session"]["workdir"].endswith("custom-work"))
        self.assertTrue((self.data_dir / "custom-work").is_dir())

        status, missing = self.api(
            "POST", "/api/sessions", {"title": "无效群", "groupId": "grp_missing"}
        )
        self.assertEqual(status, 404, missing)
        self.assertEqual(missing["error"]["code"], "GROUP_NOT_FOUND")

        status, deleted_skill = self.api(
            "DELETE", f"/api/skills/{created_skill['skill']['id']}"
        )
        self.assertEqual(status, 200, deleted_skill)
        status, deleted_bot = self.api("DELETE", f"/api/bots/{bot['id']}")
        self.assertEqual(status, 200, deleted_bot)
        status, builtin_delete = self.api("DELETE", "/api/bots/pi")
        self.assertEqual(status, 400, builtin_delete)

    def test_capability_tools_memory_knowledge_skills_routines(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "knowledge_create",
                "knowledge_update",
                "knowledge_delete",
                "memory_add",
                "memory_update",
                "memory_remove",
                "skill_propose",
                "routine_propose",
                "personal_todo",
                "todo_update",
            ],
        )
        status, created_skill = self.api(
            "POST",
            "/api/skills",
            {
                "name": "tool-skill",
                "description": "工具测试技能",
                "content": "---\nname: tool-skill\ndescription: 工具测试技能\n---\n# Tool Skill\n做测试。",
            },
        )
        self.assertEqual(status, 201, created_skill)
        session = self.create_session({"title": "能力工具测试"})
        run = self.create_run(session["id"], "执行能力工具测试")

        payload = self.tool_call(
            run,
            "memory_add",
            {
                "text": "用户喜欢深色主题",
                "category": "about_you",
                "why": "用户明确说明",
                "how": "界面默认深色",
            },
            "cb-mem-add",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        memory_id = payload["result"]["memory"]["id"]

        payload = self.tool_call(
            run, "memory_search", {"query": "深色"}, "cb-mem-search"
        )
        self.assertTrue(
            any(m["id"] == memory_id for m in payload["result"]["memories"]), payload
        )
        payload = self.tool_call(
            run,
            "memory_update",
            {"id": memory_id, "text": "用户偏爱深色主题"},
            "cb-mem-update",
        )
        self.assertEqual(payload["result"]["memory"]["text"], "用户偏爱深色主题")
        payload = self.tool_call(run, "memory_get", {"id": memory_id}, "cb-mem-get")
        self.assertEqual(payload["result"]["memory"]["id"], memory_id)
        payload = self.tool_call(run, "memory_remove", {"id": memory_id}, "cb-mem-del")
        self.assertTrue(payload["result"]["ok"])
        payload = self.tool_call(
            run, "memory_get", {"id": memory_id}, "cb-mem-get-gone"
        )
        self.assertEqual(payload["error"]["code"], "MEMORY_NOT_FOUND")
        payload = self.tool_call(
            run,
            "memory_add",
            {"text": "x", "category": "invalid"},
            "cb-mem-bad",
        )
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")

        payload = self.tool_call(
            run,
            "knowledge_create",
            {
                "title": "产品文档",
                "content": "Bot Launcher 支持记忆与知识库。",
                "tags": "doc,memory",
            },
            "cb-know-create",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        knowledge_id = payload["result"]["item"]["id"]
        payload = self.tool_call(
            run, "knowledge_search", {"query": "记忆"}, "cb-know-search"
        )
        self.assertTrue(
            any(item["id"] == knowledge_id for item in payload["result"]["items"]),
            payload,
        )
        payload = self.tool_call(
            run, "knowledge_read", {"id": knowledge_id}, "cb-know-read"
        )
        self.assertIn("记忆与知识库", payload["result"]["item"]["content"])
        payload = self.tool_call(
            run,
            "knowledge_update",
            {"id": knowledge_id, "title": "产品文档 v2"},
            "cb-know-update",
        )
        self.assertEqual(payload["result"]["item"]["title"], "产品文档 v2")
        payload = self.tool_call(
            run, "knowledge_delete", {"id": knowledge_id}, "cb-know-delete"
        )
        self.assertTrue(payload["result"]["ok"])
        payload = self.tool_call(
            run, "knowledge_read", {"id": knowledge_id}, "cb-know-gone"
        )
        self.assertEqual(payload["error"]["code"], "KNOWLEDGE_NOT_FOUND")

        payload = self.tool_call(run, "skill_list", {}, "cb-skill-list")
        self.assertTrue(
            any(item["name"] == "tool-skill" for item in payload["result"]["skills"]),
            payload,
        )
        payload = self.tool_call(
            run, "skill_read", {"name": "tool-skill"}, "cb-skill-read"
        )
        self.assertIn("做测试", payload["result"]["skill"]["content"])
        payload = self.tool_call(
            run,
            "skill_propose",
            {
                "name": "proposed-skill",
                "description": "待确认技能",
                "content": "---\nname: proposed-skill\ndescription: 待确认技能\n---\n# Proposed\n步骤",
            },
            "cb-skill-propose",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        proposal_id = payload["result"]["proposal"]["id"]
        status, proposals = self.api("GET", "/api/skill-proposals")
        self.assertEqual(status, 200, proposals)
        self.assertTrue(any(p["id"] == proposal_id for p in proposals["proposals"]))
        status, approved = self.api("POST", f"/api/skill-proposals/{proposal_id}/approve")
        self.assertEqual(status, 200, approved)
        status, skills = self.api("GET", "/api/skills")
        self.assertTrue(any(s["name"] == "proposed-skill" for s in skills["skills"]))

        payload = self.tool_call(
            run,
            "routine_propose",
            {
                "title": "每日总结",
                "prompt": "总结今天的工作",
                "schedule": "0 9 * * *",
            },
            "cb-routine-propose",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        routine = payload["result"]["routine"]
        self.assertFalse(routine["enabled"])
        self.assertIsNone(routine["nextRunAt"])
        payload = self.tool_call(
            run,
            "routine_query",
            {"id": routine["id"]},
            "cb-routine-query",
        )
        self.assertEqual(payload["result"]["routine"]["id"], routine["id"])
        payload = self.tool_call(
            run,
            "routine_propose",
            {"title": "坏任务", "prompt": "x", "schedule": "not a cron"},
            "cb-routine-bad",
        )
        self.assertEqual(payload["error"]["code"], "INVALID_ROUTINE")

        payload = self.tool_call(
            run,
            "personal_todo",
            {"title": "写周报", "due": "2026-12-20"},
            "cb-todo-add",
        )
        todo_id = payload["result"]["todo"]["id"]
        payload = self.tool_call(run, "todo_list", {}, "cb-todo-list")
        self.assertTrue(
            any(item["id"] == todo_id for item in payload["result"]["todos"]), payload
        )
        payload = self.tool_call(
            run,
            "todo_update",
            {"id": todo_id, "status": "done"},
            "cb-todo-update",
        )
        self.assertEqual(payload["result"]["todo"]["status"], "done")

    def test_workspace_file_command_and_web_tools(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["write_file", "edit_file", "trash_file", "run_command"],
        )
        workdir = str(Path(self.tmp.name) / "ws")
        session = self.create_session({"title": "工作区测试", "workdir": workdir})
        self.assertEqual(session["workdir"], workdir)
        run = self.create_run(session["id"], "工作区工具测试")

        payload = self.tool_call(
            run,
            "write_file",
            {"path": "notes/a.txt", "content": "hello world\nsecond line"},
            "cb-write-file",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run, "read_file", {"path": "notes/a.txt"}, "cb-read-file"
        )
        self.assertIn("hello world", payload["result"]["text"])
        payload = self.tool_call(
            run,
            "edit_file",
            {"path": "notes/a.txt", "old_text": "world", "new_text": "agent"},
            "cb-edit-file",
        )
        self.assertEqual(payload["result"]["replaced"], 1)
        payload = self.tool_call(
            run, "search_text", {"query": "agent"}, "cb-search-text"
        )
        self.assertTrue(
            any(m["path"].endswith("notes/a.txt") for m in payload["result"]["matches"]),
            payload,
        )
        payload = self.tool_call(
            run, "find_files", {"pattern": "*.txt"}, "cb-find-files"
        )
        self.assertIn("notes/a.txt", payload["result"]["matches"])
        payload = self.tool_call(run, "list_dir", {"path": "notes"}, "cb-list-dir")
        self.assertEqual(payload["result"]["entries"][0]["name"], "a.txt")
        payload = self.tool_call(
            run,
            "run_command",
            {"command": "printf 'cmd-ok' && pwd", "timeout_seconds": 10},
            "cb-run-command",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("cmd-ok", payload["result"]["stdout"])
        self.assertIn("ws", payload["result"]["stdout"])
        payload = self.tool_call(
            run, "read_file", {"path": "../escape"}, "cb-traversal"
        )
        self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")
        payload = self.tool_call(
            run,
            "web_fetch",
            {"url": "http://127.0.0.1:9300/healthz"},
            "cb-web-private",
        )
        self.assertEqual(payload["error"]["code"], "WEB_PRIVATE_BLOCKED")
        payload = self.tool_call(
            run, "trash_file", {"path": "notes/a.txt"}, "cb-trash"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertFalse((Path(workdir) / "notes" / "a.txt").exists())
        payload = self.tool_call(
            run, "read_file", {"path": "notes/a.txt"}, "cb-read-gone"
        )
        self.assertEqual(payload["error"]["code"], "FILE_NOT_FOUND")

        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        payload = self.tool_call(
            run,
            "write_file",
            {"path": "blocked.txt", "content": "x"},
            "cb-approval-required",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

    def test_file_boundaries_read_only_and_symlink(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["write_file", "edit_file", "trash_file", "office_create"],
        )
        workdir = Path(self.tmp.name) / "boundary-ws"
        session = self.create_session(
            {"title": "文件边界测试", "workdir": str(workdir)}
        )
        run = self.create_run(session["id"], "文件边界测试")
        ro_dir = Path(self.tmp.name) / "readonly-location"
        ro_dir.mkdir()
        ro_file = ro_dir / "readme.txt"
        ro_file.write_text("只读内容", encoding="utf-8")
        outside = Path(self.tmp.name) / "outside"
        outside.mkdir()
        outside_file = outside / "secret.txt"
        outside_file.write_text("OUTSIDE_SECRET", encoding="utf-8")

        status, added = self.api(
            "POST",
            f"/api/sessions/{session['id']}/work-locations",
            {"path": str(ro_dir), "label": "只读目录", "readOnly": True},
        )
        self.assertEqual(status, 201, added)
        self.assertEqual(len(added["locations"]), 1)
        self.assertTrue(added["locations"][0]["readOnly"])

        payload = self.tool_call(
            run, "read_file", {"path": str(ro_file)}, "cb-ro-read"
        )
        self.assertIn("只读内容", payload["result"]["text"], payload)
        for index, (name, args) in enumerate(
            [
                (
                    "write_file",
                    {"path": str(ro_dir / "new.txt"), "content": "blocked"},
                ),
                (
                    "edit_file",
                    {
                        "path": str(ro_file),
                        "old_text": "只读",
                        "new_text": "修改",
                    },
                ),
                ("trash_file", {"path": str(ro_file)}),
                (
                    "office_create",
                    {"path": str(ro_dir / "note.txt"), "content": "blocked"},
                ),
            ]
        ):
            payload = self.tool_call(
                run, name, args, f"cb-ro-write-{index}"
            )
            self.assertEqual(
                payload["error"]["code"], "PATH_READ_ONLY", payload
            )
        self.assertEqual(ro_file.read_text(encoding="utf-8"), "只读内容")
        self.assertFalse((ro_dir / "new.txt").exists())
        self.assertFalse((ro_dir / "note.txt").exists())

        payload = self.tool_call(
            run,
            "read_file",
            {"path": str(outside_file)},
            "cb-outside-read",
        )
        self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")
        payload = self.tool_call(
            run,
            "write_file",
            {
                "path": str(workdir / ".." / "outside" / "escape.txt"),
                "content": "blocked",
            },
            "cb-parent-traversal",
        )
        self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")
        self.assertFalse((outside / "escape.txt").exists())

        try:
            (workdir / "link-out").symlink_to(outside, target_is_directory=True)
            (workdir / "link-file").symlink_to(outside_file)
            (workdir / "link-ro").symlink_to(ro_dir, target_is_directory=True)
            inside_file = workdir / "inside.txt"
            inside_file.write_text("inside", encoding="utf-8")
            (workdir / "link-in").symlink_to(inside_file)
            (workdir / "broken").symlink_to(outside / "missing.txt")
        except (OSError, NotImplementedError) as error:
            self.skipTest(f"符号链接不可用: {error}")

        for index, (name, args, expected) in enumerate(
            [
                ("read_file", {"path": "link-out/secret.txt"}, "PATH_OUTSIDE_ROOT"),
                ("list_dir", {"path": "link-out"}, "PATH_OUTSIDE_ROOT"),
                (
                    "write_file",
                    {"path": "link-out/new.txt", "content": "blocked"},
                    "PATH_OUTSIDE_ROOT",
                ),
                (
                    "edit_file",
                    {
                        "path": "link-out/secret.txt",
                        "old_text": "OUTSIDE",
                        "new_text": "CHANGED",
                    },
                    "PATH_OUTSIDE_ROOT",
                ),
                ("read_file", {"path": "link-file"}, "PATH_OUTSIDE_ROOT"),
                (
                    "write_file",
                    {"path": "link-file", "content": "blocked"},
                    "PATH_OUTSIDE_ROOT",
                ),
                ("read_file", {"path": "broken"}, "PATH_RESOLUTION_FAILED"),
                (
                    "write_file",
                    {"path": "broken", "content": "blocked"},
                    "PATH_RESOLUTION_FAILED",
                ),
                (
                    "write_file",
                    {"path": "link-ro/blocked.txt", "content": "blocked"},
                    "PATH_READ_ONLY",
                ),
                (
                    "edit_file",
                    {
                        "path": "link-ro/readme.txt",
                        "old_text": "只读",
                        "new_text": "修改",
                    },
                    "PATH_READ_ONLY",
                ),
            ]
        ):
            payload = self.tool_call(
                run, name, args, f"cb-symlink-{index}"
            )
            self.assertEqual(payload["error"]["code"], expected, payload)
        self.assertFalse((outside / "new.txt").exists())
        self.assertEqual(outside_file.read_text(encoding="utf-8"), "OUTSIDE_SECRET")
        self.assertEqual(ro_file.read_text(encoding="utf-8"), "只读内容")
        self.assertFalse((ro_dir / "blocked.txt").exists())

        payload = self.tool_call(
            run, "read_file", {"path": "link-ro/readme.txt"}, "cb-link-ro-read"
        )
        self.assertIn("只读内容", payload["result"]["text"], payload)
        payload = self.tool_call(
            run, "read_file", {"path": "link-in"}, "cb-link-in-read"
        )
        self.assertEqual(payload["result"]["text"], "inside")
        payload = self.tool_call(
            run,
            "write_file",
            {"path": "link-in", "content": "updated"},
            "cb-link-in-write",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(
            (workdir / "inside.txt").read_text(encoding="utf-8"), "updated"
        )
        detail = self.session_view(session["id"])
        self.assertEqual(len(detail["workLocations"]), 1)
        self.assertEqual(detail["workLocations"][0]["label"], "只读目录")
        self.assertTrue(detail["workLocations"][0]["readOnly"])
        self.assertEqual(detail["session"]["workdir"], str(workdir))
        new_workdir = Path(self.tmp.name) / "boundary-ws-next"
        status, patched = self.api(
            "PATCH", f"/api/sessions/{session['id']}", {"workdir": str(new_workdir)}
        )
        self.assertEqual(status, 200, patched)
        self.assertEqual(patched["session"]["workdir"], str(new_workdir))
        self.assertTrue(new_workdir.is_dir())
        status, reset = self.api(
            "PATCH", f"/api/sessions/{session['id']}", {"workdir": ""}
        )
        self.assertEqual(status, 200, reset)
        self.assertTrue(reset["session"]["workdir"].endswith(session["id"]))

    def test_routines_api_and_scheduler(self) -> None:
        status, invalid = self.api(
            "POST",
            "/api/routines",
            {"title": "坏任务", "prompt": "x", "schedule": "bad cron"},
        )
        self.assertEqual(status, 400, invalid)
        self.assertEqual(invalid["error"]["code"], "INVALID_ROUTINE")
        status, missing_bot = self.api(
            "POST",
            "/api/routines",
            {
                "title": "x",
                "prompt": "x",
                "schedule": "*/5 * * * *",
                "botId": "bot_missing",
            },
        )
        self.assertEqual(status, 404, missing_bot)
        status, created = self.api(
            "POST",
            "/api/routines",
            {
                "title": "定时测试",
                "prompt": "定时任务内容",
                "schedule": "*/5 * * * *",
                "timezone": "local",
            },
        )
        self.assertEqual(status, 201, created)
        routine = created["routine"]
        self.assertTrue(routine["enabled"])
        self.assertIsNotNone(routine["nextRunAt"])
        rid = routine["id"]

        status, disabled = self.api("POST", f"/api/routines/{rid}/disable")
        self.assertEqual(status, 200, disabled)
        self.assertFalse(disabled["routine"]["enabled"])
        self.assertIsNone(disabled["routine"]["nextRunAt"])
        status, enabled = self.api("POST", f"/api/routines/{rid}/enable")
        self.assertEqual(status, 200, enabled)
        self.assertTrue(enabled["routine"]["enabled"])
        self.assertIsNotNone(enabled["routine"]["nextRunAt"])

        status, ran = self.api("POST", f"/api/routines/{rid}/run")
        self.assertEqual(status, 200, ran)
        session_id = ran["result"]["sessionId"]
        run_id = ran["result"]["runId"]
        dispatch = self.stub.wait_dispatch(run_id)
        request = dispatch["body"]
        self.assertIn("定时任务内容", request["step"]["instruction"])
        run_ctx = {
            "run_id": run_id,
            "attempt_id": request["attemptId"],
            "step_run_id": request["step"]["stepRunId"],
            "session_id": request["sessionId"],
        }
        settled = self.base_event(run_ctx, "settled", "cb-routine-manual-settle")
        settled["runtimeStatus"] = "cancelled"
        status, receipt = self.callback(settled)
        self.assertEqual(status, 200, receipt)
        status, runs = self.api("GET", f"/api/routines/{rid}/runs")
        self.assertEqual(status, 200, runs)
        self.assertTrue(any(r["runId"] == run_id for r in runs["runs"]), runs)

        # Scheduler: force next_run_at into the past and wait for the 2s tick.
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            past = (
                (datetime.now(timezone.utc) - timedelta(seconds=30))
                .isoformat()
                .replace("+00:00", "Z")
            )
            db.execute("UPDATE routines SET next_run_at = ? WHERE id = ?", (past, rid))
            db.commit()
        finally:
            db.close()

        def dispatch_count() -> int:
            return sum(
                1
                for req in self.stub.requests
                if req["path"] == "/v1/runs"
                and "定时任务内容" in req["body"]["step"]["instruction"]
            )

        deadline = time.monotonic() + 10
        while dispatch_count() < 2 and time.monotonic() < deadline:
            time.sleep(0.2)
        self.assertGreaterEqual(dispatch_count(), 2)
        status, routine_now = self.api("GET", f"/api/routines/{rid}")
        self.assertEqual(status, 200, routine_now)
        self.assertEqual(routine_now["routine"]["lastStatus"], "dispatched")
        self.assertIsNotNone(routine_now["routine"]["nextRunAt"])
        next_run = datetime.fromisoformat(
            routine_now["routine"]["nextRunAt"].replace("Z", "+00:00")
        )
        self.assertGreater(next_run, datetime.now(timezone.utc))
        self.assertTrue(session_id.startswith("sess_"))


    def test_mcp_stdio_server_integration(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS)
        self.set_mcp_permission("ask")
        server_script = str(ROOT / "e2e" / "mcp_test_server.py")
        status, created = self.api(
            "POST",
            "/api/mcp-servers",
            {"name": "test-mcp", "command": "python3", "args": [server_script]},
        )
        self.assertEqual(status, 201, created)
        server = created["server"]
        server_id = server["id"]

        status, listed = self.api("GET", "/api/mcp-servers")
        self.assertEqual(status, 200, listed)
        self.assertTrue(any(item["id"] == server_id for item in listed["servers"]))

        status, tools = self.api("GET", f"/api/mcp-servers/{server_id}/tools")
        self.assertEqual(status, 200, tools)
        self.assertEqual([tool["name"] for tool in tools["tools"]], ["echo", "mutate"])
        echo_full = f"mcp__{server_id}__echo"
        mutate_full = f"mcp__{server_id}__mutate"

        session = self.create_session({"title": "MCP 测试"})
        run = self.create_run(session["id"], "调用 MCP 工具")
        step_tool_names = [tool["name"] for tool in run["step"]["tools"]]
        self.assertIn(echo_full, step_tool_names)
        self.assertIn(mutate_full, step_tool_names)

        payload = self.tool_call(
            run, echo_full, {"text": "hello"}, "cb-mcp-echo"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("echo: hello", json.dumps(payload["result"], ensure_ascii=False))

        payload = self.tool_call(
            run, mutate_full, {"text": "x"}, "cb-mcp-mutate"
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

        status, updated = self.api(
            "PATCH", f"/api/mcp-servers/{server_id}", {"autoApprove": True}
        )
        self.assertEqual(status, 200, updated)
        payload = self.tool_call(
            run, mutate_full, {"text": "x"}, "cb-mcp-mutate2"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("mutated: x", json.dumps(payload["result"], ensure_ascii=False))

        status, updated = self.api(
            "PATCH", f"/api/mcp-servers/{server_id}", {"enabled": False}
        )
        self.assertEqual(status, 200, updated)
        payload = self.tool_call(
            run, echo_full, {"text": "hello"}, "cb-mcp-disabled"
        )
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_ALLOWED")

        status, deleted = self.api("DELETE", f"/api/mcp-servers/{server_id}")
        self.assertEqual(status, 200, deleted)

    def test_browser_automation_tools(self) -> None:
        page = """<!doctype html>
<html><head><meta charset="utf-8"><title>Browser Test</title></head>
<body><h1>Browser Automation</h1>
<input id="name" placeholder="name" />
<button id="go" onclick="document.getElementById('out').textContent = 'Hello ' + document.getElementById('name').value">Greet</button>
<div id="out">初始</div></body></html>""".encode("utf-8")
        second = b"<!doctype html><html><head><title>Second Page</title></head><body><p>second page body</p></body></html>"

        class PageHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_GET(self) -> None:  # noqa: N802
                body = second if self.path.startswith("/second") else page
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        page_server = ThreadingHTTPServer(("127.0.0.1", 0), PageHandler)
        page_thread = threading.Thread(target=page_server.serve_forever, daemon=True)
        page_thread.start()
        base_url = f"http://127.0.0.1:{page_server.server_address[1]}"
        try:
            self.set_policy(ALL_CAPABILITY_TOOLS, [])
            workdir = str(Path(self.tmp.name) / "browser-ws")
            session = self.create_session({"title": "浏览器测试", "workdir": workdir})
            run = self.create_run(session["id"], "浏览器自动化")

            payload = self.tool_call(
                run, "browser_open", {"url": base_url}, "cb-browser-denied"
            )
            self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

            self.set_policy(
                ALL_CAPABILITY_TOOLS,
                [
                    "browser_open",
                    "browser_navigate",
                    "browser_back",
                    "browser_click",
                    "browser_type",
                    "browser_screenshot",
                    "browser_close",
                ],
            )
            payload = self.tool_call(
                run, "browser_open", {"url": base_url}, "cb-browser-open"
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["title"], "Browser Test")

            payload = self.tool_call(run, "browser_snapshot", {}, "cb-browser-snap1")
            snapshot = payload["result"]
            self.assertTrue(snapshot["ok"], snapshot)
            self.assertIn("初始", snapshot["text"])
            elements = snapshot["elements"]
            input_ref = next(el["ref"] for el in elements if el["tag"] == "input")
            button_ref = next(el["ref"] for el in elements if el["tag"] == "button")

            payload = self.tool_call(
                run,
                "browser_type",
                {"ref": input_ref, "text": "Ada"},
                "cb-browser-type",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run, "browser_click", {"ref": button_ref}, "cb-browser-click"
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run, "browser_wait", {"milliseconds": 150}, "cb-browser-wait"
            )
            self.assertEqual(payload["result"]["waitedMs"], 150)
            payload = self.tool_call(run, "browser_snapshot", {}, "cb-browser-snap2")
            self.assertIn("Hello Ada", payload["result"]["text"], payload)

            payload = self.tool_call(
                run,
                "browser_navigate",
                {"url": f"{base_url}/second"},
                "cb-browser-nav",
            )
            self.assertEqual(payload["result"]["title"], "Second Page")
            payload = self.tool_call(run, "browser_back", {}, "cb-browser-back")
            self.assertEqual(payload["result"]["title"], "Browser Test")

            payload = self.tool_call(
                run,
                "browser_screenshot",
                {"path": "shots/page.png"},
                "cb-browser-shot",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertGreater(payload["result"]["bytes"], 100)
            shot = Path(workdir) / "shots" / "page.png"
            self.assertTrue(shot.is_file())
            self.assertEqual(shot.read_bytes()[:8], b"\x89PNG\r\n\x1a\n")
            payload = self.tool_call(
                run,
                "browser_screenshot",
                {"path": "../escape.png"},
                "cb-browser-shot-escape",
            )
            self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")

            payload = self.tool_call(run, "browser_tabs", {}, "cb-browser-tabs")
            self.assertTrue(payload["result"]["tabs"], payload)
            payload = self.tool_call(run, "browser_close", {}, "cb-browser-close")
            self.assertTrue(payload["result"]["closed"], payload)
        finally:
            page_server.shutdown()
            page_server.server_close()

    def test_computer_x11_tools(self) -> None:
        if not self.xvfb_display:
            self.skipTest("Xvfb 不可用，跳过 X11 桌面工具测试")
        if not shutil.which("xdotool") or not shutil.which("import"):
            self.skipTest("缺少 xdotool/import，跳过 X11 桌面工具测试")
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "screenshot",
                "keys",
                "pointer",
                "ui_action",
                "open_app",
                "open_file",
                "list_apps",
            ],
        )
        workdir = str(Path(self.tmp.name) / "computer-ws")
        session = self.create_session({"title": "桌面测试", "workdir": workdir})
        run = self.create_run(session["id"], "X11 桌面自动化")
        status, foreground = self.api(
            "POST",
            f"/api/runs/{run['run_id']}/computer/foreground",
            {"decision": "allow_run"},
        )
        self.assertEqual(status, 200, foreground)
        self.assertEqual(foreground["control"]["foregroundMode"], "allow_run")

        payload = self.tool_call(
            run, "pointer", {"action": "move", "x": 120, "y": 80}, "cb-pointer-move"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual((payload["result"]["x"], payload["result"]["y"]), (120, 80))
        payload = self.tool_call(run, "pointer", {"action": "get"}, "cb-pointer-get")
        self.assertEqual((payload["result"]["x"], payload["result"]["y"]), (120, 80))
        payload = self.tool_call(
            run,
            "pointer",
            {"action": "click", "x": 50, "y": 60, "button": 1, "clicks": 1},
            "cb-pointer-click",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual((payload["result"]["x"], payload["result"]["y"]), (50, 60))
        payload = self.tool_call(
            run,
            "pointer",
            {"action": "scroll", "direction": "down", "amount": 2},
            "cb-pointer-scroll",
        )
        self.assertTrue(payload["result"]["ok"], payload)

        payload = self.tool_call(run, "keys", {"keys": "Return"}, "cb-keys-return")
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(run, "keys", {"text": "hello"}, "cb-keys-text")
        self.assertEqual(payload["result"]["chars"], 5)
        payload = self.tool_call(
            run, "keys", {"combo": ["ctrl", "l"]}, "cb-keys-combo"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["keys"], "ctrl+l")
        payload = self.tool_call(run, "keys", {}, "cb-keys-empty")
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")

        payload = self.tool_call(
            run, "screenshot", {"path": "shots/desk.png"}, "cb-screenshot"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertGreater(payload["result"]["bytes"], 100)
        self.assertEqual(payload["result"]["width"], 1024)
        self.assertEqual(payload["result"]["height"], 768)
        self.assertTrue(payload["result"]["screenshotId"].startswith("shot_"))
        self.assertEqual(payload["result"]["origin"], {"x": 0, "y": 0})
        self.assertEqual(payload["result"]["coordinateSpace"], "screenshot")
        shot = Path(workdir) / "shots" / "desk.png"
        self.assertEqual(shot.read_bytes()[:8], b"\x89PNG\r\n\x1a\n")
        payload = self.tool_call(
            run,
            "screenshot",
            {
                "path": "shots/region.png",
                "region": {"x": 10, "y": 20, "width": 120, "height": 80},
            },
            "cb-screenshot-region",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["width"], 120)
        self.assertEqual(payload["result"]["height"], 80)
        self.assertEqual(payload["result"]["origin"], {"x": 10, "y": 20})
        region_shot_id = payload["result"]["screenshotId"]
        payload = self.tool_call(
            run,
            "pointer",
            {
                "action": "click",
                "x": 5,
                "y": 6,
                "screenshot_id": region_shot_id,
            },
            "cb-pointer-shot-click",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual((payload["result"]["x"], payload["result"]["y"]), (15, 26))
        self.assertEqual(payload["result"]["screenshotId"], region_shot_id)
        self.assertEqual(
            payload["result"]["screenshotSize"], {"width": 120, "height": 80}
        )
        payload = self.tool_call(
            run,
            "pointer",
            {
                "action": "drag",
                "x": 20,
                "y": 20,
                "to_x": 60,
                "to_y": 50,
                "duration_ms": 40,
                "screenshot_id": region_shot_id,
            },
            "cb-pointer-shot-drag",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(
            payload["result"]["to"], {"x": 70, "y": 70}
        )
        payload = self.tool_call(
            run,
            "pointer",
            {"action": "move", "x": 120, "y": 0, "screenshot_id": region_shot_id},
            "cb-pointer-shot-out-of-bounds",
        )
        self.assertEqual(payload["error"]["code"], "STALE_SCREENSHOT")
        payload = self.tool_call(
            run, "screenshot", {"path": "../escape.png"}, "cb-screenshot-escape"
        )
        self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")

        payload = self.tool_call(
            run,
            "open_app",
            {"command": "/bin/true", "wait_ms": 2000},
            "cb-open-app",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertTrue(payload["result"]["exited"], payload)
        self.assertEqual(payload["result"]["exitCode"], 0)
        payload = self.tool_call(
            run, "open_file", {"path": "missing.txt"}, "cb-open-file-missing"
        )
        self.assertEqual(payload["error"]["code"], "OPEN_FILE_FAILED")
        payload = self.tool_call(
            run, "open_file", {"path": "../escape"}, "cb-open-file-escape"
        )
        self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")
        script_path = Path(workdir) / "script.sh"
        script_path.write_text("#!/bin/sh\ntrue\n", encoding="utf-8")
        script_path.chmod(0o755)
        payload = self.tool_call(
            run, "open_file", {"path": "script.sh"}, "cb-open-file-script"
        )
        self.assertEqual(payload["error"]["code"], "INVALID_FILE_TARGET")
        payload = self.tool_call(run, "open_file", {"path": "."}, "cb-open-file-dir")
        self.assertEqual(payload["error"]["code"], "INVALID_FILE_TARGET")

        payload = self.tool_call(
            run,
            "ui_tree",
            {"filter": ".*", "max_nodes": 5},
            "cb-ui-tree",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIsInstance(payload["result"]["windows"], list)
        self.assertLessEqual(len(payload["result"]["windows"]), 5)
        self.assertIn("total", payload["result"])
        self.assertIn("truncated", payload["result"])
        payload = self.tool_call(
            run,
            "pointer",
            {"action": "move", "x": 1, "y": 1, "screenshot_id": region_shot_id},
            "cb-pointer-shot-stale-tree",
        )
        self.assertEqual(payload["error"]["code"], "STALE_SCREENSHOT")
        payload = self.tool_call(run, "list_apps", {}, "cb-list-apps")
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "x11")
        self.assertIsInstance(payload["result"]["apps"], list)
        self.assertIsInstance(payload["result"]["applications"], list)

        zenity = shutil.which("zenity")
        if zenity:
            payload = self.tool_call(
                run,
                "open_app",
                {
                    "command": zenity,
                    "args": ["--info", "--title=PiTestWindow", "--text=hello"],
                },
                "cb-open-zenity",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            window_id = None
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline and window_id is None:
                payload = self.tool_call(run, "ui_tree", {}, f"cb-ui-tree-{time.monotonic_ns()}")
                for window in payload["result"]["windows"]:
                    if "PiTestWindow" in window.get("name", ""):
                        window_id = int(window["id"])
                        break
                if window_id is None:
                    time.sleep(0.2)
            self.assertIsNotNone(window_id, "未在 ui_tree 中找到 zenity 窗口")
            payload = self.tool_call(
                run,
                "ui_tree",
                {"filter": "PiTestWindow", "max_nodes": 1},
                "cb-ui-tree-filtered",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertGreaterEqual(len(payload["result"]["windows"]), 1)
            self.assertLessEqual(len(payload["result"]["windows"]), 1)
            self.assertIn("appId", payload["result"]["windows"][0])
            payload = self.tool_call(
                run,
                "ui_action",
                {"action": "move", "element_id": str(window_id), "x": 40, "y": 50},
                "cb-ui-move",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run,
                "screenshot",
                {"path": "shots/window.png", "window_id": window_id},
                "cb-screenshot-window",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["window"]["id"], str(window_id))
            self.assertGreater(payload["result"]["width"], 0)
            payload = self.tool_call(
                run,
                "ui_action",
                {
                    "action": "resize",
                    "window_id": window_id,
                    "width": 360,
                    "height": 220,
                },
                "cb-ui-resize",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run,
                "ui_action",
                {"action": "activate", "window_id": window_id},
                "cb-ui-activate",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run,
                "ui_action",
                {"action": "raise", "window_id": window_id},
                "cb-ui-raise",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run,
                "ui_action",
                {"action": "close", "window_id": window_id},
                "cb-ui-close",
            )
            self.assertTrue(payload["result"]["ok"], payload)

        # Computer step evidence, app rules, and per-run stop control.
        status, steps_view = self.api("GET", f"/api/computer/steps?runId={run['run_id']}")
        self.assertEqual(status, 200, steps_view)
        self.assertTrue(steps_view["steps"])
        self.assertTrue(any(step["tool"] == "screenshot" for step in steps_view["steps"]))
        self.assertTrue(any(step["tool"] == "list_apps" for step in steps_view["steps"]))
        keys_steps = [step for step in steps_view["steps"] if step["tool"] == "keys"]
        self.assertTrue(keys_steps)
        self.assertTrue(all("hello" not in step["argsPreview"] for step in keys_steps))
        self.assertTrue(any("redacted" in step["argsPreview"] for step in keys_steps))
        detail = self.session_view(session["id"])
        self.assertTrue(detail["computerSteps"])
        self.assertFalse(detail["latestRun"]["computerStopped"])
        status, run_steps = self.api("GET", f"/api/runs/{run['run_id']}/computer-steps")
        self.assertEqual(status, 200, run_steps)
        self.assertEqual(run_steps["runId"], run["run_id"])

        status, rule = self.api(
            "PUT", "/api/computer/app-rules/blockedapp", {"mode": "blocked"}
        )
        self.assertEqual(status, 200, rule)
        self.assertEqual(rule["rule"]["appId"], "blockedapp")
        payload = self.tool_call(
            run, "open_app", {"command": "blockedapp"}, "cb-open-blocked-app"
        )
        self.assertEqual(payload["error"]["code"], "COMPUTER_APP_BLOCKED")
        payload = self.tool_call(
            run,
            "keys",
            {"keys": "Escape", "app": "blockedapp"},
            "cb-keys-blocked-app",
        )
        self.assertEqual(payload["error"]["code"], "COMPUTER_APP_BLOCKED")
        payload = self.tool_call(run, "list_apps", {}, "cb-list-apps-blocked")
        self.assertTrue(payload["result"]["ok"], payload)
        status, rules = self.api("GET", "/api/computer/app-rules")
        self.assertEqual(status, 200, rules)
        self.assertIn("blockedapp", rules["blockedApps"])
        status, deleted = self.api("DELETE", "/api/computer/app-rules/blockedapp")
        self.assertEqual(status, 200, deleted)

        status, allowed_rule = self.api(
            "PUT", "/api/computer/app-rules/allowedapp", {"mode": "allowed"}
        )
        self.assertEqual(status, 200, allowed_rule)
        payload = self.tool_call(
            run, "open_app", {"command": "/bin/true"}, "cb-open-not-allowed"
        )
        self.assertEqual(payload["error"]["code"], "COMPUTER_APP_BLOCKED")
        payload = self.tool_call(
            run,
            "pointer",
            {"action": "get", "app": "allowedapp"},
            "cb-pointer-allowed-app",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        status, deleted = self.api("DELETE", "/api/computer/app-rules/allowedapp")
        self.assertEqual(status, 200, deleted)

        status, computer_info = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_info)
        self.assertIn("backends", computer_info)
        self.assertTrue(computer_info["controls"]["stopPerRun"])
        payload = self.tool_call(run, "computer_status", {}, "cb-computer-status-cua")
        features = payload["result"]["adapters"]["features"]
        self.assertTrue(features["windowTargeting"])
        self.assertTrue(features["appRules"])
        self.assertTrue(features["runStop"])
        self.assertFalse(features["visionImages"])

        status, stopped = self.api(
            "POST", f"/api/runs/{run['run_id']}/computer/stop", {"reason": "test stop"}
        )
        self.assertEqual(status, 200, stopped)
        self.assertTrue(stopped["stopped"])
        payload = self.tool_call(run, "pointer", {"action": "get"}, "cb-pointer-after-stop")
        self.assertEqual(payload["error"]["code"], "COMPUTER_STOPPED")
        detail = self.session_view(session["id"])
        self.assertTrue(detail["latestRun"]["computerStopped"])
        status, steps_view = self.api("GET", f"/api/computer/steps?runId={run['run_id']}")
        self.assertEqual(status, 200, steps_view)
        blocked_steps = [s for s in steps_view["steps"] if s["status"] == "blocked"]
        self.assertTrue(any(s["errorCode"] == "COMPUTER_STOPPED" for s in blocked_steps))

    def test_computer_accessibility_and_controls(self) -> None:
        if not self.xvfb_display:
            self.skipTest("Xvfb 不可用，跳过关桌/无障碍测试")
        if not shutil.which("xdotool") or not shutil.which("import"):
            self.skipTest("缺少 xdotool/import")
        if not shutil.which("zenity"):
            self.skipTest("缺少 zenity，跳过 AT-SPI 元素树测试")
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "screenshot",
                "keys",
                "pointer",
                "ui_action",
                "open_app",
                "open_file",
                "list_apps",
            ],
        )
        workdir = str(Path(self.tmp.name) / "a11y-ws")
        session = self.create_session({"title": "无障碍与前台控制", "workdir": workdir})
        run = self.create_run(session["id"], "无障碍元素树与前台控制")
        run_id = run["run_id"]

        # ── 前台操作审批：允许一次 ──
        def call_async(holder: dict, name: str, args: dict, callback_id: str) -> None:
            try:
                holder["payload"] = self.tool_call(run, name, args, callback_id)
            except Exception as exc:  # pragma: no cover - surfaced by assertion
                holder["error"] = exc

        pointer_args = {"action": "click", "x": 12, "y": 14}
        payload = self.tool_call(run, "pointer", pointer_args, "cb-fg-allow")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        details = payload["error"]["details"]
        self.assertEqual(details["toolName"], "foreground:pointer")
        self.assertEqual(details["originalTool"], "pointer")
        self.assertTrue(details.get("foreground"))
        approval_id = details["approvalId"]
        status, pending = self.api(
            "GET", f"/api/approvals?status=pending&sessionId={session['id']}"
        )
        self.assertEqual(status, 200, pending)
        approval = next(item for item in pending["approvals"] if item["id"] == approval_id)
        self.assertEqual(approval["toolName"], "foreground:pointer")
        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": "once"},
        )
        self.assertEqual(status, 200, decided)
        payload = self.tool_call(run, "pointer", pointer_args, "cb-fg-allow-retry")
        self.assertTrue(payload["result"]["ok"], payload)

        # ── 前台操作审批：只允许 once/session，拒绝后不再重试 ──
        reject_args = {"action": "click", "x": 20, "y": 24}
        payload = self.tool_call(run, "pointer", reject_args, "cb-fg-deny-req")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        deny_id = payload["error"]["details"]["approvalId"]
        status, bad = self.api(
            "POST",
            f"/api/approvals/{deny_id}/decide",
            {"decision": "approve", "scope": "global"},
        )
        self.assertEqual(status, 400, bad)
        self.assertEqual(bad["error"]["code"], "INVALID_APPROVAL_SCOPE")
        status, denied = self.api(
            "POST",
            f"/api/approvals/{deny_id}/decide",
            {"decision": "deny"},
        )
        self.assertEqual(status, 200, denied)
        payload = self.tool_call(run, "pointer", reject_args, "cb-fg-deny-retry")
        self.assertEqual(payload["error"]["code"], "TOOL_DENIED", payload)

        # ── 本次运行允许，后续不再询问 ──
        status, allow_run = self.api(
            "POST",
            f"/api/runs/{run_id}/computer/foreground",
            {"decision": "allow_run"},
        )
        self.assertEqual(status, 200, allow_run)
        status, control = self.api("GET", f"/api/runs/{run_id}/computer/control")
        self.assertEqual(control["control"]["foregroundMode"], "allow_run")
        payload = self.tool_call(
            run, "pointer", {"action": "click", "x": 30, "y": 34}, "cb-fg-allow-run"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run, "pointer", {"action": "click", "x": 40, "y": 44}, "cb-fg-preauth"
        )
        self.assertTrue(payload["result"]["ok"], payload)

        # ── AT-SPI 元素树/动作（zenity entry） ──
        payload = self.tool_call(
            run,
            "open_app",
            {
                "command": shutil.which("zenity"),
                "args": [
                    "--entry",
                    "--title=A11yEntry",
                    "--text=Name",
                    "--entry-text=old",
                ],
            },
            "cb-a11y-open-entry",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        window_id = None
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline and window_id is None:
            status, tree = self.api("GET", f"/api/sessions/{session['id']}")
            payload = self.tool_call(run, "ui_tree", {}, f"cb-a11y-windows-{time.monotonic_ns()}")
            for window in payload["result"].get("windows", []):
                if "A11yEntry" in window.get("name", ""):
                    window_id = str(window["id"])
                    break
            if window_id is None:
                time.sleep(0.15)
        self.assertIsNotNone(window_id, "未找到 zenity A11yEntry 窗口")
        tree_payload = None
        elements = []
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            tree_payload = self.tool_call(
                run,
                "ui_tree",
                {"window_id": window_id, "max_nodes": 300, "depth": 32},
                f"cb-a11y-tree-{time.monotonic_ns()}",
            )
            if tree_payload.get("result", {}).get("treeSource") == "atspi":
                elements = tree_payload["result"].get("elements", [])
                if elements:
                    break
            time.sleep(0.2)
        self.assertIsNotNone(tree_payload)
        self.assertEqual(tree_payload["result"].get("treeSource"), "atspi", tree_payload)
        self.assertTrue(elements, tree_payload)
        entry = next(
            (el for el in elements if "setValue" in el.get("actions", [])),
            None,
        )
        self.assertIsNotNone(entry, elements[:10])
        ok_button = next(
            (
                el
                for el in elements
                if "button" in el.get("role", "") and el.get("name") == "OK"
            ),
            None,
        )
        self.assertIsNotNone(ok_button, [el for el in elements if "button" in el.get("role", "")])
        self.assertIn("press", ok_button.get("actions", []))
        self.assertTrue(entry["id"].startswith("a11y_"))
        self.assertIn("bounds", ok_button)

        payload = self.tool_call(
            run,
            "ui_action",
            {"action": "setValue", "element_id": entry["id"], "value": "hello-a11y"},
            "cb-a11y-set-value",
        )
        self.assertEqual(payload["result"].get("effect"), "confirmed", payload)
        # 旧 tree 之后的 element id 仍有效；重新读树后旧 id 失效。
        fresh = self.tool_call(
            run,
            "ui_tree",
            {"window_id": window_id, "max_nodes": 300},
            "cb-a11y-tree-refresh",
        )
        self.assertEqual(fresh["result"].get("treeSource"), "atspi", fresh)
        stale_payload = self.tool_call(
            run,
            "ui_action",
            {"action": "press", "element_id": ok_button["id"]},
            "cb-a11y-stale",
        )
        self.assertEqual(stale_payload["error"]["code"], "STALE_ELEMENT")
        fresh_elements = fresh["result"].get("elements", [])
        entry2 = next(
            (el for el in fresh_elements if "setValue" in el.get("actions", [])),
            None,
        )
        ok2 = next(
            (
                el
                for el in fresh_elements
                if "button" in el.get("role", "") and el.get("name") == "OK"
            ),
            None,
        )
        self.assertIsNotNone(entry2)
        self.assertIsNotNone(ok2)
        self.assertEqual(entry2.get("value"), "hello-a11y", entry2)
        payload = self.tool_call(
            run,
            "ui_action",
            {
                "action": "batch",
                "actions": [
                    {"elementId": entry2["id"], "action": "setValue", "value": "batch-value"},
                    {"elementId": ok2["id"], "action": "press"},
                ],
            },
            "cb-a11y-batch",
        )
        self.assertEqual(payload["result"].get("effect"), "confirmed", payload)
        self.assertEqual(payload["result"].get("completed"), 2)

        # ── 密码框拒绝 setValue / keys ──
        payload = self.tool_call(
            run,
            "open_app",
            {"command": shutil.which("zenity"), "args": ["--password", "--title=A11yPass"]},
            "cb-a11y-open-pass",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        pass_window_id = None
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline and pass_window_id is None:
            payload = self.tool_call(run, "ui_tree", {}, f"cb-a11y-pass-win-{time.monotonic_ns()}")
            for window in payload["result"].get("windows", []):
                if "A11yPass" in window.get("name", ""):
                    pass_window_id = str(window["id"])
                    break
            if pass_window_id is None:
                time.sleep(0.15)
        self.assertIsNotNone(pass_window_id, "未找到 zenity A11yPass 窗口")
        pass_tree = None
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            pass_tree = self.tool_call(
                run,
                "ui_tree",
                {"window_id": pass_window_id, "max_nodes": 300},
                f"cb-a11y-pass-tree-{time.monotonic_ns()}",
            )
            if pass_tree["result"].get("elements"):
                break
            time.sleep(0.2)
        pass_elements = pass_tree["result"].get("elements", [])
        secure = next((el for el in pass_elements if el.get("secure")), None)
        if secure is not None:
            self.assertNotIn("setValue", secure.get("actions", []))
            self.assertNotIn("value", secure)
            payload = self.tool_call(
                run,
                "ui_action",
                {"action": "setValue", "element_id": secure["id"], "value": "nope"},
                "cb-a11y-pass-set",
            )
            self.assertEqual(payload["error"]["code"], "SECURE_ELEMENT_REFUSED")
            payload = self.tool_call(
                run,
                "keys",
                {"text": "nope", "element_id": secure["id"]},
                "cb-a11y-pass-keys",
            )
            self.assertEqual(payload["error"]["code"], "SECURE_ELEMENT_REFUSED")
        cancel = next(
            (
                el
                for el in pass_elements
                if "button" in el.get("role", "") and el.get("name") == "Cancel"
            ),
            None,
        )
        if cancel is not None:
            payload = self.tool_call(
                run,
                "ui_action",
                {"action": "press", "element_id": cancel["id"]},
                "cb-a11y-pass-cancel",
            )
            self.assertEqual(payload["result"].get("effect"), "confirmed", payload)

        # ── 暂停/继续 ──
        status, paused = self.api(
            "POST", f"/api/runs/{run_id}/computer/pause", {"reason": "test pause"}
        )
        self.assertEqual(status, 200, paused)
        self.assertTrue(paused["control"]["paused"])
        holder = {}
        thread = threading.Thread(
            target=call_async,
            args=(holder, "pointer", {"action": "get"}, "cb-pause-blocked"),
        )
        thread.start()
        time.sleep(0.4)
        self.assertTrue(thread.is_alive(), "暂停后电脑工具应立即阻塞")
        status, resumed = self.api("POST", f"/api/runs/{run_id}/computer/resume", {})
        self.assertEqual(status, 200, resumed)
        self.assertFalse(resumed["control"]["paused"])
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertTrue(holder["payload"]["result"]["ok"], holder)

        # ── 暂停中停止 ──
        status, paused = self.api(
            "POST", f"/api/runs/{run_id}/computer/pause", {"reason": "pause before stop"}
        )
        self.assertEqual(status, 200, paused)
        holder = {}
        thread = threading.Thread(
            target=call_async,
            args=(holder, "pointer", {"action": "get"}, "cb-pause-stop"),
        )
        thread.start()
        time.sleep(0.3)
        status, stopped = self.api(
            "POST", f"/api/runs/{run_id}/computer/stop", {"reason": "stop while paused"}
        )
        self.assertEqual(status, 200, stopped)
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertEqual(holder["payload"]["error"]["code"], "COMPUTER_STOPPED")

        # ── 急停全部 ──
        session2 = self.create_session({"title": "急停测试 2"})
        run2 = self.create_run(session2["id"], "急停测试")
        status, emergency = self.api(
            "POST", "/api/computer/emergency-stop", {"reason": "test emergency stop"}
        )
        self.assertEqual(status, 200, emergency)
        self.assertTrue(emergency["ok"])
        self.assertIn(run2["run_id"], emergency["stoppedRunIds"])
        status, control2 = self.api("GET", f"/api/runs/{run2['run_id']}/computer/control")
        self.assertEqual(status, 200, control2)
        self.assertTrue(control2["control"]["stopped"])
        payload = self.tool_call(run2, "pointer", {"action": "get"}, "cb-emergency-blocked")
        self.assertEqual(payload["error"]["code"], "COMPUTER_STOPPED")

    def test_computer_user_activity_and_foreground_lock(self) -> None:
        if not self.xvfb_display:
            self.skipTest("Xvfb 不可用，跳过用户活动/前台锁测试")
        if not shutil.which("xdotool"):
            self.skipTest("缺少 xdotool")
        self.stop_platformd()
        self.extra_env["BOT_LAUNCHER_COMPUTER_USER_IDLE_MS"] = "400"
        self.extra_env["BOT_LAUNCHER_COMPUTER_USER_WAIT_SECS"] = "5"
        self.proc = self.start_platformd()
        self.set_policy(ALL_CAPABILITY_TOOLS, ["pointer", "keys", "ui_action"])
        workdir = str(Path(self.tmp.name) / "activity-ws")
        session = self.create_session({"title": "用户活动与前台锁", "workdir": workdir})
        run = self.create_run(session["id"], "用户活动检测")
        run_id = run["run_id"]
        status, foreground = self.api(
            "POST",
            f"/api/runs/{run_id}/computer/foreground",
            {"decision": "allow_run"},
        )
        self.assertEqual(status, 200, foreground)

        def timed_call(holder: dict, name: str, args: dict, callback_id: str) -> None:
            started = time.monotonic()
            try:
                holder["payload"] = self.tool_call(run, name, args, callback_id)
            except Exception as exc:  # pragma: no cover
                holder["error"] = exc
            holder["end"] = time.monotonic()

        # 模拟外部用户操作：idle 低于阈值时前台步骤自动等待并进入 activity 状态。
        time.sleep(0.6)
        subprocess.run(
            ["xdotool", "mousemove", "12", "12"],
            env={**os.environ, "DISPLAY": self.xvfb_display},
            check=True,
        )
        holder: dict = {}
        thread = threading.Thread(
            target=timed_call,
            args=(holder, "pointer", {"action": "click", "x": 64, "y": 72}, "cb-activity-wait"),
        )
        thread.start()
        observed_state = None
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            status, payload = self.api("GET", f"/api/runs/{run_id}/computer/control")
            self.assertEqual(status, 200, payload)
            observed_state = payload["control"].get("activityState")
            if observed_state == "activity":
                break
            time.sleep(0.03)
        self.assertEqual(observed_state, "activity", "未观察到用户活动自动等待状态")
        self.assertTrue(thread.is_alive(), "用户活动期间前台步骤不应立即执行")
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertNotIn("error", holder)
        self.assertTrue(holder["payload"]["result"]["ok"], holder)
        status, payload = self.api("GET", f"/api/runs/{run_id}/computer/control")
        self.assertIsNone(payload["control"].get("activityState"))

        # 单前台锁：慢按键（xdotool type delay）持锁期间，另一前台步骤必须等待。
        quick = self.tool_call(
            run, "pointer", {"action": "click", "x": 20, "y": 20}, "cb-lock-seed-activity"
        )
        self.assertTrue(quick["result"]["ok"], quick)
        first: dict = {}
        first_thread = threading.Thread(
            target=timed_call,
            args=(first, "keys", {"text": "ab", "delay_ms": 1000}, "cb-lock-keys"),
        )
        first_thread.start()
        time.sleep(0.15)
        second: dict = {}
        second_thread = threading.Thread(
            target=timed_call,
            args=(second, "pointer", {"action": "click", "x": 80, "y": 90}, "cb-lock-pointer"),
        )
        second_thread.start()
        time.sleep(0.4)
        self.assertTrue(first_thread.is_alive(), "慢按键应仍持有前台锁")
        self.assertTrue(second_thread.is_alive(), "第二个前台步骤应等待前台锁")
        first_thread.join(6)
        second_thread.join(6)
        self.assertFalse(first_thread.is_alive())
        self.assertFalse(second_thread.is_alive())
        self.assertNotIn("error", first)
        self.assertNotIn("error", second)
        self.assertTrue(first["payload"]["result"]["ok"], first)
        self.assertTrue(second["payload"]["result"]["ok"], second)
        self.assertGreaterEqual(second["end"] + 0.08, first["end"])

    def test_user_question_and_handoff(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        session = self.create_session({"title": "用户提问与人工接管"})
        run = self.create_run(session["id"], "ask_user 测试")
        run_id = run["run_id"]

        def ask_async(holder: dict, args: dict, callback_id: str) -> None:
            try:
                holder["payload"] = self.tool_call(run, "ask_user", args, callback_id)
            except Exception as exc:  # pragma: no cover
                holder["error"] = exc

        def wait_question() -> dict:
            deadline = time.monotonic() + 5
            last = {}
            while time.monotonic() < deadline:
                status, payload = self.api("GET", f"/api/runs/{run_id}/user-question")
                self.assertEqual(status, 200, payload)
                last = payload
                if payload.get("question"):
                    return payload["question"]
                time.sleep(0.05)
            self.fail(f"未等到用户问题: {json.dumps(last, ensure_ascii=False)}")

        # 选项问题：推荐项与自由文本、会话详情 userQuestion、重复 resolve 409。
        holder: dict = {}
        thread = threading.Thread(
            target=ask_async,
            args=(
                holder,
                {
                    "prompt": "请选择部署环境",
                    "options": [
                        {"id": "staging", "label": "预发布", "description": "先验证"},
                        {"id": "prod", "label": "生产", "description": "直接上线"},
                    ],
                    "recommendedId": "staging",
                },
                "cb-ask-options",
            ),
        )
        thread.start()
        question = wait_question()
        self.assertEqual(question["prompt"], "请选择部署环境")
        self.assertFalse(question["handoff"])
        self.assertEqual(question["recommendedId"], "staging")
        self.assertEqual([item["id"] for item in question["options"]], ["staging", "prod"])
        detail = self.session_view(session["id"])
        self.assertEqual(detail["latestRun"]["userQuestion"]["id"], question["id"])
        status, resolved = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "answer", "optionId": "staging", "text": "先走预发布"},
        )
        self.assertEqual(status, 200, resolved)
        self.assertEqual(resolved["question"]["status"], "answered")
        self.assertEqual(resolved["question"]["answer"]["optionId"], "staging")
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertNotIn("error", holder)
        result = holder["payload"]["result"]
        self.assertTrue(result["ok"], result)
        self.assertEqual(result["action"], "answer")
        self.assertEqual(result["optionId"], "staging")
        self.assertEqual(result["text"], "先走预发布")
        self.assertEqual(result["questionId"], question["id"])
        status, after = self.api("GET", f"/api/runs/{run_id}/user-question")
        self.assertIsNone(after["question"])
        status, closed = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "skip"},
        )
        self.assertEqual(status, 409, closed)
        self.assertEqual(closed["error"]["code"], "USER_QUESTION_CLOSED")

        # 非法选项回答拒绝，随后 skip 收敛。
        holder = {}
        thread = threading.Thread(
            target=ask_async,
            args=(
                holder,
                {
                    "prompt": "二选一",
                    "options": [{"id": "a", "label": "A"}, {"id": "b", "label": "B"}],
                },
                "cb-ask-invalid",
            ),
        )
        thread.start()
        question = wait_question()
        status, invalid = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "answer", "optionId": "missing"},
        )
        self.assertEqual(status, 400, invalid)
        self.assertEqual(invalid["error"]["code"], "INVALID_USER_ANSWER")
        status, skipped = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "skip"},
        )
        self.assertEqual(status, 200, skipped)
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertEqual(holder["payload"]["result"]["action"], "skip")

        # 人工接管：已完成并继续。
        holder = {}
        thread = threading.Thread(
            target=ask_async,
            args=(
                holder,
                {"prompt": "请在浏览器完成登录后点击继续", "handoff": True},
                "cb-ask-handoff",
            ),
        )
        thread.start()
        question = wait_question()
        self.assertTrue(question["handoff"])
        self.assertEqual(question["options"], [])
        status, continued = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "continue", "text": "已登录"},
        )
        self.assertEqual(status, 200, continued)
        self.assertEqual(continued["question"]["status"], "continued")
        thread.join(6)
        self.assertFalse(thread.is_alive())
        result = holder["payload"]["result"]
        self.assertTrue(result["ok"], result)
        self.assertEqual(result["action"], "continue")
        self.assertEqual(result["text"], "已登录")
        self.assertTrue(result["handoff"])
        # 普通问题不接受 continue 动作。
        holder = {}
        thread = threading.Thread(
            target=ask_async,
            args=(holder, {"prompt": "普通确认"}, "cb-ask-normal"),
        )
        thread.start()
        question = wait_question()
        status, invalid_action = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "continue"},
        )
        self.assertEqual(status, 400, invalid_action)
        self.assertEqual(invalid_action["error"]["code"], "INVALID_USER_ANSWER")
        status, answered = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "answer", "text": "可以"},
        )
        self.assertEqual(status, 200, answered)
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertEqual(holder["payload"]["result"]["text"], "可以")

        # 参数校验。
        payload = self.tool_call(
            run,
            "ask_user",
            {
                "prompt": "坏推荐",
                "options": [{"id": "a", "label": "A"}],
                "recommendedId": "b",
            },
            "cb-ask-bad",
        )
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")

    def test_computer_foreground_app_and_hidden_handoff(self) -> None:
        if not self.xvfb_display or not shutil.which("xdotool") or not shutil.which("zenity"):
            self.skipTest("缺少 Xvfb/xdotool/zenity")
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["screenshot", "pointer", "ui_action", "open_app", "list_apps", "ask_user"],
        )
        workdir = str(Path(self.tmp.name) / "fg-app-ws")
        session = self.create_session({"title": "前台应用免确认与隐藏窗口接管", "workdir": workdir})
        run = self.create_run(session["id"], "可见性接管")
        run_id = run["run_id"]

        def call_async(holder: dict, name: str, args: dict, callback_id: str) -> None:
            try:
                holder["payload"] = self.tool_call(run, name, args, callback_id)
            except Exception as exc:  # pragma: no cover
                holder["error"] = exc

        # 无目标的前台操作也需要审批。
        plain_args = {"action": "click", "x": 30, "y": 40}
        payload = self.tool_call(run, "pointer", plain_args, "cb-fg-plain-ask")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        plain_approval = payload["error"]["details"]["approvalId"]
        status, denied = self.api(
            "POST",
            f"/api/approvals/{plain_approval}/decide",
            {"decision": "deny"},
        )
        self.assertEqual(status, 200, denied)
        payload = self.tool_call(run, "pointer", plain_args, "cb-fg-plain-retry")
        self.assertEqual(payload["error"]["code"], "TOOL_DENIED", payload)

        payload = self.tool_call(
            run,
            "open_app",
            {"command": shutil.which("zenity"), "args": ["--entry", "--title=A11yWin", "--text=Name"]},
            "cb-fg-app-open",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        window = None
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline and window is None:
            payload = self.tool_call(run, "ui_tree", {}, f"cb-fg-app-tree-{time.monotonic_ns()}")
            for item in payload["result"].get("windows", []):
                if "A11yWin" in item.get("name", ""):
                    window = item
                    break
            if window is None:
                time.sleep(0.15)
        self.assertIsNotNone(window, "未找到 zenity 窗口")
        window_id = str(window["id"])
        app_id = str(window.get("appId") or "zenity").lower()
        self.assertTrue(app_id)

        def wait_user_question() -> dict:
            deadline = time.monotonic() + 5
            last = {}
            while time.monotonic() < deadline:
                status, payload = self.api("GET", f"/api/runs/{run_id}/user-question")
                self.assertEqual(status, 200, payload)
                last = payload
                if payload.get("question"):
                    return payload["question"]
                time.sleep(0.05)
            self.fail(f"未等到人工接管问题: {last}")

        # ── 前台操作审批：本会话按工具免确认 ──
        pointer_args = {
            "action": "click",
            "x": 20,
            "y": 30,
            "window_id": window_id,
            "app": app_id,
        }
        payload = self.tool_call(run, "pointer", pointer_args, "cb-fg-app-first")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        details = payload["error"]["details"]
        self.assertEqual(details["toolName"], "foreground:pointer")
        self.assertEqual(details["originalTool"], "pointer")
        self.assertEqual((details.get("app") or "").lower(), app_id)
        approval_id = details["approvalId"]
        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": "session"},
        )
        self.assertEqual(status, 200, decided)
        payload = self.tool_call(run, "pointer", pointer_args, "cb-fg-app-second")
        self.assertTrue(payload["result"]["ok"], payload)
        second_args = {
            "action": "click",
            "x": 24,
            "y": 34,
            "window_id": window_id,
            "app": app_id,
        }
        payload = self.tool_call(run, "pointer", second_args, "cb-fg-app-third")
        self.assertTrue(payload["result"]["ok"], payload)
        status, pending = self.api(
            "GET", f"/api/approvals?status=pending&sessionId={session['id']}"
        )
        self.assertEqual(status, 200, pending)
        self.assertEqual(pending["approvals"], [])

        # ── 窗口隐藏时自动 handoff，用户恢复窗口并 continue 后自动重试 ──
        env = {**os.environ, "DISPLAY": self.xvfb_display}
        subprocess.run(["xdotool", "windowunmap", window_id], env=env, check=True)
        time.sleep(0.25)
        holder = {}
        shot_args = {"path": "shots/hidden-recover.png", "window_id": window_id}
        thread = threading.Thread(
            target=call_async,
            args=(holder, "screenshot", shot_args, "cb-hidden-screenshot"),
        )
        thread.start()
        question = wait_user_question()
        self.assertTrue(question["handoff"])
        self.assertIn("窗口", question["prompt"])
        self.assertTrue(thread.is_alive(), "隐藏窗口的截图应等待人工接管")
        subprocess.run(["xdotool", "windowmap", window_id], env=env, check=True)
        time.sleep(0.15)
        status, resolved = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "continue", "text": "已恢复到前台"},
        )
        self.assertEqual(status, 200, resolved)
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertNotIn("error", holder)
        self.assertTrue(holder["payload"]["result"]["ok"], holder)
        shot = Path(workdir) / "shots" / "hidden-recover.png"
        self.assertEqual(shot.read_bytes()[:8], b"\x89PNG\r\n\x1a\n")

        # ── handoff 跳过：返回 COMPUTER_HANDOFF_SKIPPED，不重试 ──
        subprocess.run(["xdotool", "windowunmap", window_id], env=env, check=True)
        time.sleep(0.25)
        holder = {}
        thread = threading.Thread(
            target=call_async,
            args=(
                holder,
                "screenshot",
                {"path": "shots/hidden-skip.png", "window_id": window_id},
                "cb-hidden-skip",
            ),
        )
        thread.start()
        question = wait_user_question()
        status, skipped = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "skip"},
        )
        self.assertEqual(status, 200, skipped)
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertEqual(holder["payload"]["error"]["code"], "COMPUTER_HANDOFF_SKIPPED")
        self.assertFalse((Path(workdir) / "shots" / "hidden-skip.png").exists())
        subprocess.run(["xdotool", "windowmap", window_id], env=env, check=False)

        # ── 停止运行会取消自动 handoff 等待 ──
        subprocess.run(["xdotool", "windowunmap", window_id], env=env, check=True)
        time.sleep(0.25)
        holder = {}
        thread = threading.Thread(
            target=call_async,
            args=(
                holder,
                "screenshot",
                {"path": "shots/hidden-stop.png", "window_id": window_id},
                "cb-hidden-stop",
            ),
        )
        thread.start()
        question = wait_user_question()
        status, stopped = self.api(
            "POST", f"/api/runs/{run_id}/computer/stop", {"reason": "取消 handoff"}
        )
        self.assertEqual(status, 200, stopped)
        thread.join(6)
        self.assertFalse(thread.is_alive())
        self.assertEqual(holder["payload"]["error"]["code"], "COMPUTER_STOPPED")
        status, question_after = self.api("GET", f"/api/runs/{run_id}/user-question")
        self.assertIsNone(question_after["question"])
        status, closed = self.api(
            "POST",
            f"/api/user-questions/{question['id']}/resolve",
            {"action": "continue"},
        )
        self.assertEqual(status, 409, closed)
        subprocess.run(["xdotool", "windowmap", window_id], env=env, check=False)

    def assert_valid_ooxml(self, path: Path) -> None:
        with zipfile.ZipFile(path) as archive:
            self.assertIsNone(archive.testzip())
            names = archive.namelist()
            self.assertIn("[Content_Types].xml", names)
            self.assertIn("_rels/.rels", names)
            for name in names:
                if name.endswith(".xml") or name.endswith(".rels"):
                    ET.fromstring(archive.read(name))

    @staticmethod
    def minimal_pdf(text: str) -> bytes:
        objects = [
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            (
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
                b"/Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            ),
            b"<< /Length "
            + str(len(f"BT /F1 24 Tf 72 720 Td ({text}) Tj ET".encode("utf-8"))).encode("ascii")
            + b" >>\nstream\nBT /F1 24 Tf 72 720 Td ("
            + text.encode("utf-8")
            + b") Tj ET\nendstream",
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        ]
        out = bytearray(b"%PDF-1.4\n")
        offsets = [0]
        for index, body in enumerate(objects, start=1):
            offsets.append(len(out))
            out.extend(f"{index} 0 obj\n".encode("ascii"))
            out.extend(body)
            out.extend(b"\nendobj\n")
        xref = len(out)
        out.extend(f"xref\n0 {len(objects) + 1}\n".encode("ascii"))
        out.extend(b"0000000000 65535 f \n")
        for offset in offsets[1:]:
            out.extend(f"{offset:010d} 00000 n \n".encode("ascii"))
        out.extend(
            (
                f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\n"
                f"startxref\n{xref}\n%%EOF\n"
            ).encode("ascii")
        )
        return bytes(out)

    def test_office_document_tools(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["office_create", "office_edit", "office_convert"],
        )
        workdir = str(Path(self.tmp.name) / "office-ws")
        session = self.create_session({"title": "Office 测试", "workdir": workdir})
        run = self.create_run(session["id"], "办公文档测试")
        work = Path(workdir)

        payload = self.tool_call(run, "office_capabilities", {}, "cb-office-caps")
        self.assertTrue(payload["result"]["ok"], payload)
        formats = [item["id"] for item in payload["result"]["formats"]]
        self.assertIn("docx", formats)
        self.assertIn("pdf", formats)

        # --- DOCX ---
        payload = self.tool_call(
            run,
            "office_create",
            {
                "path": "report.docx",
                "content": {
                    "kind": "docx",
                    "blocks": [
                        {"type": "heading", "text": "季度报告", "level": 1},
                        {"type": "paragraph", "text": "第一段：hello world。"},
                        {
                            "type": "table",
                            "rows": [["项目", "数值"], ["收入", "100"]],
                        },
                    ],
                },
            },
            "cb-office-docx-create",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        docx_rev = payload["result"]["revision"]
        self.assertEqual(len(docx_rev), 64)
        self.assert_valid_ooxml(work / "report.docx")

        payload = self.tool_call(
            run,
            "office_validate",
            {"path": "report.docx", "expectedRevision": docx_rev},
            "cb-office-docx-validate",
        )
        self.assertTrue(payload["result"]["valid"], payload)
        payload = self.tool_call(
            run, "office_inspect", {"path": "report.docx"}, "cb-office-docx-inspect"
        )
        self.assertEqual(payload["result"]["format"], "docx")
        self.assertEqual(payload["result"]["summary"]["blocks"], 3)

        payload = self.tool_call(
            run, "office_read", {"path": "report.docx"}, "cb-office-docx-read"
        )
        content = payload["result"]["content"]
        self.assertEqual(content["kind"], "docx")
        self.assertIn("季度报告", content["text"])
        self.assertIn("收入\t100", content["text"])
        payload = self.tool_call(
            run,
            "office_read",
            {"path": "report.docx", "section": "structure"},
            "cb-office-docx-structure",
        )
        self.assertIn("paragraph", [b["type"] for b in payload["result"]["content"]["blocks"]])

        payload = self.tool_call(
            run,
            "office_edit",
            {"path": "report.docx", "expectedRevision": "0" * 64, "operations": []},
            "cb-office-docx-stale",
        )
        self.assertEqual(payload["error"]["code"], "OFFICE_REVISION_CONFLICT")
        payload = self.tool_call(
            run,
            "office_edit",
            {
                "path": "report.docx",
                "expectedRevision": docx_rev,
                "operations": [
                    {"type": "replace_text", "oldText": "hello", "newText": "你好"},
                    {"type": "append_heading", "text": "附录", "level": 2},
                    {"type": "append_paragraph", "text": "尾注"},
                ],
            },
            "cb-office-docx-edit",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assert_valid_ooxml(work / "report.docx")
        payload = self.tool_call(
            run, "office_read", {"path": "report.docx"}, "cb-office-docx-read2"
        )
        self.assertIn("你好 world", payload["result"]["content"]["text"])
        self.assertIn("尾注", payload["result"]["content"]["text"])

        payload = self.tool_call(
            run,
            "office_convert",
            {"path": "report.docx", "to": "markdown", "outputPath": "report.md"},
            "cb-office-docx-md",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        markdown = (work / "report.md").read_text(encoding="utf-8")
        self.assertIn("# 季度报告", markdown)
        self.assertIn("| 收入 | 100 |", markdown)

        # --- XLSX ---
        payload = self.tool_call(
            run,
            "office_create",
            {
                "path": "sheet.xlsx",
                "content": {
                    "kind": "xlsx",
                    "sheets": [
                        {
                            "name": "销售",
                            "rows": [
                                ["产品", "数量", "单价"],
                                ["A", 2, 3.5],
                                ["B", True, {"formula": "B2*2", "cachedValue": 4}],
                            ],
                        },
                        {"name": "备注", "rows": [["备注内容"]]},
                    ],
                },
            },
            "cb-office-xlsx-create",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assert_valid_ooxml(work / "sheet.xlsx")
        payload = self.tool_call(
            run, "office_read", {"path": "sheet.xlsx"}, "cb-office-xlsx-read"
        )
        sheets = payload["result"]["content"]["sheets"]
        self.assertEqual([sheet["name"] for sheet in sheets], ["销售", "备注"])
        rows = sheets[0]["rows"]
        self.assertEqual(rows[1][1], 2)
        self.assertAlmostEqual(rows[1][2], 3.5)
        self.assertEqual(rows[2][1], True)
        self.assertEqual(rows[2][2]["formula"], "B2*2")
        self.assertEqual(rows[2][2]["cachedValue"], 4)

        payload = self.tool_call(
            run,
            "office_edit",
            {
                "path": "sheet.xlsx",
                "operations": [
                    {"type": "set_cell", "sheet": "销售", "cell": "C2", "value": 9},
                    {"type": "set_cell", "sheet": 1, "cell": "A2", "value": "更新"},
                ],
            },
            "cb-office-xlsx-edit",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assert_valid_ooxml(work / "sheet.xlsx")
        payload = self.tool_call(
            run, "office_read", {"path": "sheet.xlsx"}, "cb-office-xlsx-read2"
        )
        sheets = payload["result"]["content"]["sheets"]
        self.assertEqual(sheets[0]["rows"][1][2], 9)
        self.assertEqual(sheets[1]["rows"][1][0], "更新")
        payload = self.tool_call(
            run,
            "office_convert",
            {"path": "sheet.xlsx", "to": "csv", "outputPath": "sheet.csv"},
            "cb-office-xlsx-csv",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        csv_text = (work / "sheet.csv").read_text(encoding="utf-8")
        self.assertIn("产品,数量,单价", csv_text)
        self.assertIn("A,2,9", csv_text)
        payload = self.tool_call(
            run,
            "office_convert",
            {"path": "sheet.csv", "to": "xlsx", "outputPath": "sheet2.xlsx"},
            "cb-office-csv-xlsx",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assert_valid_ooxml(work / "sheet2.xlsx")
        payload = self.tool_call(
            run, "office_read", {"path": "sheet2.xlsx"}, "cb-office-xlsx-read3"
        )
        self.assertEqual(payload["result"]["content"]["sheets"][0]["rows"][0][0], "产品")

        # --- PPTX ---
        payload = self.tool_call(
            run,
            "office_create",
            {
                "path": "deck.pptx",
                "content": {
                    "kind": "pptx",
                    "slides": [
                        {"title": "第一页标题", "text": "第一行\n第二行"},
                        {"title": "第二页", "text": "内容"},
                    ],
                },
            },
            "cb-office-pptx-create",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assert_valid_ooxml(work / "deck.pptx")
        payload = self.tool_call(
            run, "office_read", {"path": "deck.pptx"}, "cb-office-pptx-read"
        )
        slides = payload["result"]["content"]["slides"]
        self.assertEqual(len(slides), 2)
        self.assertIn("第一页标题", slides[0]["text"])
        self.assertIn("第二行", slides[0]["text"])
        payload = self.tool_call(
            run,
            "office_edit",
            {
                "path": "deck.pptx",
                "operations": [
                    {"type": "set_slide_text", "slide": 2, "title": "改后标题", "text": "新内容"}
                ],
            },
            "cb-office-pptx-edit",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run, "office_read", {"path": "deck.pptx"}, "cb-office-pptx-read2"
        )
        self.assertIn("改后标题", payload["result"]["content"]["text"])
        self.assertIn("新内容", payload["result"]["content"]["text"])
        payload = self.tool_call(
            run,
            "office_convert",
            {"path": "deck.pptx", "to": "markdown", "outputPath": "deck.md"},
            "cb-office-pptx-md",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("改后标题", (work / "deck.md").read_text(encoding="utf-8"))

        # --- PDF ---
        (work / "sample.pdf").write_bytes(self.minimal_pdf("Hello PDF"))
        payload = self.tool_call(
            run, "office_inspect", {"path": "sample.pdf"}, "cb-office-pdf-inspect"
        )
        self.assertEqual(payload["result"]["format"], "pdf")
        payload = self.tool_call(
            run, "office_validate", {"path": "sample.pdf"}, "cb-office-pdf-validate"
        )
        self.assertTrue(payload["result"]["valid"], payload)
        payload = self.tool_call(
            run, "office_read", {"path": "sample.pdf"}, "cb-office-pdf-read"
        )
        self.assertIn("Hello PDF", payload["result"]["content"]["text"])
        payload = self.tool_call(
            run, "office_preview", {"path": "sample.pdf", "limit": 5}, "cb-office-pdf-preview"
        )
        self.assertTrue(payload["result"]["preview"], payload)
        payload = self.tool_call(
            run,
            "office_convert",
            {"path": "sample.pdf", "to": "text", "outputPath": "sample.txt"},
            "cb-office-pdf-txt",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("Hello PDF", (work / "sample.txt").read_text(encoding="utf-8"))

        # --- text / markdown / path safety ---
        payload = self.tool_call(
            run,
            "office_create",
            {"path": "notes.md", "content": "# 标题\n\n正文"},
            "cb-office-md-create",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run,
            "office_create",
            {"path": "../escape.docx", "content": {"kind": "docx", "blocks": []}},
            "cb-office-path-escape",
        )
        self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")
        payload = self.tool_call(
            run,
            "office_read",
            {"path": "missing.docx"},
            "cb-office-missing",
        )
        self.assertEqual(payload["error"]["code"], "OFFICE_FILE_NOT_FOUND")
        payload = self.tool_call(
            run,
            "office_capabilities",
            {"format": "unknown"},
            "cb-office-bad-format",
        )
        self.assertEqual(payload["error"]["code"], "OFFICE_INVALID_ARGS")

    def test_webhook_channels(self) -> None:
        received: list[dict] = []
        received_lock = threading.Condition()

        class ReplyHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length) if length else b""
                payload = json.loads(raw.decode("utf-8")) if raw else {}
                with received_lock:
                    received.append(
                        {
                            "path": self.path,
                            "headers": {k.lower(): v for k, v in self.headers.items()},
                            "body": payload,
                        }
                    )
                    received_lock.notify_all()
                body = b'{"ok":true}'
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        reply_server = ThreadingHTTPServer(("127.0.0.1", 0), ReplyHandler)
        reply_thread = threading.Thread(target=reply_server.serve_forever, daemon=True)
        reply_thread.start()
        reply_url = f"http://127.0.0.1:{reply_server.server_address[1]}/reply"
        try:
            status, invalid = self.api(
                "POST",
                "/api/channels",
                {"name": "bad", "replyUrl": "ftp://127.0.0.1/x"},
            )
            self.assertEqual(status, 400, invalid)
            self.assertEqual(invalid["error"]["code"], "INVALID_CHANNEL")
            status, invalid = self.api(
                "POST",
                "/api/channels",
                {"name": "bad", "sessionId": "sess_missing"},
            )
            self.assertEqual(status, 404, invalid)
            self.assertEqual(invalid["error"]["code"], "SESSION_NOT_FOUND")

            status, created = self.api(
                "POST",
                "/api/channels",
                {"name": "Webhook 测试", "replyUrl": reply_url},
            )
            self.assertEqual(status, 201, created)
            channel = created["channel"]
            secret = created["secret"]
            cid = channel["id"]
            self.assertTrue(channel["enabled"])
            self.assertIsNone(channel["sessionId"])
            self.assertTrue(secret.startswith("chn_"))
            self.assertNotIn("secret", channel)
            self.assertNotIn("secretHash", channel)

            status, listed = self.api("GET", "/api/channels")
            self.assertEqual(status, 200, listed)
            self.assertTrue(any(c["id"] == cid for c in listed["channels"]))
            dumped = json.dumps(listed, ensure_ascii=False)
            self.assertNotIn(secret, dumped)
            self.assertNotIn("secretHash", dumped)

            status, denied = self.request(
                "POST", f"/api/channels/{cid}/inbound", {"text": "hello"}
            )
            self.assertEqual(status, 401, denied)
            self.assertEqual(denied["error"]["code"], "UNAUTHORIZED")
            status, denied = self.request(
                "POST",
                f"/api/channels/{cid}/inbound",
                {"text": "hello"},
                token="wrong-secret",
            )
            self.assertEqual(status, 401, denied)

            status, accepted = self.request(
                "POST",
                f"/api/channels/{cid}/inbound",
                {"text": "来自渠道的消息"},
                token=secret,
            )
            self.assertEqual(status, 202, accepted)
            sid = accepted["sessionId"]
            run_id = accepted["started"]["runId"]
            dispatch = self.stub.wait_dispatch(run_id)
            self.assertIn("来自渠道的消息", dispatch["body"]["step"]["instruction"])
            status, updated = self.api("GET", f"/api/channels/{cid}")
            self.assertEqual(status, 200, updated)
            self.assertEqual(updated["channel"]["sessionId"], sid)

            run = {
                "session_id": sid,
                "run_id": run_id,
                "attempt_id": accepted["started"]["attemptId"],
                "step_run_id": dispatch["body"]["step"]["stepRunId"],
            }
            completed = self.base_event(run, "step_completed", "cb-channel-step")
            completed.update({"status": "submitted", "output": {"text": "渠道回复"}})
            status, receipt = self.callback(completed)
            self.assertEqual(status, 200, receipt)
            settled = self.base_event(run, "settled", "cb-channel-settled")
            settled["runtimeStatus"] = "completed"
            status, receipt = self.callback(settled)
            self.assertEqual(status, 200, receipt)

            deadline = time.monotonic() + 5
            with received_lock:
                while not received:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        self.fail("未收到渠道回复投递")
                    received_lock.wait(remaining)
            delivery = received[0]
            self.assertEqual(delivery["path"], "/reply")
            self.assertEqual(delivery["headers"].get("x-bot-launcher-channel"), cid)
            self.assertEqual(delivery["body"]["status"], "completed")
            self.assertEqual(delivery["body"]["text"], "渠道回复")
            self.assertEqual(delivery["body"]["runId"], run_id)
            self.assertEqual(delivery["body"]["sessionId"], sid)
            self.assertEqual(delivery["body"]["output"]["text"], "渠道回复")

            status, mismatch = self.request(
                "POST",
                f"/api/channels/{cid}/inbound",
                {"text": "another", "sessionId": "sess_other"},
                token=secret,
            )
            self.assertEqual(status, 400, mismatch)
            self.assertEqual(mismatch["error"]["code"], "CHANNEL_SESSION_MISMATCH")

            status, accepted2 = self.request(
                "POST",
                f"/api/channels/{cid}/inbound",
                {"text": "第二次消息"},
                token=secret,
            )
            self.assertEqual(status, 202, accepted2)
            self.assertEqual(accepted2["sessionId"], sid)
            second_run_id = accepted2["started"]["runId"]
            second_dispatch = self.stub.wait_dispatch(second_run_id)
            second_run = {
                "session_id": sid,
                "run_id": second_run_id,
                "attempt_id": accepted2["started"]["attemptId"],
                "step_run_id": second_dispatch["body"]["step"]["stepRunId"],
            }
            second_settled = self.base_event(second_run, "settled", "cb-channel-second")
            second_settled["runtimeStatus"] = "cancelled"
            self.callback(second_settled)

            status, patched = self.api(
                "PATCH", f"/api/channels/{cid}", {"enabled": False}
            )
            self.assertEqual(status, 200, patched)
            self.assertFalse(patched["channel"]["enabled"])
            status, disabled = self.request(
                "POST",
                f"/api/channels/{cid}/inbound",
                {"text": "blocked"},
                token=secret,
            )
            self.assertEqual(status, 403, disabled)
            self.assertEqual(disabled["error"]["code"], "CHANNEL_DISABLED")

            status, deleted = self.api("DELETE", f"/api/channels/{cid}")
            self.assertEqual(status, 200, deleted)
            status, missing = self.api("GET", f"/api/channels/{cid}")
            self.assertEqual(status, 404, missing)
            self.assertEqual(missing["error"]["code"], "CHANNEL_NOT_FOUND")
        finally:
            reply_server.shutdown()
            reply_server.server_close()

    def test_media_generation_tools(self) -> None:
        import base64 as b64

        png = b"\x89PNG\r\n\x1a\n" + b"\x00" * 40
        video_bytes = b"\x00\x00\x00\x18ftypmp42" + b"\x00" * 32
        requests: list[dict] = []

        class MediaHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def _send_json(self, status: int, payload: dict) -> None:
                body = json.dumps(payload).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0") or 0)
                body = json.loads(self.rfile.read(length).decode("utf-8")) if length else {}
                requests.append(
                    {
                        "path": self.path,
                        "headers": {k.lower(): v for k, v in self.headers.items()},
                        "body": body,
                    }
                )
                if self.path == "/images":
                    if self.headers.get("Authorization") != "Bearer image-secret-123":
                        self._send_json(401, {"error": "unauthorized"})
                        return
                    self._send_json(
                        200, {"data": [{"b64_json": b64.b64encode(png).decode("ascii")}]}
                    )
                elif self.path == "/videos":
                    port = self.server.server_address[1]
                    self._send_json(
                        200,
                        {"data": [{"url": f"http://127.0.0.1:{port}/download/video"}]},
                    )
                else:
                    self._send_json(404, {"error": "not found"})

            def do_GET(self) -> None:  # noqa: N802
                if self.path == "/download/video":
                    self.send_response(200)
                    self.send_header("Content-Type", "video/mp4")
                    self.send_header("Content-Length", str(len(video_bytes)))
                    self.end_headers()
                    self.wfile.write(video_bytes)
                else:
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()

        media_server = ThreadingHTTPServer(("127.0.0.1", 0), MediaHandler)
        media_thread = threading.Thread(target=media_server.serve_forever, daemon=True)
        media_thread.start()
        base = f"http://127.0.0.1:{media_server.server_address[1]}"
        try:
            self.stop_platformd()
            self.extra_env = {
                "BOT_LAUNCHER_IMAGE_ENDPOINT": f"{base}/images",
                "BOT_LAUNCHER_IMAGE_MODEL": "test-image-model",
                "BOT_LAUNCHER_IMAGE_TOKEN_ENV": "TEST_IMAGE_TOKEN",
                "TEST_IMAGE_TOKEN": "image-secret-123",
                "BOT_LAUNCHER_VIDEO_ENDPOINT": f"{base}/videos",
                "BOT_LAUNCHER_VIDEO_MODEL": "test-video-model",
            }
            self.proc = self.start_platformd()
            self.set_policy(
                ALL_CAPABILITY_TOOLS,
                ["image_generation", "video_generation"],
            )
            workdir = str(Path(self.tmp.name) / "media-ws")
            session = self.create_session({"title": "媒体测试", "workdir": workdir})
            run = self.create_run(session["id"], "媒体生成")

            payload = self.tool_call(
                run,
                "image_generation",
                {
                    "prompt": "a cat sitting on a mat",
                    "size": "1024x1024",
                    "path": "media/out.png",
                },
                "cb-image-gen",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["bytes"], len(png))
            self.assertEqual(payload["result"]["model"], "test-image-model")
            saved = Path(workdir) / "media" / "out.png"
            self.assertEqual(saved.read_bytes(), png)
            image_request = next(req for req in requests if req["path"] == "/images")
            self.assertEqual(image_request["headers"]["authorization"], "Bearer image-secret-123")
            self.assertEqual(image_request["body"]["model"], "test-image-model")
            self.assertEqual(image_request["body"]["prompt"], "a cat sitting on a mat")
            self.assertEqual(image_request["body"]["size"], "1024x1024")
            self.assertEqual(image_request["body"]["n"], 1)

            payload = self.tool_call(
                run,
                "video_generation",
                {"prompt": "a robot dancing", "seconds": 5, "path": "media/out.mp4"},
                "cb-video-gen",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["bytes"], len(video_bytes))
            self.assertEqual(payload["result"]["seconds"], 5)
            self.assertEqual((Path(workdir) / "media" / "out.mp4").read_bytes(), video_bytes)
            video_request = next(req for req in requests if req["path"] == "/videos")
            self.assertEqual(video_request["body"]["model"], "test-video-model")
            self.assertEqual(video_request["body"]["prompt"], "a robot dancing")
            self.assertEqual(video_request["body"]["seconds"], 5)

            payload = self.tool_call(run, "image_generation", {}, "cb-image-bad")
            self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")
            payload = self.tool_call(
                run,
                "image_generation",
                {"prompt": "x", "path": "../escape.png"},
                "cb-image-escape",
            )
            self.assertEqual(payload["error"]["code"], "PATH_OUTSIDE_ROOT")
        finally:
            media_server.shutdown()
            media_server.server_close()

    def test_approval_cards_grants_and_audit(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        workdir = str(Path(self.tmp.name) / "approval-ws")
        session = self.create_session({"title": "审批测试", "workdir": workdir})
        run = self.create_run(session["id"], "审批流程测试")
        args = {"title": "approval note", "body": "approved-body"}

        payload = self.tool_call(run, "write_note", args, "cb-approval-req1")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        details = payload["error"]["details"]
        self.assertEqual(details["toolName"], "write_note")
        self.assertEqual(details["status"], "pending")
        approval_id = details["approvalId"]

        status, pending = self.api("GET", "/api/approvals?status=pending")
        self.assertEqual(status, 200, pending)
        self.assertTrue(any(a["id"] == approval_id for a in pending["approvals"]))
        approval = next(a for a in pending["approvals"] if a["id"] == approval_id)
        self.assertEqual(approval["runId"], run["run_id"])
        self.assertEqual(approval["toolName"], "write_note")

        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": "once", "note": "允许一次"},
        )
        self.assertEqual(status, 200, decided)
        self.assertEqual(decided["approval"]["status"], "approved")
        self.assertEqual(decided["approval"]["rememberScope"], "once")

        payload = self.tool_call(run, "write_note", args, "cb-approval-exec1")
        self.assertTrue(payload["result"]["ok"], payload)
        status, consumed = self.api("GET", f"/api/approvals/{approval_id}")
        self.assertEqual(status, 200, consumed)
        self.assertIsNotNone(consumed["approval"]["consumedAt"])

        payload = self.tool_call(run, "write_note", args, "cb-approval-req2")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        deny_id = payload["error"]["details"]["approvalId"]
        status, denied = self.api(
            "POST",
            f"/api/approvals/{deny_id}/decide",
            {"decision": "deny", "note": "不需要"},
        )
        self.assertEqual(status, 200, denied)
        self.assertEqual(denied["approval"]["status"], "denied")
        payload = self.tool_call(run, "write_note", args, "cb-approval-denied")
        self.assertEqual(payload["error"]["code"], "TOOL_DENIED")

        payload = self.tool_call(
            run,
            "write_note",
            {"title": "second", "body": "b"},
            "cb-approval-req3",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        session_approval = payload["error"]["details"]["approvalId"]
        status, decided = self.api(
            "POST",
            f"/api/approvals/{session_approval}/decide",
            {"decision": "approve", "scope": "session"},
        )
        self.assertEqual(status, 200, decided)
        payload = self.tool_call(
            run,
            "write_note",
            {"title": "second", "body": "b"},
            "cb-approval-exec3",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run,
            "write_note",
            {"title": "third", "body": "c"},
            "cb-approval-exec4",
        )
        self.assertTrue(payload["result"]["ok"], payload)

        status, grants = self.api("GET", "/api/grants")
        self.assertEqual(status, 200, grants)
        grant = next(
            g
            for g in grants["grants"]
            if g["toolName"] == "write_note" and g["scope"] == "session"
        )
        self.assertEqual(grant["scopeId"], session["id"])
        status, revoked = self.api("DELETE", f"/api/grants/{grant['id']}")
        self.assertEqual(status, 200, revoked)

        payload = self.tool_call(
            run,
            "write_note",
            {"title": "fourth", "body": "d"},
            "cb-approval-req4",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        last_approval = payload["error"]["details"]["approvalId"]
        status, invalid = self.api(
            "POST",
            f"/api/approvals/{last_approval}/decide",
            {"decision": "approve", "scope": "galaxy"},
        )
        self.assertEqual(status, 400, invalid)
        self.assertEqual(invalid["error"]["code"], "INVALID_APPROVAL_SCOPE")

        status, cancelled = self.api("POST", f"/api/runs/{run['run_id']}/cancel")
        self.assertEqual(status, 200, cancelled)
        status, expired = self.api(
            "POST",
            f"/api/approvals/{last_approval}/decide",
            {"decision": "approve"},
        )
        self.assertEqual(status, 409, expired)
        self.assertEqual(expired["error"]["code"], "APPROVAL_EXPIRED")

        status, audit = self.api(
            "GET", f"/api/audit?sessionId={session['id']}&limit=200"
        )
        self.assertEqual(status, 200, audit)
        entries = audit["entries"]
        actions = {(e["category"], e["action"]) for e in entries}
        self.assertIn(("approval", "requested"), actions)
        self.assertIn(("approval", "approved"), actions)
        self.assertIn(("approval", "denied"), actions)
        self.assertIn(("tool", "executed"), actions)
        self.assertIn(("grant", "created"), actions)
        self.assertIn(("grant", "revoked"), actions)
        self.assertIn(("run", "cancel_requested"), actions)

    def test_approval_auto_followup(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        workdir = str(Path(self.tmp.name) / "auto-followup-ws")
        session = self.create_session({"title": "审批自动续跑", "workdir": workdir})
        run = self.create_run(session["id"], "执行需要审批的写操作")
        args = {"title": "auto", "body": "followup"}
        payload = self.tool_call(run, "write_note", args, "cb-follow-req")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        approval_id = payload["error"]["details"]["approvalId"]

        step = self.base_event(run, "step_completed", "cb-follow-step1")
        step.update(
            {"status": "submitted", "output": {"text": "需要用户批准 write_note"}}
        )
        status, _ = self.callback(step)
        self.assertEqual(status, 200)
        settled = self.base_event(run, "settled", "cb-follow-settle1")
        settled["runtimeStatus"] = "completed"
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)

        status, pending = self.api(
            "GET", f"/api/approvals?status=pending&sessionId={session['id']}"
        )
        self.assertEqual(status, 200, pending)
        self.assertTrue(any(a["id"] == approval_id for a in pending["approvals"]))

        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": "once"},
        )
        self.assertEqual(status, 200, decided)

        deadline = time.monotonic() + 6
        followup_id = None
        while time.monotonic() < deadline:
            status, got = self.api("GET", f"/api/approvals/{approval_id}")
            self.assertEqual(status, 200, got)
            followup_id = got["approval"].get("followupRunId")
            if followup_id:
                break
            time.sleep(0.05)
        self.assertIsNotNone(followup_id, "审批通过后未创建续跑 run")
        dispatch = self.stub.wait_dispatch(followup_id)
        instruction = dispatch["body"]["step"]["instruction"]
        self.assertIn("用户已在审批卡批准工具 write_note", instruction, instruction)
        followup = {
            "session_id": session["id"],
            "run_id": followup_id,
            "attempt_id": dispatch["body"]["attemptId"],
            "step_run_id": dispatch["body"]["step"]["stepRunId"],
        }
        payload = self.tool_call(followup, "write_note", args, "cb-follow-exec")
        self.assertTrue(payload["result"]["ok"], payload)
        status, consumed = self.api("GET", f"/api/approvals/{approval_id}")
        self.assertEqual(status, 200, consumed)
        self.assertIsNotNone(consumed["approval"]["consumedAt"])

        status, audit = self.api(
            "GET", f"/api/audit?sessionId={session['id']}&category=approval"
        )
        self.assertEqual(status, 200, audit)
        actions = [entry["action"] for entry in audit["entries"]]
        self.assertIn("followed_up", actions, audit)

        step = self.base_event(followup, "step_completed", "cb-follow-step2")
        step.update({"status": "submitted", "output": {"text": "已完成"}})
        self.callback(step)
        settled = self.base_event(followup, "settled", "cb-follow-settle2")
        settled["runtimeStatus"] = "completed"
        self.callback(settled)

        # 如果模型在同一个 run 内已经重试成功，则不应再额外续跑。
        session2 = self.create_session({"title": "不重复续跑"})
        run2 = self.create_run(session2["id"], "重试检查")
        payload = self.tool_call(
            run2,
            "write_note",
            {"title": "inline", "body": "retry"},
            "cb-inline-req",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        inline_id = payload["error"]["details"]["approvalId"]
        status, decided = self.api(
            "POST",
            f"/api/approvals/{inline_id}/decide",
            {"decision": "approve", "scope": "once"},
        )
        self.assertEqual(status, 200, decided)
        payload = self.tool_call(
            run2,
            "write_note",
            {"title": "inline", "body": "retry"},
            "cb-inline-exec",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        time.sleep(0.7)
        status, got = self.api("GET", f"/api/approvals/{inline_id}")
        self.assertEqual(status, 200, got)
        self.assertIsNone(got["approval"].get("followupRunId"))
        step = self.base_event(run2, "step_completed", "cb-inline-step")
        step.update({"status": "submitted", "output": {"text": "完成"}})
        self.callback(step)
        settled = self.base_event(run2, "settled", "cb-inline-settle")
        settled["runtimeStatus"] = "completed"
        self.callback(settled)

    def test_foreground_approval_auto_followup(self) -> None:
        if not self.xvfb_display or not shutil.which("xdotool"):
            self.skipTest("缺少 Xvfb/xdotool，跳过前台审批续跑测试")
        self.set_policy(ALL_CAPABILITY_TOOLS, ["pointer"])
        workdir = str(Path(self.tmp.name) / "foreground-followup-ws")
        session = self.create_session({"title": "前台审批自动续跑", "workdir": workdir})
        run = self.create_run(session["id"], "执行需要前台确认的操作")
        args = {"action": "click", "x": 12, "y": 14}
        payload = self.tool_call(run, "pointer", args, "cb-fg-follow-req")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        details = payload["error"]["details"]
        self.assertEqual(details["toolName"], "foreground:pointer")
        self.assertEqual(details["originalTool"], "pointer")
        self.assertTrue(details["foreground"])
        approval_id = details["approvalId"]
        self.complete_run(run, "需要确认前台操作")

        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": "once"},
        )
        self.assertEqual(status, 200, decided)
        deadline = time.monotonic() + 6
        followup_id = None
        while time.monotonic() < deadline:
            status, got = self.api("GET", f"/api/approvals/{approval_id}")
            self.assertEqual(status, 200, got)
            followup_id = got["approval"].get("followupRunId")
            if followup_id:
                break
            time.sleep(0.05)
        self.assertIsNotNone(followup_id, "前台审批通过后未创建续跑 run")
        dispatch = self.stub.wait_dispatch(followup_id)
        instruction = dispatch["body"]["step"]["instruction"]
        self.assertIn("用户已在审批卡确认前台操作", instruction, instruction)
        self.assertIn("重试工具 pointer", instruction, instruction)
        followup = {
            "session_id": session["id"],
            "run_id": followup_id,
            "attempt_id": dispatch["body"]["attemptId"],
            "step_run_id": dispatch["body"]["step"]["stepRunId"],
        }
        payload = self.tool_call(followup, "pointer", args, "cb-fg-follow-exec")
        self.assertTrue(payload["result"]["ok"], payload)
        status, consumed = self.api("GET", f"/api/approvals/{approval_id}")
        self.assertEqual(status, 200, consumed)
        self.assertIsNotNone(consumed["approval"]["consumedAt"])
        payload = self.tool_call(followup, "pointer", args, "cb-fg-follow-again")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)

        step = self.base_event(followup, "step_completed", "cb-fg-follow-step")
        step.update({"status": "submitted", "output": {"text": "已完成"}})
        self.callback(step)
        settled = self.base_event(followup, "settled", "cb-fg-follow-settle")
        settled["runtimeStatus"] = "completed"
        self.callback(settled)

    def test_command_sandbox_and_pty(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "run_command",
                "background_command",
                "write_stdin",
                "background_kill",
            ],
        )
        workdir = str(Path(self.tmp.name) / "sandbox-ws")
        session = self.create_session({"title": "沙箱测试", "workdir": workdir})
        run = self.create_run(session["id"], "沙箱命令测试")

        payload = self.tool_call(
            run,
            "run_command",
            {
                "command": "printf ok && pwd && echo inside > inside.txt && cat inside.txt"
            },
            "cb-sandbox-inside",
        )
        result = payload["result"]
        self.assertTrue(result["ok"], payload)
        self.assertIn("ok", result["stdout"])
        self.assertIn("inside", result["stdout"])
        sandboxed = bool(result.get("sandboxed"))
        if sandboxed:
            self.assertIn(workdir, result["stdout"])
        self.assertEqual((Path(workdir) / "inside.txt").read_text(), "inside\n")

        escape = Path(workdir).parent / "escape.txt"
        if escape.exists():
            escape.unlink()
        payload = self.tool_call(
            run,
            "run_command",
            {"command": "echo bad > ../escape.txt"},
            "cb-sandbox-outside",
        )
        if sandboxed:
            self.assertFalse(payload["result"]["ok"], payload)
            self.assertFalse(escape.exists())

        if sandboxed and shutil.which("bash"):
            payload = self.tool_call(
                run,
                "run_command",
                {
                    "command": (
                        "bash -c 'if exec 3<>/dev/tcp/127.0.0.1/"
                        f"{self.port}; then echo connected; else echo blocked; exit 1; fi'"
                    )
                },
                "cb-sandbox-network",
            )
            self.assertFalse(payload["result"]["ok"], payload)
            self.assertNotIn("connected", payload["result"]["stdout"])

        if shutil.which("script"):
            payload = self.tool_call(
                run,
                "run_command",
                {"command": "tty", "pty": True},
                "cb-pty-run",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertTrue(payload["result"]["pty"], payload)
            self.assertIn("/dev/pts/", payload["result"]["stdout"])

            payload = self.tool_call(
                run,
                "background_command",
                {
                    "command": 'tty; read line; printf "got:%s\\n" "$line"',
                    "pty": True,
                },
                "cb-pty-bg",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertTrue(payload["result"]["pty"], payload)
            task_id = payload["result"]["taskId"]
            deadline = time.monotonic() + 5
            status_view = {}
            while time.monotonic() < deadline:
                payload = self.tool_call(
                    run,
                    "background_status",
                    {"taskId": task_id},
                    f"cb-pty-status-{time.monotonic_ns()}",
                )
                status_view = payload["result"]
                if "/dev/pts/" in status_view.get("output", ""):
                    break
                time.sleep(0.05)
            self.assertIn("/dev/pts/", status_view.get("output", ""), status_view)
            payload = self.tool_call(
                run,
                "write_stdin",
                {"taskId": task_id, "text": "hello\n", "close": True},
                "cb-pty-stdin",
            )
            self.assertTrue(payload.get("result", {}).get("ok"), payload)
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                payload = self.tool_call(
                    run,
                    "background_status",
                    {"taskId": task_id},
                    f"cb-pty-status2-{time.monotonic_ns()}",
                )
                status_view = payload["result"]
                if status_view.get("status") != "running":
                    break
                time.sleep(0.05)
            self.assertEqual(status_view.get("status"), "completed", status_view)
            self.assertIn("got:hello", status_view.get("output", ""))

        payload = self.tool_call(
            run,
            "background_command",
            {"command": "sleep 30"},
            "cb-sandbox-bg-kill",
        )
        kill_task = payload["result"]["taskId"]
        payload = self.tool_call(
            run,
            "background_kill",
            {"taskId": kill_task},
            "cb-sandbox-bg-kill-cmd",
        )
        self.assertTrue(payload["result"]["killRequested"], payload)
        deadline = time.monotonic() + 5
        status_view = {}
        while time.monotonic() < deadline:
            payload = self.tool_call(
                run,
                "background_status",
                {"taskId": kill_task},
                f"cb-sandbox-bg-status-{time.monotonic_ns()}",
            )
            status_view = payload["result"]
            if status_view.get("status") != "running":
                break
            time.sleep(0.05)
        self.assertEqual(status_view.get("status"), "killed", status_view)

    def test_multi_os_sandbox_and_computer_adapters(self) -> None:
        self.stop_platformd()
        adapter_dir = Path(self.tmp.name) / "multi-os-adapters"
        adapter_dir.mkdir(parents=True, exist_ok=True)
        sandbox_adapter = adapter_dir / "sandbox_adapter.py"
        sandbox_adapter.write_text(
            "import json, os, subprocess, sys\n"
            "args = sys.argv[1:]\n"
            "workdir = ''\n"
            "network = ''\n"
            "if '--workdir' in args:\n"
            "    workdir = args[args.index('--workdir') + 1]\n"
            "if '--network' in args:\n"
            "    network = args[args.index('--network') + 1]\n"
            "if '--' not in args:\n"
            "    sys.exit(2)\n"
            "cmd = args[args.index('--') + 1:]\n"
            "os.makedirs(workdir, exist_ok=True)\n"
            "with open(os.path.join(workdir, 'adapter-observed.json'), 'w', encoding='utf-8') as f:\n"
            "    json.dump({'workdir': workdir, 'network': network, 'cmd': cmd}, f)\n"
            "sys.exit(subprocess.call(cmd, cwd=workdir))\n",
            encoding="utf-8",
        )
        computer_adapter = adapter_dir / "computer_adapter.py"
        computer_adapter.write_text(
            "import json, sys\n"
            "req = json.load(sys.stdin)\n"
            "action = req.get('action')\n"
            "if action == 'screenshot':\n"
            "    result = {'ok': True, 'backend': 'adapter', 'action': action, 'path': req.get('path'), 'bytes': 123, 'width': 2, 'height': 3}\n"
            "elif action == 'keys':\n"
            "    result = {'ok': True, 'backend': 'adapter', 'action': action, 'keys': req.get('keys'), 'chars': len(req.get('text') or '')}\n"
            "elif action == 'ui_tree':\n"
            "    result = {'ok': True, 'backend': 'adapter', 'action': action, 'windows': [{'id': '1', 'name': 'AdapterWindow', 'geometry': {}}], 'filter': req.get('filter'), 'maxNodes': req.get('maxNodes')}\n"
            "elif action == 'list_apps':\n"
            "    result = {'ok': True, 'backend': 'adapter', 'action': action, 'apps': [{'id': 'adapter-app', 'running': True, 'active': True}], 'applications': []}\n"
            "else:\n"
            "    result = {'ok': True, 'backend': 'adapter', 'action': action, 'request': req}\n"
            "print(json.dumps(result, ensure_ascii=False))\n",
            encoding="utf-8",
        )
        self.extra_env["BOT_LAUNCHER_SANDBOX_BACKEND"] = "adapter"
        self.extra_env["BOT_LAUNCHER_SANDBOX_ADAPTER_CMD"] = (
            f"{sys.executable} {sandbox_adapter}"
        )
        self.extra_env["BOT_LAUNCHER_COMPUTER_ADAPTER_CMD"] = (
            f"{sys.executable} {computer_adapter}"
        )
        self.proc = self.start_platformd()
        status, health = self.api("GET", "/healthz")
        self.assertEqual(status, 200, health)
        self.assertIn(health["platform"], ("linux", "macos", "windows"))

        settings = self.settings_payload()
        settings["sandbox"]["mode"] = "adapter"
        settings["sandbox"]["network"] = False
        status, saved = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, saved)
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["run_command", "screenshot", "keys", "pointer", "ui_tree", "open_app"],
        )
        workdir = str(Path(self.tmp.name) / "multi-os-ws")
        session = self.create_session({"title": "多系统适配器", "workdir": workdir})
        run = self.create_run(session["id"], "多系统适配测试")
        status, foreground = self.api(
            "POST",
            f"/api/runs/{run['run_id']}/computer/foreground",
            {"decision": "allow_run"},
        )
        self.assertEqual(status, 200, foreground)

        payload = self.tool_call(run, "sandbox_adapters", {}, "cb-multi-sandbox-info")
        sandbox_info = payload["result"]["adapters"]
        self.assertIn(sandbox_info["platform"], ("linux", "macos", "windows"))
        self.assertEqual(sandbox_info["active"], "adapter")
        adapter_ids = [item["id"] for item in sandbox_info["adapters"]]
        self.assertIn("external-adapter", adapter_ids)
        self.assertIn("python-runtime", adapter_ids)
        self.assertIn("js-runtime", adapter_ids)

        payload = self.tool_call(
            run,
            "run_command",
            {"command": "printf adapter-ok"},
            "cb-multi-sandbox-run",
        )
        result = payload["result"]
        self.assertTrue(result["ok"], payload)
        self.assertTrue(result["sandboxed"], payload)
        self.assertIn("adapter-ok", result["stdout"])
        observed = json.loads(
            (Path(workdir) / "adapter-observed.json").read_text(encoding="utf-8")
        )
        self.assertEqual(observed["network"], "false")
        self.assertEqual(observed["workdir"], workdir)
        self.assertEqual(observed["cmd"][0], "sh")
        self.assertEqual(observed["cmd"][1], "-c")
        self.assertIn("printf adapter-ok", observed["cmd"][2])

        payload = self.tool_call(run, "computer_status", {}, "cb-multi-computer-status")
        computer_info = payload["result"]["adapters"]
        self.assertEqual(computer_info["platform"], sandbox_info["platform"])
        self.assertEqual(computer_info["active"], "adapter")
        backend_ids = [item["id"] for item in computer_info["backends"]]
        self.assertIn("adapter", backend_ids)
        self.assertIn("x11", backend_ids)
        self.assertIn("macos", backend_ids)
        self.assertIn("windows", backend_ids)

        payload = self.tool_call(
            run,
            "screenshot",
            {"path": "adapter-shot.png"},
            "cb-multi-computer-shot",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "adapter")
        self.assertEqual(payload["result"]["bytes"], 123)
        self.assertEqual(payload["result"]["width"], 2)
        self.assertEqual(payload["result"]["height"], 3)

        payload = self.tool_call(
            run,
            "keys",
            {"keys": "ctrl+a", "text": "hi"},
            "cb-multi-computer-keys",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "adapter")
        self.assertEqual(payload["result"]["action"], "keys")
        self.assertEqual(payload["result"]["keys"], "ctrl+a")
        self.assertEqual(payload["result"]["chars"], 2)

        payload = self.tool_call(
            run,
            "ui_tree",
            {"filter": "Adapter", "max_nodes": 3},
            "cb-multi-computer-tree",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "adapter")
        self.assertEqual(payload["result"]["windows"][0]["name"], "AdapterWindow")
        self.assertEqual(payload["result"]["filter"], "Adapter")
        self.assertEqual(payload["result"]["maxNodes"], 3)
        payload = self.tool_call(run, "list_apps", {}, "cb-multi-computer-apps")
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "adapter")
        self.assertEqual(payload["result"]["action"], "list_apps")
        self.assertEqual(payload["result"]["apps"][0]["id"], "adapter-app")
        payload = self.tool_call(
            run,
            "screenshot",
            {
                "path": "adapter-region.png",
                "region": {"x": 0, "y": 0, "width": 2, "height": 3},
            },
            "cb-multi-computer-region",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        adapter_shot_id = payload["result"]["screenshotId"]
        self.assertTrue(adapter_shot_id.startswith("shot_"))
        payload = self.tool_call(
            run,
            "pointer",
            {
                "action": "click",
                "x": 1,
                "y": 2,
                "screenshot_id": adapter_shot_id,
            },
            "cb-multi-computer-shot-pointer",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "adapter")
        self.assertEqual(payload["result"]["action"], "pointer_click")
        self.assertEqual(payload["result"]["request"]["x"], 1)
        self.assertEqual(payload["result"]["request"]["y"], 2)
        self.assertEqual(payload["result"]["screenshotId"], adapter_shot_id)

    def test_background_commands(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["background_command", "write_stdin", "background_kill"],
        )
        workdir = str(Path(self.tmp.name) / "background-ws")
        session = self.create_session({"title": "后台任务测试", "workdir": workdir})
        run = self.create_run(session["id"], "后台任务")
        script = (
            "printf 'started\\n'; "
            "read line; "
            "printf 'got:%s\\n' \"$line\"; "
            "sleep 0.15; "
            "printf 'done\\n'"
        )
        payload = self.tool_call(
            run, "background_command", {"command": script}, "cb-bg-start"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        task_id = payload["result"]["taskId"]
        self.assertEqual(payload["result"]["status"], "running")

        deadline = time.monotonic() + 5
        status_view = {}
        while time.monotonic() < deadline:
            payload = self.tool_call(
                run,
                "background_status",
                {"taskId": task_id},
                f"cb-bg-status-{time.monotonic_ns()}",
            )
            status_view = payload["result"]
            if "started" in status_view.get("output", ""):
                break
            time.sleep(0.05)
        self.assertIn("started", status_view.get("output", ""), status_view)

        payload = self.tool_call(run, "background_list", {}, "cb-bg-list")
        self.assertTrue(
            any(t["id"] == task_id for t in payload["result"]["tasks"]), payload
        )
        payload = self.tool_call(
            run,
            "write_stdin",
            {"taskId": task_id, "text": "hello\n", "close": True},
            "cb-bg-stdin",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertTrue(payload["result"]["closed"], payload)

        deadline = time.monotonic() + 5
        status_view = {}
        while time.monotonic() < deadline:
            payload = self.tool_call(
                run,
                "background_status",
                {"taskId": task_id},
                f"cb-bg-status2-{time.monotonic_ns()}",
            )
            status_view = payload["result"]
            if status_view.get("status") != "running":
                break
            time.sleep(0.05)
        self.assertEqual(status_view.get("status"), "completed", status_view)
        self.assertEqual(status_view.get("exitCode"), 0)
        self.assertIn("got:hello", status_view.get("output", ""))
        self.assertIn("done", status_view.get("output", ""))

        payload = self.tool_call(
            run, "write_stdin", {"taskId": task_id, "text": "late\n"}, "cb-bg-stdin-late"
        )
        self.assertEqual(payload["error"]["code"], "BACKGROUND_TASK_NOT_RUNNING")
        payload = self.tool_call(
            run, "background_kill", {"taskId": task_id}, "cb-bg-kill-late"
        )
        self.assertEqual(payload["error"]["code"], "BACKGROUND_TASK_NOT_RUNNING")

        payload = self.tool_call(
            run, "background_command", {"command": "sleep 30"}, "cb-bg-sleep"
        )
        sleep_task = payload["result"]["taskId"]
        payload = self.tool_call(
            run, "background_kill", {"taskId": sleep_task}, "cb-bg-kill"
        )
        self.assertTrue(payload["result"]["killRequested"], payload)
        deadline = time.monotonic() + 5
        status_view = {}
        while time.monotonic() < deadline:
            payload = self.tool_call(
                run,
                "background_status",
                {"taskId": sleep_task},
                f"cb-bg-status3-{time.monotonic_ns()}",
            )
            status_view = payload["result"]
            if status_view.get("status") != "running":
                break
            time.sleep(0.05)
        self.assertEqual(status_view.get("status"), "killed", status_view)

        status, listed = self.api(
            "GET", f"/api/background-tasks?sessionId={session['id']}"
        )
        self.assertEqual(status, 200, listed)
        self.assertTrue(any(t["id"] == task_id for t in listed["tasks"]))
        status, detail = self.api("GET", f"/api/background-tasks/{task_id}")
        self.assertEqual(status, 200, detail)
        self.assertIn("done", detail["task"]["output"])

        payload = self.tool_call(run, "background_command", {}, "cb-bg-invalid")
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS")

        other_session = self.create_session({"title": "另一个会话"})
        other_run = self.create_run(other_session["id"], "跨会话检查")
        payload = self.tool_call(
            other_run,
            "background_status",
            {"taskId": task_id},
            "cb-bg-foreign",
        )
        self.assertEqual(payload["error"]["code"], "BACKGROUND_TASK_NOT_FOUND")

    def test_project_memory_and_memory_proposals(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, ["memory_add", "memory_remove"])
        workdir = str(Path(self.tmp.name) / "project-memory-ws")
        Path(workdir).mkdir(parents=True, exist_ok=True)
        agents_path = Path(workdir) / "AGENTS.md"
        agents_path.write_text("用户自己写的项目约定\n", encoding="utf-8")
        session = self.create_session({"title": "项目记忆测试", "workdir": workdir})

        status, created = self.api(
            "POST",
            "/api/memories",
            {
                "scope": "project",
                "ownerId": workdir,
                "text": "项目使用 Rust 和 SQLite",
                "category": "work",
                "why": "技术栈约定",
                "how": "先读 migration",
            },
        )
        self.assertEqual(status, 201, created)
        memory_id = created["memory"]["id"]
        agents = agents_path.read_text(encoding="utf-8")
        self.assertIn("用户自己写的项目约定", agents)
        self.assertIn("bot-launcher:memory:start", agents)
        self.assertIn("项目使用 Rust 和 SQLite", agents)

        status, missing_owner = self.api(
            "POST", "/api/memories", {"scope": "project", "text": "缺少 owner"}
        )
        self.assertEqual(status, 400, missing_owner)
        self.assertEqual(missing_owner["error"]["code"], "INVALID_MEMORY")

        run = self.create_run(session["id"], "检查项目记忆")
        instruction = run["request"]["step"]["instruction"]
        self.assertIn("项目使用 Rust 和 SQLite", instruction)
        self.assertIn("项目记忆", instruction)

        status, updated = self.api(
            "PATCH",
            f"/api/memories/{memory_id}",
            {"text": "项目使用 Rust 2024 和 SQLite"},
        )
        self.assertEqual(status, 200, updated)
        self.assertIn("Rust 2024", agents_path.read_text(encoding="utf-8"))

        status, deleted = self.api("DELETE", f"/api/memories/{memory_id}")
        self.assertEqual(status, 200, deleted)
        agents_after = agents_path.read_text(encoding="utf-8")
        self.assertNotIn("bot-launcher:memory:start", agents_after)
        self.assertIn("用户自己写的项目约定", agents_after)

        # Tool-level project memory sync
        tool_workdir = str(Path(self.tmp.name) / "tool-project-ws")
        tool_session = self.create_session(
            {"title": "工具项目记忆", "workdir": tool_workdir}
        )
        tool_run = self.create_run(tool_session["id"], "工具项目记忆")
        payload = self.tool_call(
            tool_run,
            "memory_add",
            {
                "scope": "project",
                "text": "提交前运行 cargo check",
                "category": "how_to",
            },
            "cb-project-memory-add",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        tool_memory_id = payload["result"]["memory"]["id"]
        self.assertEqual(payload["result"]["memory"]["ownerId"], tool_workdir)
        self.assertIn(
            "提交前运行 cargo check",
            (Path(tool_workdir) / "AGENTS.md").read_text(encoding="utf-8"),
        )
        payload = self.tool_call(
            tool_run,
            "memory_remove",
            {"id": tool_memory_id},
            "cb-project-memory-remove",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertNotIn(
            "bot-launcher:memory:start",
            (Path(tool_workdir) / "AGENTS.md").read_text(encoding="utf-8"),
        )

        # Auto-proposals on a completed run
        prop_session = self.create_session({"title": "记忆提案测试"})
        prop_run = self.create_run(
            prop_session["id"], "请记住我喜欢简洁的回答。以后都用中文回复。"
        )
        completed = self.base_event(prop_run, "step_completed", "cb-prop-step")
        completed.update({"status": "submitted", "output": {"text": "好的"}})
        status, receipt = self.callback(completed)
        self.assertEqual(status, 200, receipt)
        settled = self.base_event(prop_run, "settled", "cb-prop-settled")
        settled["runtimeStatus"] = "completed"
        status, receipt = self.callback(settled)
        self.assertEqual(status, 200, receipt)

        status, proposals = self.api(
            "GET",
            f"/api/memory-proposals?status=pending&sessionId={prop_session['id']}",
        )
        self.assertEqual(status, 200, proposals)
        items = proposals["proposals"]
        texts = [item["text"] for item in items]
        self.assertIn("我喜欢简洁的回答", texts, items)
        self.assertIn("以后都用中文回复", texts, items)
        first = next(item for item in items if item["text"] == "我喜欢简洁的回答")
        second = next(item for item in items if item["text"] == "以后都用中文回复")
        self.assertEqual(first["category"], "about_you")
        self.assertEqual(second["category"], "how_to")

        status, approved = self.api(
            "POST", f"/api/memory-proposals/{first['id']}/approve"
        )
        self.assertEqual(status, 200, approved)
        self.assertEqual(approved["proposal"]["status"], "approved")
        self.assertEqual(approved["memory"]["text"], "我喜欢简洁的回答")
        status, again = self.api(
            "POST", f"/api/memory-proposals/{first['id']}/approve"
        )
        self.assertEqual(status, 409, again)
        self.assertEqual(again["error"]["code"], "MEMORY_PROPOSAL_NOT_PENDING")

        status, rejected = self.api(
            "POST", f"/api/memory-proposals/{second['id']}/reject"
        )
        self.assertEqual(status, 200, rejected)
        status, missing = self.api(
            "POST", "/api/memory-proposals/memp_missing/reject"
        )
        self.assertEqual(status, 404, missing)

        next_run = self.create_run(prop_session["id"], "下一轮")
        self.assertIn(
            "我喜欢简洁的回答",
            next_run["request"]["step"]["instruction"],
        )


    def test_workflow_multistep_next_and_retry(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        workflow = [
            {
                "stepId": "plan",
                "instruction": "规划步骤",
                "outputSchema": {
                    "type": "object",
                    "properties": {"plan": {"type": "string"}},
                    "required": ["plan"],
                    "additionalProperties": False,
                },
                "retry": {"maxAttempts": 2},
            },
            {
                "stepId": "final",
                "instruction": "汇总：{{previousOutput}}",
                "outputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            },
        ]
        session = self.create_session(
            {"title": "流程会话", "workflow": workflow}
        )
        run = self.create_run(session["id"], "执行两步流程")
        self.assertEqual(run["step"]["stepId"], "plan")
        first_step_run = run["step"]["stepRunId"]

        event = self.base_event(run, "step_completed", "cb-wf-missing")
        event["status"] = "missing_output"
        status, receipt = self.callback(event)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "retry", receipt)
        self.assertEqual(receipt["stepAction"]["step"]["stepId"], "plan")
        self.assertNotEqual(
            receipt["stepAction"]["step"]["stepRunId"], first_step_run
        )
        run["step_run_id"] = receipt["stepAction"]["step"]["stepRunId"]

        event = self.base_event(run, "step_completed", "cb-wf-plan")
        event.update({"status": "submitted", "output": {"plan": "步骤一完成"}})
        status, receipt = self.callback(event)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "next", receipt)
        next_step = receipt["stepAction"]["step"]
        self.assertEqual(next_step["stepId"], "final")
        self.assertNotEqual(next_step["stepRunId"], run["step_run_id"])
        self.assertIn("步骤一完成", next_step["instruction"])
        run["step_run_id"] = next_step["stepRunId"]

        self.complete_run(run, "最终结果", prefix="cb-wf-final")
        view = self.run_view(run["run_id"])
        self.assertEqual(view["status"], "completed")
        self.assertEqual(view["output"]["text"], "最终结果")
        messages = self.session_view(session["id"])["messages"]
        self.assertEqual(messages[-1]["text"], "最终结果")

    def test_workflow_resumes_from_current_step_after_restart(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        workflow = [
            {
                "stepId": "plan",
                "instruction": "规划步骤",
                "outputSchema": {
                    "type": "object",
                    "properties": {"plan": {"type": "string"}},
                    "required": ["plan"],
                    "additionalProperties": False,
                },
            },
            {
                "stepId": "final",
                "instruction": "汇总：{{previousOutput}}",
                "outputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            },
        ]
        session = self.create_session({"title": "流程恢复会话", "workflow": workflow})
        run = self.create_run(session["id"], "执行可恢复流程")
        self.assertEqual(run["step"]["stepId"], "plan")
        old_attempt_id = run["attempt_id"]
        first_step_event = self.base_event(run, "step_completed", "cb-wf-resume-plan")
        first_step_event.update(
            {"status": "submitted", "output": {"plan": "恢复计划结果"}}
        )
        status, receipt = self.callback(first_step_event)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "next", receipt)
        self.assertEqual(receipt["stepAction"]["step"]["stepId"], "final")

        self.stop_platformd()
        self.proc = self.start_platformd()

        deadline = time.monotonic() + 8.0
        resumed_dispatch: dict | None = None
        while time.monotonic() < deadline:
            with self.stub.lock:
                for request in self.stub.requests:
                    if request["path"] != "/v1/runs":
                        continue
                    body = request["body"]
                    if (
                        body.get("runId") == run["run_id"]
                        and body.get("attemptId") != old_attempt_id
                    ):
                        resumed_dispatch = request
                        break
                if resumed_dispatch is not None:
                    break
                self.stub.lock.wait(min(0.1, max(0.01, deadline - time.monotonic())))
        self.assertIsNotNone(resumed_dispatch, "重启后未收到 workflow 恢复派发")
        resumed_body = resumed_dispatch["body"]
        self.assertEqual(resumed_body["step"]["stepId"], "final")
        self.assertIn("恢复计划结果", resumed_body["step"]["instruction"])

        resumed_view = self.wait_run(
            run["run_id"],
            lambda view: view["status"] == "running"
            and view["attemptId"] == resumed_body["attemptId"],
        )
        self.assertIsNone(resumed_view.get("error"), resumed_view)
        self.complete_run(
            self.run_ctx_from_dispatch(resumed_dispatch),
            "恢复后的最终结果",
            prefix="cb-wf-resumed",
        )
        final = self.run_view(run["run_id"])
        self.assertEqual(final["status"], "completed", final)
        self.assertEqual(final["output"]["text"], "恢复后的最终结果")
        messages = self.session_view(session["id"])["messages"]
        self.assertEqual([m["role"] for m in messages], ["user", "assistant"])
        self.assertEqual(messages[-1]["text"], "恢复后的最终结果")

    def test_workspace_plan_context_and_step_approval_nodes(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        workflow = [
            {
                "stepId": "plan",
                "instruction": "分析问题并制定计划",
                "outputSchema": {
                    "type": "object",
                    "properties": {"plan": {"type": "string"}},
                    "required": ["plan"],
                    "additionalProperties": False,
                },
            },
            {
                "stepId": "final",
                "instruction": "执行最终总结",
                "outputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            },
        ]
        workdir = Path(self.tmp.name) / "p3-workspace"
        session = self.create_session(
            {
                "title": "工作区计划上下文",
                "workdir": str(workdir),
                "workflow": workflow,
                "taskPolicy": {
                    "requireApprovalSteps": ["final"],
                    "approvalPrompt": "确认执行最终步骤",
                },
            }
        )
        run = self.create_run(session["id"], "开始工作区计划")
        self.assertIn("工作区计划与上下文（压缩）", run["step"]["instruction"])
        self.assertIn("[1/2] plan", run["step"]["instruction"])
        plan_path = workdir / ".bot-launcher" / "plan.json"
        state_path = workdir / ".bot-launcher" / "state.json"
        markdown_path = workdir / ".bot-launcher" / "PLAN.md"
        self.assertTrue(plan_path.exists(), plan_path)
        self.assertTrue(state_path.exists(), state_path)
        self.assertTrue(markdown_path.exists(), markdown_path)
        plan = json.loads(plan_path.read_text(encoding="utf-8"))
        state = json.loads(state_path.read_text(encoding="utf-8"))
        self.assertEqual([item["status"] for item in plan["steps"]], ["current", "pending"])
        self.assertEqual(state["status"], "running")
        self.assertEqual(state["currentStepIndex"], 0)

        long_plan = "阶段摘要-" + "细节" * 400
        step1 = self.base_event(run, "step_completed", "cb-p3-plan")
        step1.update({"status": "submitted", "output": {"plan": long_plan}})
        status, receipt = self.callback(step1)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "suspend", receipt)
        self.assertTrue(receipt["stepAction"].get("waitId"))
        suspended = self.wait_run(
            run["run_id"], lambda view: view["status"] == "suspended", timeout=4
        )
        self.assertEqual(suspended["status"], "suspended")

        settled_suspend = self.base_event(run, "settled", "cb-p3-suspended-settled")
        settled_suspend["runtimeStatus"] = "suspended"
        status, payload = self.callback(settled_suspend)
        self.assertEqual(status, 200, payload)
        self.assertEqual(self.run_view(run["run_id"])["status"], "suspended")

        state = json.loads(state_path.read_text(encoding="utf-8"))
        self.assertEqual(state["status"], "waiting_approval")
        self.assertEqual(state["currentStepIndex"], 1)
        self.assertEqual(len(state["completedSteps"]), 1)
        self.assertLessEqual(len(state["completedSteps"][0]["summary"]), 501)
        self.assertIn("阶段摘要-", state["completedSteps"][0]["summary"])
        plan = json.loads(plan_path.read_text(encoding="utf-8"))
        self.assertEqual(
            [item["status"] for item in plan["steps"]],
            ["completed", "waiting_approval"],
        )

        status, payload = self.api(
            "GET", f"/api/approvals?status=pending&runId={run['run_id']}"
        )
        self.assertEqual(status, 200, payload)
        pending = [
            item
            for item in payload["approvals"]
            if item["toolName"] == "step_approval:final"
        ]
        self.assertEqual(len(pending), 1, payload)
        approval = pending[0]
        self.assertEqual(approval["args"]["stepId"], "final")
        self.assertEqual(approval["args"]["prompt"], "确认执行最终步骤")
        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval['id']}/decide",
            {"decision": "approve", "scope": "once"},
        )
        self.assertEqual(status, 200, decided)

        dispatches = self.stub.wait_dispatches(run["run_id"], 2, timeout=6)
        final_body = dispatches[1]["body"]
        self.assertEqual(final_body["step"]["stepId"], "final")
        self.assertNotEqual(final_body["attemptId"], run["attempt_id"])
        self.assertNotEqual(final_body["step"]["stepRunId"], run["step_run_id"])
        self.assertIn("工作区计划与上下文（压缩）", final_body["step"]["instruction"])
        self.assertIn("[2/2] final", final_body["step"]["instruction"])
        self.assertIn("阶段摘要-", final_body["step"]["instruction"])
        self.assertNotIn(long_plan, final_body["step"]["instruction"])
        final_run = self.wait_run(
            run["run_id"],
            lambda view: view["status"] == "running"
            and view["attemptId"] == final_body["attemptId"],
            timeout=6,
        )
        self.assertIsNone(final_run.get("error"))
        final_ctx = {
            "session_id": session["id"],
            "run_id": run["run_id"],
            "attempt_id": final_body["attemptId"],
            "step_run_id": final_body["step"]["stepRunId"],
            "step": final_body["step"],
            "request": final_body,
        }
        self.complete_run(final_ctx, "工作区流程完成", prefix="cb-p3-final")
        final_view = self.run_view(run["run_id"])
        self.assertEqual(final_view["status"], "completed")
        self.assertEqual(final_view["output"]["text"], "工作区流程完成")
        state = json.loads(state_path.read_text(encoding="utf-8"))
        self.assertEqual(state["status"], "completed")
        self.assertEqual(len(state["completedSteps"]), 2)
        plan = json.loads(plan_path.read_text(encoding="utf-8"))
        self.assertEqual(
            [item["status"] for item in plan["steps"]], ["completed", "completed"]
        )
        markdown = markdown_path.read_text(encoding="utf-8")
        self.assertIn("[completed] 2. final", markdown)

        # 初始审批节点：未批准前不派发，拒绝后直接失败
        workdir2 = Path(self.tmp.name) / "p3-deploy"
        session2 = self.create_session(
            {
                "title": "部署审批",
                "workdir": str(workdir2),
                "workflow": [{"stepId": "deploy", "instruction": "执行部署"}],
                "taskPolicy": {
                    "requireApprovalSteps": ["deploy"],
                    "approvalPrompt": "部署确认",
                },
            }
        )
        status, accepted = self.api(
            "POST", f"/api/sessions/{session2['id']}/messages", {"text": "请部署"}
        )
        self.assertEqual(status, 202, accepted)
        run2_id = accepted["runId"]
        self.assertEqual(accepted["status"], "suspended")
        approval2_id = accepted.get("approvalId")
        self.assertTrue(approval2_id)
        with self.stub.lock:
            dispatched = any(
                request["path"] == "/v1/runs"
                and request["body"].get("runId") == run2_id
                for request in self.stub.requests
            )
        self.assertFalse(dispatched)
        self.assertEqual(self.run_view(run2_id)["status"], "suspended")
        status, disapproved = self.api(
            "POST",
            f"/api/approvals/{approval2_id}/decide",
            {"decision": "deny", "note": "不部署"},
        )
        self.assertEqual(status, 200, disapproved)
        run2_final = self.run_view(run2_id)
        self.assertEqual(run2_final["status"], "failed")
        self.assertEqual(run2_final["error"]["code"], "STEP_APPROVAL_DENIED")
        messages2 = self.session_view(session2["id"])["messages"]
        self.assertEqual(messages2[-1]["role"], "assistant")
        self.assertIn("STEP_APPROVAL_DENIED", messages2[-1]["text"])
        state2 = json.loads((workdir2 / ".bot-launcher" / "state.json").read_text(encoding="utf-8"))
        self.assertEqual(state2["status"], "failed")

    def test_task_policy_budget_cost_and_loop_limits(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        for invalid_policy in (
            {"maxSteps": 0},
            {"maxBudgetSeconds": 1},
            {"maxCostMicros": -1},
        ):
            status, payload = self.api(
                "POST",
                "/api/sessions",
                {"title": "非法策略", "taskPolicy": invalid_policy},
            )
            self.assertEqual(status, 400, payload)
            self.assertEqual(payload["error"]["code"], "INVALID_TASK_POLICY")

        session = self.create_session(
            {
                "title": "任务预算",
                "taskPolicy": {"maxBudgetSeconds": 7, "maxCostMicros": 1000},
            }
        )
        run = self.create_run(session["id"], "短预算任务")
        runtime = run["request"]["runtime"]
        self.assertEqual(runtime["budgetSeconds"], 86400)
        self.assertEqual(self.run_view(run["run_id"])["budgetSeconds"], 7)
        deadline = datetime.fromisoformat(runtime["deadlineAt"].replace("Z", "+00:00"))
        self.assertGreater(deadline - datetime.now(timezone.utc), timedelta(hours=23))
        self.assertAlmostEqual(runtime["maxCost"], 0.001, places=6)
        self.complete_run(
            run, "预算完成", usage={"cost": 0.002}, prefix="cb-p3-budget"
        )
        status, blocked = self.api(
            "POST", f"/api/sessions/{session['id']}/messages", {"text": "超任务预算"}
        )
        self.assertEqual(status, 400, blocked)
        self.assertEqual(blocked["error"]["code"], "BUDGET_EXCEEDED")
        self.assertEqual(blocked["error"]["details"]["source"], "taskPolicy")

        workflow = [
            {"stepId": "one", "instruction": "步骤一"},
            {"stepId": "two", "instruction": "步骤二"},
        ]
        session2 = self.create_session(
            {
                "title": "步骤上限",
                "workflow": workflow,
                "taskPolicy": {"maxSteps": 1},
            }
        )
        run2 = self.create_run(session2["id"], "超出步骤上限")
        step1 = self.base_event(run2, "step_completed", "cb-p3-limit-step1")
        step1.update({"status": "submitted", "output": {"text": "第一步完成"}})
        status, receipt = self.callback(step1)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "fail", receipt)
        self.assertEqual(receipt["error"]["code"], "TASK_MAX_STEPS_EXCEEDED")
        settled = self.base_event(run2, "settled", "cb-p3-limit-settled")
        settled.update(
            {
                "runtimeStatus": "failed",
                "error": {"code": "STEP_FAILED", "message": "平台裁决该步骤失败"},
            }
        )
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        final2 = self.run_view(run2["run_id"])
        self.assertEqual(final2["status"], "failed")
        self.assertEqual(final2["error"]["code"], "TASK_MAX_STEPS_EXCEEDED")

    def test_security_policies_danger_allowlist_and_routine_preauth(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["run_command", "write_file"],
        )
        workdir = str(Path(self.tmp.name) / "sec-ws")
        session = self.create_session({"title": "安全测试", "workdir": workdir})
        run = self.create_run(session["id"], "安全策略")

        settings = self.settings_payload()
        settings["policy"]["categoryPermissions"] = {"write": "never"}
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        payload = self.tool_call(
            run,
            "write_file",
            {"path": "blocked.txt", "content": "x"},
            "cb-cat-never",
        )
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_ALLOWED")
        settings["policy"]["categoryPermissions"] = {}
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)

        payload = self.tool_call(
            run,
            "run_command",
            {"command": "rm -rf /tmp/bot-launcher-danger-not-exist"},
            "cb-danger-cmd",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)

        settings = self.settings_payload()
        settings["sandbox"]["allowedDomains"] = ["example.com"]
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        payload = self.tool_call(
            run,
            "web_fetch",
            {"url": f"http://127.0.0.1:{self.port}/healthz"},
            "cb-domain-block",
        )
        self.assertEqual(payload["error"]["code"], "DOMAIN_NOT_ALLOWED")
        settings = self.settings_payload()
        settings["sandbox"]["allowedDomains"] = []
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)

        # Routine preauth and loopback notification.
        received: list[dict] = []

        class NotifyHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0") or 0)
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                received.append(body)
                data = b'{"ok":true}'
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        notify_server = ThreadingHTTPServer(("127.0.0.1", 0), NotifyHandler)
        threading.Thread(target=notify_server.serve_forever, daemon=True).start()
        try:
            routine_session = self.create_session({"title": "例行预授权"})
            status, created = self.api(
                "POST",
                "/api/routines",
                {
                    "title": "预授权例行",
                    "prompt": "执行预授权命令",
                    "schedule": "0 0 1 1 *",
                    "enabled": True,
                    "sessionId": routine_session["id"],
                    "preauthTools": ["run_command"],
                    "notifyUrl": f"http://127.0.0.1:{notify_server.server_address[1]}/notify",
                },
            )
            self.assertEqual(status, 201, created)
            rid = created["routine"]["id"]
            self.assertEqual(created["routine"]["preauthTools"], ["run_command"])
            status, ran = self.api("POST", f"/api/routines/{rid}/run")
            self.assertEqual(status, 200, ran)
            run_id = ran["result"]["runId"]
            dispatch = self.stub.wait_dispatch(run_id)
            routine_run = self.run_ctx_from_dispatch(dispatch)
            payload = self.tool_call(
                routine_run,
                "run_command",
                {"command": "printf preauth-ok"},
                "cb-routine-preauth",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertIn("preauth-ok", payload["result"]["stdout"])
            self.complete_run(routine_run, "例行完成", prefix="cb-routine-done")
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline and not received:
                time.sleep(0.05)
            self.assertTrue(received, "未收到例行任务完成通知")
            self.assertEqual(received[0]["status"], "completed")
            self.assertEqual(received[0]["routineId"], rid)
            status, routine_view = self.api("GET", f"/api/routines/{rid}")
            self.assertEqual(status, 200, routine_view)
            self.assertEqual(routine_view["routine"]["lastStatus"], "completed")
        finally:
            notify_server.shutdown()
            notify_server.server_close()

    def test_secret_vault_encrypted_and_persistent(self) -> None:
        secret_value = "vault-secret-must-not-be-plaintext-789"
        status, payload = self.api(
            "PUT",
            "/api/secrets/VAULT_TEST_KEY",
            {"value": secret_value},
        )
        self.assertEqual(status, 200, payload)
        vault_path = self.data_dir / "secrets.vault"
        key_path = self.data_dir / "secrets.key"
        self.assertTrue(vault_path.exists())
        self.assertTrue(key_path.exists())
        vault_text = vault_path.read_text(encoding="utf-8")
        self.assertNotIn(secret_value, vault_text)
        self.assertNotIn("VAULT_TEST_KEY", vault_text)
        if os.name == "posix":
            self.assertEqual(vault_path.stat().st_mode & 0o777, 0o600)
            self.assertEqual(key_path.stat().st_mode & 0o777, 0o600)
        status, secrets = self.api("GET", "/api/secrets")
        self.assertEqual(status, 200, secrets)
        self.assertEqual(secrets["storage"], "encrypted-file")
        self.assertTrue(secrets["persistent"])
        self.assertNotIn(secret_value, json.dumps(secrets, ensure_ascii=False))
        self.stop_platformd()
        self.proc = self.start_platformd()
        status, secrets = self.api("GET", "/api/secrets")
        self.assertEqual(status, 200, secrets)
        self.assertTrue(
            any(entry["name"] == "VAULT_TEST_KEY" for entry in secrets["entries"])
        )
        self.assertNotIn(secret_value, json.dumps(secrets, ensure_ascii=False))
        status, payload = self.api(
            "PUT",
            "/api/secrets/VAULT_TEST_KEY",
            {"value": "vault-secret-updated-000"},
        )
        self.assertEqual(status, 200, payload)
        self.assertNotIn("vault-secret-updated-000", vault_path.read_text(encoding="utf-8"))

    def test_providers_secrets_usage_and_budget(self) -> None:
        upstream = StubUpstream()
        self.addCleanup(upstream.close)
        status, created = self.api(
            "POST",
            "/api/providers",
            {
                "name": "Local Provider",
                "kind": "openai",
                "baseUrl": upstream.url,
                "tokenEnv": "MY_PROVIDER_TOKEN",
                "models": ["prov-m1", "prov-m2"],
                "defaultModel": "prov-m1",
                "inputPriceMicrosPer1k": 1000,
                "outputPriceMicrosPer1k": 2000,
            },
        )
        self.assertEqual(status, 201, created)
        provider_id = created["provider"]["id"]
        secret_value = "provider-secret-must-not-leak-123"
        status, payload = self.api(
            "PUT",
            "/api/secrets/MY_PROVIDER_TOKEN",
            {"value": secret_value},
        )
        self.assertEqual(status, 200, payload)
        status, secrets = self.api("GET", "/api/secrets")
        self.assertEqual(status, 200, secrets)
        self.assertNotIn(secret_value, json.dumps(secrets, ensure_ascii=False))
        status, overview = self.api("GET", "/api/agent-providers")
        self.assertEqual(status, 200, overview)
        self.assertTrue(any(p["id"] == provider_id for p in overview["providers"]))
        entries = overview["secrets"]["entries"]
        self.assertTrue(
            any(e["name"] == "MY_PROVIDER_TOKEN" and e["masked"] == "********" for e in entries)
        )
        self.assertNotIn(secret_value, json.dumps(overview, ensure_ascii=False))
        preset_ids = {preset["id"] for preset in overview["agentPresets"]}
        self.assertTrue(
            {"codex", "claude", "cursor", "opencode", "gemini", "qwen", "goose"}
            <= preset_ids
        )
        self.assertTrue(all("installed" in preset for preset in overview["agentPresets"]))
        self.assertEqual(overview["selectedProviderId"], None)
        status, models = self.api("GET", "/api/models")
        self.assertEqual(status, 200, models)
        self.assertTrue(any(p["providerId"] == provider_id for p in models["providers"]))

        settings = self.settings_payload()
        settings["runtime"]["providerId"] = provider_id
        settings["runtime"]["modelId"] = None
        settings["runtime"]["baseUrl"] = None
        settings["runtime"]["modelTokenEnv"] = None
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        status, overview = self.api("GET", "/api/agent-providers")
        self.assertEqual(status, 200, overview)
        self.assertEqual(overview["selectedProviderId"], provider_id)

        session = self.create_session({"title": "Provider 会话"})
        run = self.create_run(session["id"], "使用 provider")
        runtime = run["request"]["runtime"]
        self.assertEqual(
            runtime["baseUrl"],
            f"http://127.0.0.1:{self.port}/model-proxy",
        )
        self.assertTrue(runtime["modelId"].startswith("bot-model-"))
        self.assertNotEqual(runtime["modelId"], "prov-m1")
        self.assertNotEqual(runtime["modelToken"], secret_value)
        self.assertTrue(runtime["modelToken"])
        self.assertEqual(runtime["engine"], "openai")
        self.assertNotIn(secret_value, json.dumps(run, ensure_ascii=False))
        status, settings_view = self.api("GET", "/api/settings")
        self.assertNotIn(secret_value, json.dumps(settings_view, ensure_ascii=False))

        status, proxied = self.request(
            "POST",
            "/model-proxy/chat/completions",
            {"model": runtime["modelId"], "messages": [{"role": "user", "content": "hi"}]},
            headers={
                "Authorization": f"Bearer {runtime['modelToken']}",
                "X-Test": "proxied",
            },
        )
        self.assertEqual(status, 200, proxied)
        self.assertEqual(proxied["model"], "prov-m1")
        self.assertEqual(len(upstream.requests), 1)
        self.assertEqual(
            upstream.requests[0]["authorization"],
            f"Bearer {secret_value}",
        )
        self.assertEqual(upstream.requests[0]["body"]["model"], "prov-m1")
        self.assertEqual(upstream.requests[0]["x_test"], "proxied")
        rotated_secret = "provider-secret-rotated-must-not-leak-456"
        status, payload = self.api(
            "PUT",
            "/api/secrets/MY_PROVIDER_TOKEN",
            {"value": rotated_secret},
        )
        self.assertEqual(status, 200, payload)
        status, proxied_again = self.request(
            "POST",
            "/model-proxy/chat/completions",
            {"model": runtime["modelId"], "messages": [{"role": "user", "content": "hi again"}]},
            headers={"Authorization": f"Bearer {runtime['modelToken']}"},
        )
        self.assertEqual(status, 200, proxied_again)
        self.assertEqual(
            upstream.requests[1]["authorization"],
            f"Bearer {rotated_secret}",
        )
        self.assertNotIn(secret_value, json.dumps(payload, ensure_ascii=False))
        self.assertNotIn(rotated_secret, json.dumps(payload, ensure_ascii=False))
        status, invalid = self.request(
            "POST",
            "/model-proxy/chat/completions",
            {"model": runtime["modelId"]},
            headers={"Authorization": "Bearer definitely-not-the-token"},
        )
        self.assertEqual(status, 401, invalid)
        self.assertEqual(invalid["error"]["code"], "MODEL_TOKEN_INVALID")

        self.complete_run(
            run,
            "用量完成",
            usage={"inputTokens": 1000, "outputTokens": 500},
            prefix="cb-provider-run",
        )
        status, revoked = self.request(
            "POST",
            "/model-proxy/chat/completions",
            {"model": runtime["modelId"]},
            headers={"Authorization": f"Bearer {runtime['modelToken']}"},
        )
        self.assertEqual(status, 401, revoked)
        self.assertIn(
            revoked["error"]["code"],
            {"MODEL_TOKEN_INVALID", "MODEL_TOKEN_REVOKED"},
        )
        status, usage = self.api("GET", f"/api/usage?sessionId={session['id']}")
        self.assertEqual(status, 200, usage)
        self.assertEqual(usage["summary"]["inputTokens"], 1000)
        self.assertEqual(usage["summary"]["outputTokens"], 500)
        self.assertEqual(usage["summary"]["costMicros"], 2000)

        settings = self.settings_payload()
        settings["runtime"]["maxCostMicros"] = 1500
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        status, blocked = self.api(
            "POST", f"/api/sessions/{session['id']}/messages", {"text": "超预算"}
        )
        self.assertEqual(status, 400, blocked)
        self.assertEqual(blocked["error"]["code"], "BUDGET_EXCEEDED")
        status, deleted = self.api("DELETE", f"/api/providers/{provider_id}")
        self.assertEqual(status, 200, deleted)
        status, settings_view = self.api("GET", "/api/settings")
        self.assertEqual(status, 200, settings_view)
        self.assertIsNone(settings_view["settings"]["runtime"]["providerId"])
        status, overview = self.api("GET", "/api/agent-providers")
        self.assertEqual(status, 200, overview)
        self.assertIsNone(overview["selectedProviderId"])
        self.assertFalse(any(p["id"] == provider_id for p in overview["providers"]))

    def test_attachments_memory_and_skills(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "write_file",
                "office_create",
                "attachment_store",
                "office_template",
                "office_render_check",
                "office_to_pdf",
                "memory_link",
                "memory_merge",
                "memory_extract",
                "memory_sync_project",
                "skill_run",
            ],
        )
        workdir = str(Path(self.tmp.name) / "attach-ws")
        session = self.create_session({"title": "附件记忆技能", "workdir": workdir})
        run = self.create_run(session["id"], "附件测试")

        payload = self.tool_call(
            run,
            "write_file",
            {"path": "note.txt", "content": "附件文本内容"},
            "cb-write-note",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run,
            "office_create",
            {
                "path": "template.docx",
                "content": {
                    "kind": "docx",
                    "blocks": [
                        {"type": "paragraph", "text": "客户名称：{{customer}}"}
                    ],
                },
            },
            "cb-create-docx",
        )
        self.assertTrue(payload["result"]["ok"], payload)

        status, uploaded = self.api(
            "POST",
            f"/api/sessions/{session['id']}/attachments",
            {
                "name": "inline.txt",
                "contentBase64": base64.b64encode("内联附件".encode()).decode(),
            },
        )
        self.assertEqual(status, 201, uploaded)
        self.assertEqual(uploaded["attachment"]["kind"], "text")
        self.assertTrue(uploaded["attachment"]["hasText"])
        status, fetched = self.api("GET", f"/api/attachments/{uploaded['attachment']['id']}")
        self.assertEqual(status, 200, fetched)
        self.assertIn("内联附件", fetched["attachment"]["extractedText"])

        payload = self.tool_call(
            run,
            "attachment_store",
            {"path": "template.docx"},
            "cb-store-attachment",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        attachment = payload["result"]["attachment"]
        self.assertEqual(attachment["kind"], "office")
        payload = self.tool_call(
            run,
            "attachment_read",
            {"attachmentId": attachment["id"]},
            "cb-read-attachment",
        )
        self.assertIn("客户名称", payload["result"]["attachment"]["extractedText"])

        payload = self.tool_call(
            run,
            "office_template",
            {
                "path": "template.docx",
                "outputPath": "filled.docx",
                "values": {"customer": "Ada"},
            },
            "cb-office-template",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["replaced"], 1)
        payload = self.tool_call(
            run,
            "office_render_check",
            {"path": "filled.docx"},
            "cb-office-render",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run,
            "office_to_pdf",
            {"path": "filled.docx", "outputPath": "filled.pdf"},
            "cb-office-pdf",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        pdf_path = Path(workdir) / "filled.pdf"
        self.assertTrue(pdf_path.exists())
        self.assertTrue(pdf_path.read_bytes().startswith(b"%PDF-"))

        # Memory semantic search, relations, merge, extraction and conflict.
        status, m1 = self.api(
            "POST",
            "/api/memories",
            {"scope": "bot", "ownerId": "pi", "category": "work", "text": "使用 cargo 构建 Rust 项目"},
        )
        self.assertEqual(status, 201, m1)
        status, m2 = self.api(
            "POST",
            "/api/memories",
            {"scope": "bot", "ownerId": "pi", "category": "work", "text": "我喜欢简洁的回答"},
        )
        self.assertEqual(status, 201, m2)
        status, search = self.api("GET", "/api/memories/search?q=cargo&scope=bot&ownerId=pi&mode=semantic")
        self.assertEqual(status, 200, search)
        self.assertTrue(search["results"])
        self.assertEqual(search["results"][0]["memory"]["id"], m1["memory"]["id"])
        payload = self.tool_call(
            run,
            "memory_link",
            {"fromId": m1["memory"]["id"], "toId": m2["memory"]["id"], "relation": "related"},
            "cb-memory-link",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        status, graph = self.api("GET", "/api/memory-graph")
        self.assertEqual(status, 200, graph)
        self.assertTrue(any(edge["fromId"] == m1["memory"]["id"] for edge in graph["edges"]))
        status, merged = self.api(
            "POST",
            f"/api/memories/{m1['memory']['id']}/merge",
            {"otherId": m2["memory"]["id"]},
        )
        self.assertEqual(status, 200, merged)
        self.assertEqual(merged["archivedId"], m2["memory"]["id"])

        status, extracted = self.api(
            "POST",
            "/api/memory-extract",
            {
                "text": "请记住：我喜欢简洁清晰的回答",
                "persist": True,
                "scope": "bot",
                "ownerId": "pi",
            },
        )
        self.assertEqual(status, 200, extracted)
        self.assertTrue(extracted["candidates"])

        agents = Path(workdir) / "AGENTS.md"
        agents.write_text(
            "<!-- bot-launcher:memory:start -->\n## 项目记忆\n\n"
            "- [how_to] 使用 make 构建（原因：统一入口）（做法：make build）\n"
            "<!-- bot-launcher:memory:end -->\n",
            encoding="utf-8",
        )
        status, synced = self.api(
            "POST", "/api/project-memory/sync", {"workdir": workdir}
        )
        self.assertEqual(status, 200, synced)
        self.assertGreaterEqual(synced["changed"], 1)
        status, project_memories = self.api(
            "GET", f"/api/memories?scope=project&ownerId={workdir}"
        )
        self.assertEqual(status, 200, project_memories)
        self.assertTrue(
            any("使用 make 构建" in item["text"] for item in project_memories["memories"])
        )

        # Skill package with files, entrypoint run and per-bot assignment.
        status, package = self.api(
            "POST",
            "/api/skills/import-package",
            {
                "name": "echo-package",
                "description": "回显输入",
                "content": "---\nname: echo-package\ndescription: 回显输入\n---\n# Echo",
                "files": [
                    {
                        "path": "run.sh",
                        "content": "#!/bin/sh\nread line\nprintf 'skill:%s' \"$line\"\n",
                        "executable": True,
                    }
                ],
                "entrypoint": "run.sh",
            },
        )
        self.assertEqual(status, 201, package)
        skill_id = package["skill"]["id"]
        status, files = self.api("GET", f"/api/skills/{skill_id}/files")
        self.assertEqual(status, 200, files)
        self.assertEqual(files["files"][0]["path"], "run.sh")
        payload = self.tool_call(
            run,
            "skill_run",
            {"skillId": skill_id, "input": "hello"},
            "cb-skill-run",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("skill:hello", payload["result"]["stdout"])
        status, assigned = self.api(
            "POST", f"/api/skills/{skill_id}/assign", {"botIds": ["pi"]}
        )
        self.assertEqual(status, 200, assigned)
        status, bot = self.api("GET", "/api/bots/pi")
        self.assertEqual(status, 200, bot)
        self.assertIn(skill_id, bot["bot"]["skills"])


    def test_bots_contacts_tasks_and_group_plans(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "ask_bot",
                "send_to_bot",
                "task_spawn",
                "task_message",
                "task_cancel",
                "assign_task",
                "group_plan",
                "group_pause",
            ],
        )
        status, roles = self.api("GET", "/api/bot-roles")
        self.assertEqual(status, 200, roles)
        self.assertGreaterEqual(len(roles["roles"]), 17)
        status, created = self.api(
            "POST",
            "/api/bots/from-role",
            {"roleId": "coder", "name": "Coder2", "engine": "omp"},
        )
        self.assertEqual(status, 201, created)
        bot = created["bot"]
        self.assertEqual(bot["category"], "coding")
        self.assertEqual(bot["engine"], "omp")
        self.assertIn("软件工程师", bot["systemPrompt"])

        status, contact = self.api(
            "POST",
            "/api/bot-contacts/request",
            {"botId": "pi", "targetBotId": bot["id"]},
        )
        self.assertEqual(status, 201, contact)
        contact_id = contact["id"]
        self.assertEqual(contact["status"], "pending")

        session = self.create_session({"title": "协作测试"})
        run = self.create_run(session["id"], "联系其他 Bot")
        payload = self.tool_call(
            run,
            "ask_bot",
            {"toBotId": bot["id"], "body": "你好其他 Bot"},
            "cb-ask-pending",
        )
        self.assertEqual(
            payload["error"]["code"], "BOT_CONTACT_APPROVAL_REQUIRED", payload
        )
        status, approved = self.api(
            "POST", f"/api/bot-contacts/{contact_id}/approve", {}
        )
        self.assertEqual(status, 200, approved)
        self.assertEqual(approved["contact"]["status"], "approved")

        payload = self.tool_call(
            run,
            "ask_bot",
            {"toBotId": bot["id"], "body": "你好其他 Bot"},
            "cb-ask-approved",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        bot_run_id = payload["result"]["runId"]
        dispatch = self.stub.wait_dispatch(bot_run_id)
        self.assertIn("你好其他 Bot", dispatch["body"]["step"]["instruction"])
        self.complete_run(
            self.run_ctx_from_dispatch(dispatch),
            "Bot 已收到",
            prefix="cb-bot-ask",
        )
        deadline = time.monotonic() + 5
        reply_seen = False
        poll = 0
        while time.monotonic() < deadline:
            chat_payload = self.tool_call(
                run,
                "read_bot_chats",
                {},
                f"cb-read-bot-reply-{poll}",
            )
            messages = chat_payload["result"]["messages"]
            if any(
                message.get("fromBotId") == bot["id"]
                and message.get("toBotId") == "pi"
                and "Bot 已收到" in (message.get("body") or "")
                for message in messages
            ):
                reply_seen = True
                break
            poll += 1
            time.sleep(0.05)
        self.assertTrue(reply_seen, "ask_bot 目标 Bot 完成后应回填答复消息")
        deadline = time.monotonic() + 5
        parent_notified = False
        while time.monotonic() < deadline:
            parent_messages = self.session_view(session["id"])["messages"]
            if any(
                "来自 Bot" in message["text"] and "Bot 已收到" in message["text"]
                for message in parent_messages
            ):
                parent_notified = True
                break
            time.sleep(0.05)
        self.assertTrue(parent_notified, "父会话应收到 ask_bot 回复通知")
        payload = self.tool_call(
            run,
            "send_to_bot",
            {"toBotId": bot["id"], "body": "仅发送"},
            "cb-send-bot",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["status"], "delivered")
        payload = self.tool_call(run, "read_bot_chats", {}, "cb-read-bot-chats")
        self.assertTrue(
            any("你好其他 Bot" in m["body"] for m in payload["result"]["messages"])
        )

        # Subtask spawn, status, message and cancel.
        payload = self.tool_call(
            run,
            "task_spawn",
            {"title": "子任务一", "instruction": "执行子任务一"},
            "cb-task-spawn",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        task = payload["result"]["task"]
        task_id = task["id"]
        self.assertTrue(task["runId"])
        dispatch = self.stub.wait_dispatch(task["runId"])
        self.complete_run(
            self.run_ctx_from_dispatch(dispatch),
            "子任务一完成",
            prefix="cb-task-one",
        )
        deadline = time.monotonic() + 5
        status_view = {}
        while time.monotonic() < deadline:
            status, got = self.api("GET", f"/api/tasks/{task_id}")
            self.assertEqual(status, 200, got)
            status_view = got["task"]
            if status_view["status"] == "completed":
                break
            time.sleep(0.05)
        self.assertEqual(status_view["status"], "completed", status_view)
        self.assertIn("子任务一完成", status_view["result"] or "")
        deadline = time.monotonic() + 5
        task_notified = False
        while time.monotonic() < deadline:
            parent_messages = self.session_view(session["id"])["messages"]
            if any(
                "子任务「子任务一」已完成" in message["text"]
                and "子任务一完成" in message["text"]
                for message in parent_messages
            ):
                task_notified = True
                break
            time.sleep(0.05)
        self.assertTrue(task_notified, "父会话应收到子任务结果回传")

        payload = self.tool_call(
            run,
            "task_message",
            {"taskId": task_id, "text": "继续执行"},
            "cb-task-message",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        dispatch = self.stub.wait_dispatch(payload["result"]["runId"])
        self.assertIn("继续执行", dispatch["body"]["step"]["instruction"])
        payload = self.tool_call(
            run,
            "task_cancel",
            {"taskId": task_id},
            "cb-task-cancel",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        cancelled_ctx = self.run_ctx_from_dispatch(dispatch)
        settled = self.base_event(cancelled_ctx, "settled", "cb-task-cancel-settled")
        settled["runtimeStatus"] = "cancelled"
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        status, got = self.api("GET", f"/api/tasks/{task_id}")
        self.assertEqual(status, 200, got)
        self.assertEqual(got["task"]["status"], "cancelled")

        # Group plan with dependencies, pause/resume and parallel dispatch.
        status, group = self.api(
            "POST",
            "/api/groups",
            {
                "name": "协作群",
                "coordinatorBotId": "pi",
                "memberIds": ["pi", bot["id"]],
                "announcement": "按计划协作",
            },
        )
        self.assertEqual(status, 201, group)
        group_id = group["group"]["id"]
        group_session = self.create_session({"title": "群计划会话", "groupId": group_id})
        group_run = self.create_run(group_session["id"], "创建群计划")
        payload = self.tool_call(
            group_run,
            "group_plan",
            {
                "title": "双阶段计划",
                "tasks": [
                    {"title": "阶段一", "instruction": "执行阶段一", "assigneeBotId": "pi"},
                    {
                        "title": "阶段二",
                        "instruction": "执行阶段二",
                        "assigneeBotId": bot["id"],
                        "dependsOn": [1],
                    },
                ],
            },
            "cb-group-plan",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        plan = payload["result"]["plan"]
        plan_id = plan["id"]
        self.assertEqual(plan["status"], "running")
        self.assertEqual(len(plan["tasks"]), 2)
        payload = self.tool_call(
            group_run,
            "group_pause",
            {"planId": plan_id},
            "cb-group-pause",
        )
        self.assertEqual(payload["result"]["status"], "paused")
        status, resumed = self.api("POST", f"/api/group-plans/{plan_id}/resume")
        self.assertEqual(status, 200, resumed)
        self.assertEqual(resumed["plan"]["status"], "running")

        def wait_plan_task_dispatched(index: int) -> tuple[dict, dict]:
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                _, current = self.api("GET", f"/api/group-plans/{plan_id}")
                task = current["plan"]["tasks"][index]
                if task.get("runId"):
                    return current["plan"], task
                time.sleep(0.05)
            self.fail("等待群计划任务派发超时")

        _, first_task = wait_plan_task_dispatched(0)
        first_dispatch = self.stub.wait_dispatch(first_task["runId"])
        self.assertIn("执行阶段一", first_dispatch["body"]["step"]["instruction"])
        # Second task must wait for dependency.
        _, current_plan = self.api("GET", f"/api/group-plans/{plan_id}")
        self.assertIsNone(current_plan["plan"]["tasks"][1].get("runId"))
        self.complete_run(
            self.run_ctx_from_dispatch(first_dispatch),
            "阶段一完成",
            prefix="cb-group-one",
        )
        _, second_task = wait_plan_task_dispatched(1)
        second_dispatch = self.stub.wait_dispatch(second_task["runId"])
        self.assertIn("执行阶段二", second_dispatch["body"]["step"]["instruction"])
        self.assertIn("阶段一完成", second_dispatch["body"]["step"]["instruction"])
        self.complete_run(
            self.run_ctx_from_dispatch(second_dispatch),
            "阶段二完成",
            prefix="cb-group-two",
        )
        deadline = time.monotonic() + 8
        final_plan = {}
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            final_plan = current["plan"]
            if final_plan["status"] in ("completed", "failed"):
                break
            time.sleep(0.05)
        self.assertEqual(final_plan["status"], "completed", final_plan)
        deadline = time.monotonic() + 5
        plan_notified = False
        while time.monotonic() < deadline:
            plan_messages = self.session_view(group_session["id"])["messages"]
            if any(
                "群计划「双阶段计划」已完成" in message["text"]
                and "阶段一完成" in message["text"]
                and "阶段二完成" in message["text"]
                for message in plan_messages
            ):
                plan_notified = True
                break
            time.sleep(0.05)
        self.assertTrue(plan_notified, "群计划会话应收到最终结果回传")

        # A failed upstream task must cascade failure to dependents and converge the plan.
        failed_payload = self.tool_call(
            group_run,
            "group_plan",
            {
                "title": "失败级联计划",
                "tasks": [
                    {"title": "失败阶段", "instruction": "会失败", "assigneeBotId": "pi"},
                    {
                        "title": "下游阶段",
                        "instruction": "不应执行",
                        "assigneeBotId": bot["id"],
                        "dependsOn": [1],
                    },
                ],
            },
            "cb-group-plan-failing",
        )
        self.assertTrue(failed_payload["result"]["ok"], failed_payload)
        failed_plan_id = failed_payload["result"]["plan"]["id"]
        self.assertEqual(failed_payload["result"]["plan"]["status"], "running")

        def wait_plan_to_terminal(plan_id_value: str) -> dict:
            deadline = time.monotonic() + 8
            last = {}
            while time.monotonic() < deadline:
                _, current = self.api("GET", f"/api/group-plans/{plan_id_value}")
                last = current["plan"]
                if last["status"] in ("completed", "failed", "cancelled"):
                    return last
                time.sleep(0.05)
            self.fail(f"等待群计划收敛超时: {last}")

        failed_first_run = None
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{failed_plan_id}")
            task = current["plan"]["tasks"][0]
            if task.get("runId"):
                failed_first_run = task["runId"]
                break
            time.sleep(0.05)
        self.assertTrue(failed_first_run)
        failed_dispatch = self.stub.wait_dispatch(failed_first_run)
        failed_ctx = self.run_ctx_from_dispatch(failed_dispatch)
        missing = self.base_event(failed_ctx, "step_completed", "cb-group-fail-step")
        missing["status"] = "missing_output"
        status, receipt = self.callback(missing)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "fail", receipt)
        settled = self.base_event(failed_ctx, "settled", "cb-group-fail-settled")
        settled.update(
            {
                "runtimeStatus": "failed",
                "error": {"code": "STEP_FAILED", "message": "平台裁决该步骤失败"},
            }
        )
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        failed_plan = wait_plan_to_terminal(failed_plan_id)
        self.assertEqual(failed_plan["status"], "failed", failed_plan)
        self.assertEqual(failed_plan["tasks"][1]["status"], "failed", failed_plan)
        self.assertIn("DEPENDENCY_FAILED", failed_plan["tasks"][1]["error"] or "")
        self.assertIsNone(failed_plan["tasks"][1].get("runId"))

    def test_parent_bot_wake_and_group_plan_cancel_retry_concurrency(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, ["ask_bot"])
        status, created_bot = self.api(
            "POST", "/api/bots/from-role", {"roleId": "coder", "name": "WakeBot"}
        )
        self.assertEqual(status, 201, created_bot)
        bot = created_bot["bot"]
        status, contact = self.api(
            "POST",
            "/api/bot-contacts/request",
            {"botId": "pi", "targetBotId": bot["id"]},
        )
        self.assertEqual(status, 201, contact)
        status, _ = self.api(
            "POST", f"/api/bot-contacts/{contact['id']}/approve", {}
        )
        self.assertEqual(status, 200)

        # 父会话已空闲时，子 Bot 完成应自动唤醒父会话并携带结果
        parent_session = self.create_session({"title": "父会话唤醒"})
        parent_run = self.create_run(parent_session["id"], "发起异步询问")
        payload = self.tool_call(
            parent_run,
            "ask_bot",
            {"toBotId": bot["id"], "body": "请计算并回报"},
            "cb-p4-ask",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        target_run_id = payload["result"]["runId"]
        target_dispatch = self.stub.wait_dispatch(target_run_id)
        self.complete_run(parent_run, "父先结束", prefix="cb-p4-parent")
        self.assertEqual(self.run_view(parent_run["run_id"])["status"], "completed")
        self.complete_run(
            self.run_ctx_from_dispatch(target_dispatch),
            "唤醒结果 42",
            prefix="cb-p4-target",
        )
        deadline = time.monotonic() + 8
        wake_request = None
        while time.monotonic() < deadline:
            with self.stub.lock:
                for request in self.stub.requests:
                    if request["path"] != "/v1/runs":
                        continue
                    body = request["body"]
                    if (
                        body.get("sessionId") == parent_session["id"]
                        and body.get("runId") != parent_run["run_id"]
                    ):
                        wake_request = request
                        break
                if wake_request is not None:
                    break
                self.stub.lock.wait(0.1)
        self.assertIsNotNone(wake_request, "目标 Bot 完成后应唤醒空闲父会话")
        wake_body = wake_request["body"]
        self.assertIn("唤醒结果 42", wake_body["step"]["instruction"])
        wake_ctx = {
            "session_id": parent_session["id"],
            "run_id": wake_body["runId"],
            "attempt_id": wake_body["attemptId"],
            "step_run_id": wake_body["step"]["stepRunId"],
            "step": wake_body["step"],
            "request": wake_body,
        }
        self.wait_run(wake_body["runId"], lambda r: r["status"] == "running", timeout=6)
        self.complete_run(wake_ctx, "父 Bot 已处理唤醒", prefix="cb-p4-wake-done")
        messages = self.session_view(parent_session["id"])["messages"]
        self.assertTrue(any("唤醒结果 42" in m["text"] for m in messages))
        self.assertTrue(
            any(
                m["role"] == "assistant" and "父 Bot 已处理唤醒" in m["text"]
                for m in messages
            )
        )

        # 群计划：maxConcurrent=1、取消活动任务、重试并回传结果
        status, group = self.api(
            "POST",
            "/api/groups",
            {
                "name": "P4群",
                "coordinatorBotId": "pi",
                "memberIds": ["pi", bot["id"]],
            },
        )
        self.assertEqual(status, 201, group)
        group_id = group["group"]["id"]
        group_session = self.create_session({"title": "P4群会话", "groupId": group_id})
        group_run = self.create_run(group_session["id"], "创建可取消计划")
        status, created_plan = self.api(
            "POST",
            f"/api/groups/{group_id}/plans",
            {
                "title": "取消重试计划",
                "sessionId": group_session["id"],
                "maxConcurrent": 1,
                "tasks": [
                    {"title": "并发A", "instruction": "执行 A", "assigneeBotId": "pi"},
                    {"title": "并发B", "instruction": "执行 B", "assigneeBotId": "pi"},
                ],
            },
        )
        self.assertEqual(status, 201, created_plan)
        plan_id = created_plan["plan"]["id"]
        self.assertEqual(created_plan["plan"]["maxConcurrent"], 1)
        status, overview = self.api("GET", "/api/collaboration/overview")
        self.assertEqual(status, 200, overview)
        self.assertTrue(any(plan["id"] == plan_id for plan in overview["plans"]))
        self.assertTrue(
            any(contact_item["id"] == contact["id"] for contact_item in overview["botContacts"])
        )
        status, listed_plans = self.api("GET", "/api/group-plans")
        self.assertEqual(status, 200, listed_plans)
        self.assertTrue(any(plan["id"] == plan_id for plan in listed_plans["plans"]))
        status, started = self.api("POST", f"/api/group-plans/{plan_id}/run")
        self.assertEqual(status, 200, started)

        first_task = None
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            tasks = current["plan"]["tasks"]
            if any(task.get("runId") for task in tasks):
                first_task = next(task for task in tasks if task.get("runId"))
                break
            time.sleep(0.05)
        self.assertIsNotNone(first_task)
        first_run_id = first_task["runId"]
        self.stub.wait_dispatch(first_run_id)
        time.sleep(0.35)
        _, current = self.api("GET", f"/api/group-plans/{plan_id}")
        self.assertEqual(
            len([task for task in current["plan"]["tasks"] if task.get("runId")]),
            1,
            current,
        )

        status, cancelled = self.api("POST", f"/api/group-plans/{plan_id}/cancel")
        self.assertEqual(status, 200, cancelled)
        self.assertEqual(cancelled["plan"]["status"], "cancelled")
        self.assertTrue(
            all(task["status"] == "cancelled" for task in cancelled["plan"]["tasks"])
        )
        self.assertTrue(self.run_view(first_run_id)["cancelRequested"])
        first_dispatch = self.stub.wait_dispatch(first_run_id)
        first_ctx = self.run_ctx_from_dispatch(first_dispatch)
        settled = self.base_event(first_ctx, "settled", "cb-p4-cancel-settled")
        settled["runtimeStatus"] = "cancelled"
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)

        status, retried = self.api("POST", f"/api/group-plans/{plan_id}/retry")
        self.assertEqual(status, 200, retried)
        self.assertEqual(retried["plan"]["status"], "running")
        retry_task = None
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            for task in current["plan"]["tasks"]:
                run_id = task.get("runId")
                if run_id and run_id != first_run_id:
                    retry_task = task
                    break
            if retry_task is not None:
                break
            time.sleep(0.05)
        self.assertIsNotNone(retry_task, "重试后应重新派发任务")
        retry_run_id = retry_task["runId"]
        self.stub.wait_dispatch(retry_run_id)
        time.sleep(0.3)
        _, current = self.api("GET", f"/api/group-plans/{plan_id}")
        self.assertEqual(
            len([task for task in current["plan"]["tasks"] if task.get("runId")]),
            1,
            current,
        )
        retry_dispatch = self.stub.wait_dispatch(retry_run_id)
        self.complete_run(
            self.run_ctx_from_dispatch(retry_dispatch),
            "A重试完成",
            prefix="cb-p4-retry-a",
        )

        second_task = None
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            for task in current["plan"]["tasks"]:
                if task["id"] != retry_task["id"] and task.get("runId"):
                    second_task = task
                    break
            if second_task is not None:
                break
            time.sleep(0.05)
        self.assertIsNotNone(second_task, "第一个任务完成后应派发第二个任务")
        self.assertNotEqual(second_task["runId"], first_run_id)
        second_dispatch = self.stub.wait_dispatch(second_task["runId"])
        self.complete_run(
            self.run_ctx_from_dispatch(second_dispatch),
            "B重试完成",
            prefix="cb-p4-retry-b",
        )
        deadline = time.monotonic() + 8
        final_plan = {}
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            final_plan = current["plan"]
            if final_plan["status"] in ("completed", "failed"):
                break
            time.sleep(0.05)
        self.assertEqual(final_plan["status"], "completed", final_plan)
        deadline = time.monotonic() + 5
        plan_backfilled = False
        while time.monotonic() < deadline:
            plan_messages = self.session_view(group_session["id"])["messages"]
            if any(
                "群计划「取消重试计划」已完成" in m["text"]
                and "A重试完成" in m["text"]
                and "B重试完成" in m["text"]
                for m in plan_messages
            ):
                plan_backfilled = True
                break
            time.sleep(0.05)
        self.assertTrue(plan_backfilled, "重试完成的群计划结果应回传到群会话")

    def test_workflow_dependency_graph_progress(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        workflow = [
            {
                "stepId": "one",
                "stageId": "draft",
                "instruction": "第一步",
                "outputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            },
            {
                "stepId": "two",
                "stageId": "build",
                "instruction": "第二步",
                "outputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            },
            {
                "stepId": "three",
                "stageId": "review",
                "instruction": "第三步",
                "outputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            },
        ]
        session = self.create_session(
            {
                "title": "工作流依赖图",
                "workflow": workflow,
                "taskPolicy": {"requireApprovalSteps": ["three"]},
            }
        )

        def graph_view() -> dict:
            payload = self.session_view(session["id"])
            self.assertIn("workflowGraph", payload)
            return payload["workflowGraph"]

        graph = graph_view()
        self.assertEqual(len(graph["nodes"]), 3)
        self.assertEqual(len(graph["edges"]), 2)
        self.assertEqual([len(layer) for layer in graph["layers"]], [1, 1, 1])
        self.assertEqual(
            [node["status"] for node in graph["nodes"]],
            ["pending", "pending", "pending"],
        )
        self.assertEqual(
            [node["stepId"] for node in graph["nodes"]], ["one", "two", "three"]
        )
        self.assertEqual(
            [node["approvalRequired"] for node in graph["nodes"]],
            [False, False, True],
        )
        first_id = graph["nodes"][0]["id"]
        second_id = graph["nodes"][1]["id"]
        third_id = graph["nodes"][2]["id"]
        self.assertEqual(
            graph["edges"],
            [
                {"from": first_id, "to": second_id},
                {"from": second_id, "to": third_id},
            ],
        )
        self.assertIsNone(graph["runId"])

        run = self.create_run(session["id"], "执行工作流依赖图")
        self.wait_run(run["run_id"], lambda r: r["status"] == "running")
        graph = graph_view()
        self.assertEqual(
            [node["status"] for node in graph["nodes"]],
            ["running", "pending", "pending"],
        )
        self.assertEqual(graph["runId"], run["run_id"])
        self.assertEqual(graph["stepIndex"], 0)

        step_one = self.base_event(run, "step_completed", "cb-wfgraph-one")
        step_one.update({"status": "submitted", "output": {"text": "第一步完成"}})
        status, receipt = self.callback(step_one)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "next")
        run["step_run_id"] = receipt["stepAction"]["step"]["stepRunId"]
        graph = graph_view()
        self.assertEqual(
            [node["status"] for node in graph["nodes"]],
            ["completed", "running", "pending"],
        )
        self.assertEqual(graph["stepIndex"], 1)

        step_two = self.base_event(run, "step_completed", "cb-wfgraph-two")
        step_two.update({"status": "submitted", "output": {"text": "第二步完成"}})
        status, receipt = self.callback(step_two)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "suspend", receipt)
        graph = graph_view()
        self.assertEqual(
            [node["status"] for node in graph["nodes"]],
            ["completed", "completed", "waiting_approval"],
        )

        status, approvals = self.api(
            "GET", f"/api/approvals?status=pending&runId={run['run_id']}"
        )
        self.assertEqual(status, 200, approvals)
        approval = next(
            item
            for item in approvals["approvals"]
            if item["toolName"] == "step_approval:three"
        )
        status, decided = self.api(
            "POST",
            f"/api/approvals/{approval['id']}/decide",
            {"decision": "approve", "scope": "once"},
        )
        self.assertEqual(status, 200, decided)
        dispatches = self.stub.wait_dispatches(run["run_id"], 2, timeout=6)
        resume_body = dispatches[1]["body"]
        self.assertEqual(resume_body["step"]["stepId"], "three")
        self.wait_run(
            run["run_id"],
            lambda r: r["status"] == "running"
            and r["attemptId"] == resume_body["attemptId"],
        )
        graph = graph_view()
        self.assertEqual(
            [node["status"] for node in graph["nodes"]],
            ["completed", "completed", "running"],
        )
        self.assertEqual(graph["stepIndex"], 2)

        resume_ctx = {
            "session_id": session["id"],
            "run_id": run["run_id"],
            "attempt_id": resume_body["attemptId"],
            "step_run_id": resume_body["step"]["stepRunId"],
            "step": resume_body["step"],
            "request": resume_body,
        }
        self.complete_run(resume_ctx, "第三步完成", prefix="cb-wfgraph-three")
        view = self.session_view(session["id"])
        self.assertEqual(view["latestRun"]["status"], "completed")
        graph = view["workflowGraph"]
        self.assertEqual(
            [node["status"] for node in graph["nodes"]],
            ["completed", "completed", "completed"],
        )

        # 失败步骤在图中显示 failed，下游保持 pending。
        failed_session = self.create_session(
            {
                "title": "失败工作流图",
                "workflow": [
                    {"stepId": "ok", "instruction": "成功步骤"},
                    {"stepId": "bad", "instruction": "失败步骤"},
                ],
            }
        )
        failed_run = self.create_run(failed_session["id"], "触发失败图")
        self.wait_run(failed_run["run_id"], lambda r: r["status"] == "running")
        bad = self.base_event(failed_run, "step_completed", "cb-wfgraph-bad-step")
        bad.update({"status": "submitted", "output": {"unexpected": 1}})
        status, receipt = self.callback(bad)
        self.assertEqual(status, 200, receipt)
        self.assertEqual(receipt["stepAction"]["action"], "fail")
        settled = self.base_event(failed_run, "settled", "cb-wfgraph-bad-settled")
        settled.update(
            {
                "runtimeStatus": "failed",
                "error": {"code": "STEP_FAILED", "message": "平台裁决该步骤失败"},
            }
        )
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        failed_graph = self.session_view(failed_session["id"])["workflowGraph"]
        self.assertEqual(
            [node["status"] for node in failed_graph["nodes"]],
            ["failed", "pending"],
        )
        self.assertEqual(len(failed_graph["edges"]), 1)
        self.assertEqual(failed_graph["runId"], failed_run["run_id"])

    def test_group_plan_dependency_graph(self) -> None:
        status, group = self.api(
            "POST",
            "/api/groups",
            {"name": "依赖图群", "coordinatorBotId": "pi", "memberIds": ["pi"]},
        )
        self.assertEqual(status, 201, group)
        group_id = group["group"]["id"]
        status, created = self.api(
            "POST",
            f"/api/groups/{group_id}/plans",
            {
                "title": "菱形依赖图",
                "tasks": [
                    {"title": "根任务", "instruction": "根", "assigneeBotId": "pi"},
                    {
                        "title": "左分支",
                        "instruction": "左",
                        "assigneeBotId": "pi",
                        "dependsOn": [1],
                    },
                    {
                        "title": "右分支",
                        "instruction": "右",
                        "assigneeBotId": "pi",
                        "dependsOn": [1],
                    },
                    {
                        "title": "汇总",
                        "instruction": "汇总",
                        "assigneeBotId": "pi",
                        "dependsOn": [2, 3],
                    },
                ],
            },
        )
        self.assertEqual(status, 201, created)
        plan = created["plan"]
        plan_id = plan["id"]
        ids = [task["id"] for task in plan["tasks"]]
        graph = plan["dependencyGraph"]
        self.assertEqual(len(graph["nodes"]), 4)
        self.assertEqual(len(graph["edges"]), 4)
        edges = {(edge["from"], edge["to"]) for edge in graph["edges"]}
        self.assertEqual(
            edges,
            {
                (ids[0], ids[1]),
                (ids[0], ids[2]),
                (ids[1], ids[3]),
                (ids[2], ids[3]),
            },
        )
        self.assertEqual([len(layer) for layer in graph["layers"]], [1, 2, 1])
        self.assertEqual(graph["layers"][0], [ids[0]])
        self.assertEqual(set(graph["layers"][1]), {ids[1], ids[2]})
        self.assertEqual(graph["layers"][2], [ids[3]])
        by_id = {node["id"]: node for node in graph["nodes"]}
        self.assertEqual(by_id[ids[0]]["layer"], 0)
        self.assertEqual(by_id[ids[1]]["layer"], 1)
        self.assertEqual(by_id[ids[2]]["layer"], 1)
        self.assertEqual(by_id[ids[3]]["layer"], 2)
        self.assertFalse(graph["hasCycle"])
        self.assertFalse(graph["hasMissingDependencies"])
        status, fetched = self.api("GET", f"/api/group-plans/{plan_id}")
        self.assertEqual(status, 200, fetched)
        self.assertEqual(
            fetched["plan"]["dependencyGraph"]["edges"], graph["edges"]
        )
        status, overview = self.api("GET", "/api/collaboration/overview")
        self.assertEqual(status, 200, overview)
        self.assertTrue(
            any(
                item["id"] == plan_id
                and item.get("dependencyGraph", {}).get("layers") == graph["layers"]
                for item in overview["plans"]
            ),
            overview,
        )

        status, cycle_created = self.api(
            "POST",
            f"/api/groups/{group_id}/plans",
            {
                "title": "循环依赖图",
                "tasks": [
                    {"title": "循环A", "instruction": "A", "dependsOn": [2]},
                    {"title": "循环B", "instruction": "B", "dependsOn": [1]},
                ],
            },
        )
        self.assertEqual(status, 201, cycle_created)
        cycle_graph = cycle_created["plan"]["dependencyGraph"]
        self.assertTrue(cycle_graph["hasCycle"])
        self.assertEqual(len(cycle_graph["layers"]), 1)
        self.assertEqual(len(cycle_graph["layers"][0]), 2)
        self.assertTrue(all(node["inCycle"] for node in cycle_graph["nodes"]))
        self.assertEqual(len(cycle_graph["edges"]), 2)

        status, missing_created = self.api(
            "POST",
            f"/api/groups/{group_id}/plans",
            {
                "title": "缺失依赖图",
                "tasks": [
                    {"title": "孤立任务", "instruction": "M", "dependsOn": ["ghost-task"]}
                ],
            },
        )
        self.assertEqual(status, 201, missing_created)
        missing_graph = missing_created["plan"]["dependencyGraph"]
        self.assertTrue(missing_graph["hasMissingDependencies"])
        self.assertEqual(missing_graph["edges"], [])
        self.assertEqual(
            missing_graph["nodes"][0]["missingDependencies"], ["ghost-task"]
        )
        self.assertFalse(missing_graph["nodes"][0]["inCycle"])
        self.assertEqual(len(missing_graph["layers"]), 1)

    def test_group_plan_explicit_timeout_and_retry(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        status, group = self.api(
            "POST",
            "/api/groups",
            {"name": "超时测试群", "coordinatorBotId": "pi", "memberIds": ["pi"]},
        )
        self.assertEqual(status, 201, group)
        group_id = group["group"]["id"]
        group_session = self.create_session({"title": "超时群会话", "groupId": group_id})
        group_run = self.create_run(group_session["id"], "创建超时计划")

        status, invalid = self.api(
            "POST",
            f"/api/groups/{group_id}/plans",
            {
                "title": "非法超时",
                "sessionId": group_session["id"],
                "timeoutSeconds": 0,
                "tasks": [{"title": "任务", "instruction": "不会执行", "assigneeBotId": "pi"}],
            },
        )
        self.assertEqual(status, 400, invalid)
        self.assertEqual(invalid["error"]["code"], "INVALID_GROUP_PLAN")

        status, created = self.api(
            "POST",
            f"/api/groups/{group_id}/plans",
            {
                "title": "显式超时计划",
                "sessionId": group_session["id"],
                "maxConcurrent": 1,
                "timeoutSeconds": 2,
                "tasks": [
                    {"title": "超时任务A", "instruction": "执行 A", "assigneeBotId": "pi"},
                    {
                        "title": "超时任务B",
                        "instruction": "执行 B",
                        "assigneeBotId": "pi",
                        "dependsOn": [1],
                    },
                ],
            },
        )
        self.assertEqual(status, 201, created)
        plan = created["plan"]
        plan_id = plan["id"]
        self.assertEqual(plan["timeoutSeconds"], 2)
        self.assertIsNone(plan.get("deadlineAt"))
        status, started = self.api("POST", f"/api/group-plans/{plan_id}/run")
        self.assertEqual(status, 200, started)
        old_deadline = datetime.fromisoformat(
            started["plan"]["deadlineAt"].replace("Z", "+00:00")
        )
        self.assertGreater(old_deadline, datetime.now(timezone.utc))

        first_task = None
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            plan_now = current["plan"]
            if plan_now["status"] == "failed":
                break
            if any(task.get("runId") for task in plan_now["tasks"]):
                first_task = next(
                    task for task in plan_now["tasks"] if task.get("runId")
                )
                if first_task is not None:
                    break
            time.sleep(0.05)
        self.assertIsNotNone(first_task, "超时前应派发首个任务")
        first_run_id = first_task["runId"]
        self.stub.wait_dispatch(first_run_id)

        deadline = time.monotonic() + 8
        timed_out_plan = {}
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            timed_out_plan = current["plan"]
            if timed_out_plan["status"] == "failed":
                break
            time.sleep(0.05)
        self.assertEqual(timed_out_plan["status"], "failed", timed_out_plan)
        self.assertIn("PLAN_TIMEOUT", timed_out_plan["error"] or "")
        for task in timed_out_plan["tasks"]:
            self.assertEqual(task["status"], "failed", task)
            self.assertIn("PLAN_TIMEOUT", task["error"] or "")
        self.assertTrue(self.run_view(first_run_id)["cancelRequested"])
        self.stub.wait_cancel(first_run_id, timeout=5)

        deadline = time.monotonic() + 5
        timeout_notified = False
        while time.monotonic() < deadline:
            plan_messages = self.session_view(group_session["id"])["messages"]
            if any(
                "群计划「显式超时计划」已超时" in message["text"]
                and "PLAN_TIMEOUT" in message["text"]
                for message in plan_messages
            ):
                timeout_notified = True
                break
            time.sleep(0.05)
        self.assertTrue(timeout_notified, "群计划超时应通知计划会话")

        first_ctx = self.run_ctx_from_dispatch(self.stub.wait_dispatch(first_run_id))
        settled = self.base_event(first_ctx, "settled", "cb-timeout-cancelled")
        settled["runtimeStatus"] = "cancelled"
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        self.assertEqual(
            self.run_view(first_run_id)["status"], "cancelled"
        )

        retry_started = datetime.now(timezone.utc)
        status, retried = self.api("POST", f"/api/group-plans/{plan_id}/retry")
        self.assertEqual(status, 200, retried)
        self.assertEqual(retried["plan"]["status"], "running")
        self.assertIsNone(retried["plan"].get("error"))
        self.assertEqual(retried["plan"]["timeoutSeconds"], 2)
        retry_deadline = datetime.fromisoformat(
            retried["plan"]["deadlineAt"].replace("Z", "+00:00")
        )
        self.assertGreaterEqual(retry_deadline, retry_started)
        self.assertTrue(
            all(task["status"] == "pending" for task in retried["plan"]["tasks"])
        )

        retry_first = None
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            for task in current["plan"]["tasks"]:
                run_id = task.get("runId")
                if run_id and run_id != first_run_id:
                    retry_first = task
                    break
            if retry_first is not None:
                break
            time.sleep(0.05)
        self.assertIsNotNone(retry_first, "重试后应重新派发任务")
        retry_first_dispatch = self.stub.wait_dispatch(retry_first["runId"])
        self.complete_run(
            self.run_ctx_from_dispatch(retry_first_dispatch),
            "超时重试 A 完成",
            prefix="cb-timeout-retry-a",
        )

        retry_second = None
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            for task in current["plan"]["tasks"]:
                if task["id"] != retry_first["id"] and task.get("runId"):
                    retry_second = task
                    break
            if retry_second is not None:
                break
            time.sleep(0.05)
        self.assertIsNotNone(retry_second, "重试下游任务应被派发")
        retry_second_dispatch = self.stub.wait_dispatch(retry_second["runId"])
        self.complete_run(
            self.run_ctx_from_dispatch(retry_second_dispatch),
            "超时重试 B 完成",
            prefix="cb-timeout-retry-b",
        )
        deadline = time.monotonic() + 8
        final_plan = {}
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            final_plan = current["plan"]
            if final_plan["status"] in ("completed", "failed"):
                break
            time.sleep(0.05)
        self.assertEqual(final_plan["status"], "completed", final_plan)
        self.assertIsNone(final_plan.get("error"))
        deadline = time.monotonic() + 5
        retry_notified = False
        while time.monotonic() < deadline:
            plan_messages = self.session_view(group_session["id"])["messages"]
            if any(
                "群计划「显式超时计划」已完成" in message["text"]
                and "超时重试 A 完成" in message["text"]
                and "超时重试 B 完成" in message["text"]
                for message in plan_messages
            ):
                retry_notified = True
                break
            time.sleep(0.05)
        self.assertTrue(retry_notified, "重试完成结果应回传计划会话")

    def test_group_plan_and_task_monitor_recovery_after_restart(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            ["group_plan", "group_pause", "task_spawn"],
        )
        status, group = self.api(
            "POST",
            "/api/groups",
            {"name": "恢复测试群", "coordinatorBotId": "pi", "memberIds": ["pi"]},
        )
        self.assertEqual(status, 201, group)
        group_id = group["group"]["id"]
        group_session = self.create_session({"title": "恢复测试群会话", "groupId": group_id})
        group_run = self.create_run(group_session["id"], "创建恢复计划")
        payload = self.tool_call(
            group_run,
            "group_plan",
            {
                "title": "重启恢复计划",
                "tasks": [
                    {"title": "阶段一", "instruction": "执行阶段一", "assigneeBotId": "pi"},
                    {
                        "title": "阶段二",
                        "instruction": "执行阶段二",
                        "assigneeBotId": "pi",
                        "dependsOn": [1],
                    },
                ],
            },
            "cb-recovery-plan",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        plan_id = payload["result"]["plan"]["id"]
        deadline = time.monotonic() + 8
        first_run_id = None
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            task = current["plan"]["tasks"][0]
            if task.get("runId"):
                first_run_id = task["runId"]
                break
            time.sleep(0.05)
        self.assertTrue(first_run_id, payload)
        self.stub.wait_dispatch(first_run_id)

        # Restart platformd while the plan is running and task 1 is active.
        self.stop_platformd()
        self.proc = self.start_platformd()
        deadline = time.monotonic() + 8
        recovered_plan = {}
        while time.monotonic() < deadline:
            _, current = self.api("GET", f"/api/group-plans/{plan_id}")
            recovered_plan = current["plan"]
            if recovered_plan["status"] in ("completed", "failed", "cancelled"):
                break
            time.sleep(0.05)
        self.assertEqual(recovered_plan["status"], "failed", recovered_plan)
        self.assertEqual(recovered_plan["tasks"][0]["status"], "failed", recovered_plan)
        self.assertIn("RUN_INTERRUPTED", recovered_plan["tasks"][0]["error"] or "")
        self.assertEqual(recovered_plan["tasks"][1]["status"], "failed", recovered_plan)
        self.assertIn("DEPENDENCY_FAILED", recovered_plan["tasks"][1]["error"] or "")

        # Recovered task monitor should also converge after a second restart.
        session = self.create_session({"title": "重启任务会话"})
        run = self.create_run(session["id"], "派发重启任务")
        payload = self.tool_call(
            run,
            "task_spawn",
            {"title": "恢复子任务", "instruction": "执行恢复子任务"},
            "cb-recovery-task-spawn",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        task_id = payload["result"]["task"]["id"]
        task_run_id = payload["result"]["task"]["runId"]
        self.assertTrue(task_run_id, payload)
        self.stub.wait_dispatch(task_run_id)
        self.stop_platformd()
        self.proc = self.start_platformd()
        deadline = time.monotonic() + 8
        task_view = {}
        while time.monotonic() < deadline:
            status, got = self.api("GET", f"/api/tasks/{task_id}")
            self.assertEqual(status, 200, got)
            task_view = got["task"]
            if task_view["status"] in ("completed", "failed", "cancelled"):
                break
            time.sleep(0.05)
        self.assertEqual(task_view["status"], "failed", task_view)
        self.assertIn("RUN_INTERRUPTED", task_view["error"] or "")

    def test_code_patch_browser_request_sandbox_and_background_recovery(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "write_file",
                "apply_patch",
                "browser_request",
                "browser_download",
                "browser_open",
                "browser_cookies",
                "browser_new_tab",
                "browser_switch_tab",
                "browser_upload",
                "browser_close",
                "python_run",
                "js_run",
                "background_command",
                "background_kill",
                "background_recover",
            ],
        )
        workdir = str(Path(self.tmp.name) / "tools-ws")
        session = self.create_session({"title": "工具测试", "workdir": workdir})
        run = self.create_run(session["id"], "工具能力测试")
        work = Path(workdir)

        payload = self.tool_call(
            run,
            "write_file",
            {
                "path": "main.py",
                "content": "def greet(name):\n    return name\n\nclass Greeter:\n    pass\n",
            },
            "cb-write-py",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run,
            "write_file",
            {"path": "patch.txt", "content": "hello\nworld\n"},
            "cb-write-patch",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            run,
            "apply_patch",
            {
                "patch": "--- a/patch.txt\n+++ b/patch.txt\n@@ -1,2 +1,2 @@\n hello\n-world\n+rust\n"
            },
            "cb-apply-patch",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual((work / "patch.txt").read_text(), "hello\nrust\n")

        payload = self.tool_call(
            run, "code_symbols", {"path": "main.py"}, "cb-code-symbols"
        )
        names = [symbol["name"] for symbol in payload["result"]["symbols"]]
        self.assertIn("greet", names)
        self.assertIn("Greeter", names)
        payload = self.tool_call(run, "code_outline", {"path": "main.py"}, "cb-code-outline")
        self.assertTrue(payload["result"]["symbols"])
        payload = self.tool_call(
            run, "code_navigate", {"symbol": "greet"}, "cb-code-nav"
        )
        self.assertTrue(payload["result"]["definitions"])
        self.assertTrue(payload["result"]["references"])
        payload = self.tool_call(run, "code_map", {}, "cb-code-map")
        self.assertTrue(any(f["path"] == "main.py" for f in payload["result"]["files"]))

        class ToolsHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_GET(self) -> None:  # noqa: N802
                if self.path.startswith("/json"):
                    body = b'{"hello":"world"}'
                    ctype = "application/json"
                elif self.path.startswith("/file.bin"):
                    body = b"binary-payload"
                    ctype = "application/octet-stream"
                else:
                    body = b'<html><body><input type="file" id="upload" /></body></html>'
                    ctype = "text/html; charset=utf-8"
                self.send_response(200)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        tool_server = ThreadingHTTPServer(("127.0.0.1", 0), ToolsHandler)
        threading.Thread(target=tool_server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{tool_server.server_address[1]}"
        try:
            payload = self.tool_call(
                run,
                "browser_request",
                {"method": "GET", "url": f"{base}/json"},
                "cb-browser-request",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["json"]["hello"], "world")
            payload = self.tool_call(
                run,
                "browser_download",
                {"url": f"{base}/file.bin", "path": "downloaded.bin"},
                "cb-browser-download",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual((work / "downloaded.bin").read_bytes(), b"binary-payload")

            payload = self.tool_call(
                run, "browser_open", {"url": f"{base}/page"}, "cb-browser-open-ext"
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(run, "browser_cookies", {}, "cb-browser-cookies")
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(
                run,
                "browser_upload",
                {"selector": "input[type=file]", "path": "patch.txt"},
                "cb-browser-upload",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["method"], "cdp")
            payload = self.tool_call(
                run, "browser_new_tab", {"url": "about:blank"}, "cb-browser-new-tab"
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(run, "browser_tabs", {}, "cb-browser-tabs")
            self.assertGreaterEqual(len(payload["result"]["tabs"]), 2)
            first_tab = payload["result"]["tabs"][0]["id"]
            payload = self.tool_call(
                run,
                "browser_switch_tab",
                {"tabId": first_tab},
                "cb-browser-switch",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            payload = self.tool_call(run, "browser_close", {}, "cb-browser-close")
            self.assertTrue(payload["result"]["ok"], payload)
        finally:
            tool_server.shutdown()
            tool_server.server_close()

        payload = self.tool_call(run, "sandbox_adapters", {}, "cb-sandbox-adapters")
        sandbox_payload = payload
        adapter_ids = [a["id"] for a in sandbox_payload["result"]["adapters"]["adapters"]]
        self.assertIn("linux-bwrap", adapter_ids)
        self.assertIn("windows-sandbox", adapter_ids)
        self.assertIn("macos-sandbox", adapter_ids)
        payload = self.tool_call(
            run,
            "python_run",
            {"code": "print('py-ok')"},
            "cb-python-run",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("py-ok", payload["result"]["stdout"])
        js_available = next(
            a for a in sandbox_payload["result"]["adapters"]["adapters"] if a["id"] == "js-runtime"
        )["available"]
        if js_available:
            payload = self.tool_call(
                run, "js_run", {"code": "console.log('js-ok')"}, "cb-js-run"
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertIn("js-ok", payload["result"]["stdout"])

        payload = self.tool_call(
            run,
            "background_command",
            {"command": "sleep 5"},
            "cb-bg-recover-spawn",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        old_task_id = payload["result"]["taskId"]
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE background_tasks SET status = 'lost' WHERE id = ?",
                (old_task_id,),
            )
            db.commit()
        finally:
            db.close()
        payload = self.tool_call(
            run,
            "background_recover",
            {"taskId": old_task_id},
            "cb-bg-recover",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["recoveredFrom"], old_task_id)
        new_task = payload["result"]["task"]
        self.assertNotEqual(new_task["taskId"], old_task_id)
        payload = self.tool_call(
            run,
            "background_kill",
            {"taskId": new_task["taskId"]},
            "cb-bg-recover-kill",
        )
        self.assertTrue(payload["result"]["killRequested"], payload)


    def test_plugins_connectors_channels_media_and_auto_checks(self) -> None:
        self.set_policy(
            ALL_CAPABILITY_TOOLS,
            [
                "connector_call",
                "channel_send",
                "comfyui_workflow",
                "media_job_status",
                "calendar_add",
                "calendar_delete",
                "contacts_add",
                "contacts_delete",
            ],
        )
        workdir = str(Path(self.tmp.name) / "suite-ws")
        session = self.create_session({"title": "扩展能力", "workdir": workdir})
        run = self.create_run(session["id"], "扩展能力测试")
        work = Path(workdir)

        # Plugin package from a local directory.
        plugin_root = Path(self.tmp.name) / "demo-plugin"
        (plugin_root / ".claude-plugin").mkdir(parents=True)
        (plugin_root / ".claude-plugin" / "plugin.json").write_text(
            json.dumps(
                {
                    "name": "demo-plugin",
                    "version": "1.2.0",
                    "description": "本地测试插件",
                }
            ),
            encoding="utf-8",
        )
        (plugin_root / ".mcp.json").write_text(
            json.dumps(
                {
                    "mcpServers": {
                        "echo": {
                            "command": sys.executable,
                            "args": [str(ROOT / "e2e" / "mcp_test_server.py")],
                        }
                    }
                }
            ),
            encoding="utf-8",
        )
        skill_dir = plugin_root / "skills" / "hello"
        skill_dir.mkdir(parents=True)
        (skill_dir / "SKILL.md").write_text(
            "---\nname: plugin-hello\ndescription: 插件技能\n---\n# Hello\n",
            encoding="utf-8",
        )
        (skill_dir / "say.sh").write_text("#!/bin/sh\necho plugin-ok\n", encoding="utf-8")
        status, installed = self.api(
            "POST", "/api/plugins/install", {"path": str(plugin_root)}
        )
        self.assertEqual(status, 201, installed)
        plugin = installed["plugin"]
        self.assertEqual(plugin["name"], "demo-plugin")
        self.assertEqual(len(plugin["mcpServerIds"]), 1)
        self.assertEqual(len(plugin["skillIds"]), 1)
        status, mcp_list = self.api("GET", "/api/mcp-servers")
        self.assertEqual(status, 200, mcp_list)
        self.assertTrue(any(s["name"] == "demo-plugin:echo" for s in mcp_list["servers"]))
        status, tools_payload = self.api(
            "GET", f"/api/mcp-servers/{plugin['mcpServerIds'][0]}/tools"
        )
        self.assertEqual(status, 200, tools_payload)
        self.assertIn("echo", [t["name"] for t in tools_payload["tools"]])
        status, disabled = self.api("POST", f"/api/plugins/{plugin['id']}/disable")
        self.assertEqual(status, 200, disabled)
        self.assertFalse(disabled["plugin"]["enabled"])
        status, enabled = self.api("POST", f"/api/plugins/{plugin['id']}/enable")
        self.assertEqual(status, 200, enabled)
        self.assertTrue(enabled["plugin"]["enabled"])
        status, removed = self.api("DELETE", f"/api/plugins/{plugin['id']}")
        self.assertEqual(status, 200, removed)
        status, mcp_after = self.api("GET", "/api/mcp-servers")
        self.assertFalse(any(s["name"] == "demo-plugin:echo" for s in mcp_after["servers"]))

        # Local stub server for connectors, channel replies and ComfyUI.
        received: list[dict] = []

        class SuiteHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def _send_json(self, payload: dict) -> None:
                body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0") or 0)
                raw = self.rfile.read(length) if length else b""
                body = json.loads(raw.decode("utf-8")) if raw else {}
                received.append(
                    {
                        "path": self.path,
                        "headers": {k.lower(): v for k, v in self.headers.items()},
                        "body": body,
                    }
                )
                if self.path.startswith("/comfy/prompt"):
                    self._send_json({"prompt_id": "p1"})
                elif self.path.startswith("/connector"):
                    self._send_json({"received": body})
                else:
                    self._send_json({"ok": True})

            def do_GET(self) -> None:  # noqa: N802
                if self.path.startswith("/comfy/history/p1"):
                    self._send_json(
                        {
                            "p1": {
                                "outputs": {
                                    "9": {
                                        "images": [
                                            {
                                                "filename": "out.png",
                                                "subfolder": "",
                                                "type": "output",
                                            }
                                        ]
                                    }
                                }
                            }
                        }
                    )
                elif self.path.startswith("/comfy/view"):
                    data = b"\x89PNG\r\n\x1a\ncomfy-bytes"
                    self.send_response(200)
                    self.send_header("Content-Type", "image/png")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                else:
                    self._send_json({"ok": True})

        server = ThreadingHTTPServer(("127.0.0.1", 0), SuiteHandler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_address[1]}"
        try:
            status, payload = self.api(
                "PUT", "/api/secrets/CONN_TOKEN", {"value": "conn-secret"}
            )
            self.assertEqual(status, 200, payload)
            status, connector = self.api(
                "POST",
                "/api/connectors",
                {
                    "name": "EchoConnector",
                    "kind": "http",
                    "endpoint": f"{base}/connector",
                    "tokenEnv": "CONN_TOKEN",
                },
            )
            self.assertEqual(status, 201, connector)
            connector_id = connector["connector"]["id"]
            payload = self.tool_call(
                run,
                "connector_call",
                {
                    "connectorId": connector_id,
                    "path": "action",
                    "method": "POST",
                    "body": {"hello": "conn"},
                },
                "cb-connector-call",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["response"]["received"]["hello"], "conn")
            conn_request = next(r for r in received if r["path"].startswith("/connector"))
            self.assertEqual(conn_request["headers"].get("authorization"), "Bearer conn-secret")
            status, _ = self.api("DELETE", f"/api/connectors/{connector_id}")
            self.assertEqual(status, 200)

            # Calendar and contacts tools.
            payload = self.tool_call(
                run,
                "calendar_add",
                {"title": "项目例会", "startAt": "2026-12-20T10:00:00Z"},
                "cb-cal-add",
            )
            event_id = payload["result"]["event"]["id"]
            payload = self.tool_call(run, "calendar_list", {}, "cb-cal-list")
            self.assertTrue(any(e["id"] == event_id for e in payload["result"]["events"]))
            payload = self.tool_call(run, "calendar_delete", {"id": event_id}, "cb-cal-del")
            self.assertTrue(payload["result"]["removed"], payload)
            payload = self.tool_call(
                run,
                "contacts_add",
                {"name": "Alice", "email": "alice@example.com"},
                "cb-contact-add",
            )
            contact_id = payload["result"]["contact"]["id"]
            payload = self.tool_call(
                run, "contacts_search", {"q": "Alice"}, "cb-contact-search"
            )
            self.assertTrue(any(c["id"] == contact_id for c in payload["result"]["contacts"]))
            payload = self.tool_call(
                run, "contacts_delete", {"id": contact_id}, "cb-contact-del"
            )
            self.assertTrue(payload["result"]["removed"], payload)

            # Native channel adapters and outbound payload shapes.
            status, created = self.api(
                "POST",
                "/api/channels",
                {"name": "Slack 测试", "kind": "slack", "replyUrl": f"{base}/reply"},
            )
            self.assertEqual(status, 201, created)
            channel_id = created["channel"]["id"]
            channel_secret = created["secret"]
            self.assertEqual(created["channel"]["kind"], "slack")
            status, challenge = self.request(
                "POST",
                f"/api/channels/{channel_id}/native/slack",
                {"type": "url_verification", "challenge": "slack-challenge"},
                headers={"Authorization": f"Bearer {channel_secret}"},
            )
            self.assertEqual(status, 200, challenge)
            self.assertEqual(challenge["challenge"], "slack-challenge")
            status, inbound = self.request(
                "POST",
                f"/api/channels/{channel_id}/native/slack",
                {"event": {"text": "来自 Slack 的消息"}},
                headers={"Authorization": f"Bearer {channel_secret}"},
            )
            self.assertEqual(status, 200, inbound)
            dispatch = self.stub.wait_dispatch(inbound["runId"])
            self.assertIn("来自 Slack 的消息", dispatch["body"]["step"]["instruction"])
            ctx = self.run_ctx_from_dispatch(dispatch)
            settled = self.base_event(ctx, "settled", "cb-slack-settled")
            settled["runtimeStatus"] = "cancelled"
            self.assertEqual(self.callback(settled)[0], 200)
            payload = self.tool_call(
                run,
                "channel_send",
                {"channelId": channel_id, "text": "Slack 回复"},
                "cb-channel-send",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            replies = [r for r in received if r["path"] == "/reply"]
            self.assertTrue(
                any(r["body"] == {"text": "Slack 回复"} for r in replies), replies
            )

            for kind, payload_body, expected_key in [
                ("feishu", {"type": "url_verification", "challenge": "fs"}, "challenge"),
                ("wecom", {"msgtype": "text", "text": {"content": "企微消息"}}, "errcode"),
                ("wechat", {"xml": "<xml><Content><![CDATA[微信消息]]></Content></xml>"}, "replyXml"),
            ]:
                status, ch = self.api(
                    "POST", "/api/channels", {"name": f"{kind}测试", "kind": kind}
                )
                self.assertEqual(status, 201, ch)
                cid = ch["channel"]["id"]
                secret = ch["secret"]
                status, body = self.request(
                    "POST",
                    f"/api/channels/{cid}/native/{kind}",
                    payload_body,
                    headers={"Authorization": f"Bearer {secret}"},
                )
                self.assertEqual(status, 200, body)
                self.assertIn(expected_key, body)
                if kind != "feishu":
                    dispatch = self.stub.wait_dispatch(body["runId"])
                    ctx = self.run_ctx_from_dispatch(dispatch)
                    settled = self.base_event(ctx, "settled", f"cb-{kind}-settled")
                    settled["runtimeStatus"] = "cancelled"
                    self.assertEqual(self.callback(settled)[0], 200)

            # ComfyUI workflow (sync and async).
            payload = self.tool_call(
                run,
                "comfyui_workflow",
                {"workflow": {"1": {"class_type": "Test"}}, "endpoint": f"{base}/comfy", "wait": True},
                "cb-comfy-sync",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertEqual(payload["result"]["status"], "completed")
            saved_files = payload["result"]["saved"]
            self.assertTrue(saved_files)
            self.assertTrue(Path(saved_files[0]["path"]).exists())
            payload = self.tool_call(
                run,
                "comfyui_workflow",
                {"workflow": {"1": {}}, "endpoint": f"{base}/comfy", "wait": False},
                "cb-comfy-async",
            )
            job_id = payload["result"]["jobId"]
            status, job = self.api("GET", f"/api/media-jobs/{job_id}")
            self.assertEqual(status, 200, job)
            self.assertEqual(job["job"]["status"], "completed")
        finally:
            server.shutdown()
            server.server_close()

        # Auto checks: manual run and scheduler trigger.
        status, created = self.api(
            "POST",
            "/api/auto-checks",
            {
                "title": "自动检查",
                "prompt": "执行自动检查",
                "schedule": "0 0 1 1 *",
                "enabled": True,
            },
        )
        self.assertEqual(status, 201, created)
        auto_id = created["autoCheck"]["id"]
        status, ran = self.api("POST", f"/api/auto-checks/{auto_id}/run")
        self.assertEqual(status, 200, ran)
        dispatch = self.stub.wait_dispatch(ran["started"]["runId"])
        ctx = self.run_ctx_from_dispatch(dispatch)
        settled = self.base_event(ctx, "settled", "cb-auto-manual-settled")
        settled["runtimeStatus"] = "cancelled"
        self.assertEqual(self.callback(settled)[0], 200)
        payload = self.tool_call(run, "auto_check_list", {}, "cb-auto-list")
        self.assertTrue(any(a["id"] == auto_id for a in payload["result"]["autoChecks"]))
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE auto_checks SET next_run_at = '2000-01-01T00:00:00Z' WHERE id = ?",
                (auto_id,),
            )
            db.commit()
        finally:
            db.close()
        deadline = time.monotonic() + 6
        new_run_id = None
        while time.monotonic() < deadline and new_run_id is None:
            for item in list(self.stub.requests):
                if item["path"] == "/v1/runs" and item["body"].get("runId") != ran["started"]["runId"]:
                    instruction = item["body"]["step"]["instruction"]
                    if "执行自动检查" in instruction:
                        new_run_id = item["body"]["runId"]
                        break
            if new_run_id is None:
                time.sleep(0.1)
        self.assertTrue(new_run_id, "自动检查调度器未触发")
        dispatch = self.stub.wait_dispatch(new_run_id)
        ctx = self.run_ctx_from_dispatch(dispatch)
        settled = self.base_event(ctx, "settled", "cb-auto-sched-settled")
        settled["runtimeStatus"] = "cancelled"
        self.assertEqual(self.callback(settled)[0], 200)

    def test_remote_acp_chat_history_export_and_mcp_remote(self) -> None:
        self.set_policy(ALL_CAPABILITY_TOOLS, [])
        session = self.create_session({"title": "远程与ACP"})
        run = self.create_run(session["id"], "搜索测试")
        self.complete_run(run, "imported-search-token", prefix="cb-chat-done")

        # Remote pairing and loopback commands.
        status, pair = self.api(
            "POST", "/api/remote/pair/request", {"deviceName": "test-phone"}
        )
        self.assertEqual(status, 201, pair)
        status, approved = self.api(
            "POST", "/api/remote/pair/approve", {"code": pair["code"]}
        )
        self.assertEqual(status, 200, approved)
        token = approved["token"]
        self.assertTrue(token.startswith("rpt_"))
        status, unauthorized = self.api("POST", "/api/remote/commands", {"kind": "ping"})
        self.assertEqual(status, 401, unauthorized)

        status, ping = self.request(
            "POST", "/api/remote/commands", {"kind": "ping"}, token=token
        )
        self.assertEqual(status, 200, ping)
        self.assertTrue(ping["result"]["pong"])
        status, sessions = self.request(
            "POST", "/api/remote/commands", {"kind": "list_sessions"}, token=token
        )
        self.assertEqual(status, 200, sessions)
        self.assertTrue(any(s["id"] == session["id"] for s in sessions["result"]["sessions"]))
        status, sent = self.request(
            "POST",
            "/api/remote/commands",
            {
                "kind": "send_message",
                "payload": {"sessionId": session["id"], "text": "手机发送消息"},
            },
            token=token,
        )
        self.assertEqual(status, 200, sent)
        remote_run_id = sent["result"]["started"]["runId"]
        remote_dispatch = self.stub.wait_dispatch(remote_run_id)
        status, got = self.request(
            "POST",
            "/api/remote/commands",
            {"kind": "get_run", "payload": {"runId": remote_run_id}},
            token=token,
        )
        self.assertEqual(status, 200, got)
        status, cancelled = self.request(
            "POST",
            "/api/remote/commands",
            {"kind": "cancel_run", "payload": {"runId": remote_run_id}},
            token=token,
        )
        self.assertEqual(status, 200, cancelled)
        self.stub.wait_cancel(remote_run_id)
        ctx = self.run_ctx_from_dispatch(remote_dispatch)
        settled = self.base_event(ctx, "settled", "cb-remote-settled")
        settled["runtimeStatus"] = "cancelled"
        self.assertEqual(self.callback(settled)[0], 200)
        status_run = self.create_run(session["id"], "状态工具")
        payload = self.tool_call(status_run, "remote_status", {}, "cb-remote-status")
        self.assertTrue(any(p["id"] == pair["pairId"] for p in payload["result"]["pairs"]))

        # ACP server endpoints.
        status, init = self.api(
            "POST",
            "/api/acp",
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
        )
        self.assertEqual(status, 200, init)
        self.assertEqual(init["result"]["protocolVersion"], 1)
        acp_cwd = str(Path(self.tmp.name) / "acp-ws")
        status, acp_session = self.api(
            "POST",
            "/api/acp",
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": {"cwd": acp_cwd},
            },
        )
        self.assertEqual(status, 200, acp_session)
        acp_sid = acp_session["result"]["sessionId"]
        status, acp_prompt = self.api(
            "POST",
            "/api/acp",
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/prompt",
                "params": {
                    "sessionId": acp_sid,
                    "prompt": [{"type": "text", "text": "ACP 服务端请求"}],
                },
            },
        )
        self.assertEqual(status, 200, acp_prompt)
        acp_run_id = acp_prompt["result"]["runId"]
        acp_dispatch = self.stub.wait_dispatch(acp_run_id)
        acp_ctx = self.run_ctx_from_dispatch(acp_dispatch)
        settled = self.base_event(acp_ctx, "settled", "cb-acp-server-settled")
        settled["runtimeStatus"] = "cancelled"
        self.assertEqual(self.callback(settled)[0], 200)

        # ACP external agent bridge (local mock agent).
        status, agent = self.api(
            "POST",
            "/api/external-agents",
            {
                "name": "mock-acp",
                "command": sys.executable,
                "args": [str(ROOT / "e2e" / "acp_mock_agent.py")],
            },
        )
        self.assertEqual(status, 201, agent)
        agent_id = agent["agent"]["id"]
        status, prompt_reply = self.api(
            "POST",
            f"/api/external-agents/{agent_id}/prompt",
            {"text": "hello", "cwd": acp_cwd},
        )
        self.assertEqual(status, 200, prompt_reply)
        self.assertIn("ACP mock reply", prompt_reply["text"])
        payload = self.tool_call(status_run, "acp_status", {}, "cb-acp-status")
        self.assertTrue(any(a["id"] == agent_id for a in payload["result"]["agents"]))
        settled = self.base_event(status_run, "settled", "cb-status-run-settled")
        settled["runtimeStatus"] = "cancelled"
        self.assertEqual(self.callback(settled)[0], 200)

        # Chat search / export / import / redacted logs.
        status, search = self.api("GET", "/api/chat/search?q=imported-search-token")
        self.assertEqual(status, 200, search)
        self.assertTrue(search["matches"])
        status, exported = self.api("GET", f"/api/sessions/{session['id']}/export")
        self.assertEqual(status, 200, exported)
        self.assertEqual(exported["session"]["id"], session["id"])
        self.assertTrue(exported["messages"])
        status, imported = self.api(
            "POST",
            "/api/sessions/import",
            {
                "session": {"title": "导入会话"},
                "messages": [
                    {"role": "user", "text": "imported-search-token 导入"},
                    {"role": "assistant", "text": "已导入"},
                ],
            },
        )
        self.assertEqual(status, 201, imported)
        self.assertEqual(imported["importedMessages"], 2)
        status, search_again = self.api("GET", "/api/chat/search?q=imported-search-token")
        self.assertGreaterEqual(len(search_again["matches"]), 2)

        leak_run = self.create_run(session["id"], "日志脱敏")
        payload = self.tool_call(
            leak_run,
            "write_file",
            {"path": "secret.txt", "content": "Bearer leaked-export-token"},
            "cb-log-secret",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        status, logs = self.api("GET", "/api/export/logs?redact=true")
        self.assertEqual(status, 200, logs)
        self.assertNotIn("leaked-export-token", json.dumps(logs, ensure_ascii=False))
        self.assertTrue(any(entry["detail"] == "[REDACTED]" or entry["detail"] is not None for entry in logs["entries"]))
        settled = self.base_event(leak_run, "settled", "cb-log-settled")
        settled["runtimeStatus"] = "cancelled"
        self.assertEqual(self.callback(settled)[0], 200)

        # Remote MCP server over HTTP stub.
        class McpHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0") or 0)
                message = json.loads(self.rfile.read(length).decode("utf-8"))
                method = message.get("method")
                if method == "tools/list":
                    result = {
                        "tools": [
                            {
                                "name": "remote_echo",
                                "description": "remote echo",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"text": {"type": "string"}},
                                    "required": ["text"],
                                },
                            }
                        ]
                    }
                else:
                    text = message.get("params", {}).get("arguments", {}).get("text", "")
                    result = {
                        "content": [{"type": "text", "text": f"echo:{text}"}],
                        "isError": False,
                    }
                body = json.dumps(
                    {"jsonrpc": "2.0", "id": message.get("id"), "result": result}
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        mcp_server = ThreadingHTTPServer(("127.0.0.1", 0), McpHandler)
        threading.Thread(target=mcp_server.serve_forever, daemon=True).start()
        try:
            status, remote = self.api(
                "POST",
                "/api/mcp-servers",
                {
                    "name": "remote-mcp",
                    "transport": "http",
                    "url": f"http://127.0.0.1:{mcp_server.server_address[1]}/mcp",
                    "enabled": True,
                    "autoApprove": True,
                },
            )
            self.assertEqual(status, 201, remote)
            remote_id = remote["server"]["id"]
            status, tools = self.api("GET", f"/api/mcp-servers/{remote_id}/tools")
            self.assertEqual(status, 200, tools)
            self.assertEqual(tools["tools"][0]["name"], "remote_echo")
            self.set_mcp_permission("ask")
            mcp_run = self.create_run(session["id"], "远程 MCP")
            tool_name = f"mcp__{remote_id}__remote_echo"
            self.assertIn(tool_name, [t["name"] for t in mcp_run["step"]["tools"]])
            payload = self.tool_call(
                mcp_run, tool_name, {"text": "hi"}, "cb-remote-mcp-call"
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertIn("echo:hi", json.dumps(payload["result"], ensure_ascii=False))
            settled = self.base_event(mcp_run, "settled", "cb-remote-mcp-settled")
            settled["runtimeStatus"] = "cancelled"
            self.assertEqual(self.callback(settled)[0], 200)
        finally:
            mcp_server.shutdown()
            mcp_server.server_close()

        if shutil.which("bwrap"):
            status, sandboxed = self.api(
                "POST",
                "/api/mcp-servers",
                {
                    "name": "sandboxed-mcp",
                    "command": sys.executable,
                    "args": [str(ROOT / "e2e" / "mcp_test_server.py")],
                    "enabled": True,
                    "sandbox": True,
                },
            )
            self.assertEqual(status, 201, sandboxed)
            sandbox_id = sandboxed["server"]["id"]
            status, tools = self.api("GET", f"/api/mcp-servers/{sandbox_id}/tools")
            self.assertEqual(status, 200, tools)
            self.assertIn("echo", [t["name"] for t in tools["tools"]])

    def test_config_auth_computer_stub_and_background_autorecover(self) -> None:
        self.stop_platformd()
        config = json.loads(self.config_path.read_text(encoding="utf-8"))
        config["listen"] = f"0.0.0.0:{self.port}"
        config["apiToken"] = "mgmt-secret-token"
        self.config_path.write_text(json.dumps(config), encoding="utf-8")
        bad = subprocess.run(
            [str(PLATFORMD), str(self.config_path)],
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("回环", bad.stdout + bad.stderr)

        config["listen"] = f"127.0.0.1:{self.port}"
        config["background"] = {"recoverOnStart": True, "maxRecover": 5}
        self.config_path.write_text(json.dumps(config), encoding="utf-8")
        self.extra_env["BOT_LAUNCHER_COMPUTER_BACKEND"] = "windows-stub"
        self.proc = self.start_platformd()
        admin_token = "mgmt-secret-token"

        status, unauthorized = self.api("GET", "/api/settings")
        self.assertEqual(status, 401, unauthorized)
        self.assertEqual(unauthorized["error"]["code"], "UNAUTHORIZED")
        status, health = self.api("GET", "/healthz")
        self.assertEqual(status, 200, health)
        status, settings_view = self.request(
            "GET", "/api/settings", token=admin_token
        )
        self.assertEqual(status, 200, settings_view)
        self.assertTrue(settings_view["config"]["apiAuthEnabled"])
        self.assertIn("sidecar", settings_view["config"])
        self.assertIn("sandbox", settings_view)

        settings = settings_view["settings"]
        settings["policy"]["allowedTools"] = ALL_CAPABILITY_TOOLS
        settings["policy"]["autoApproveTools"] = [
            "screenshot",
            "keys",
            "ui_tree",
            "open_app",
            "background_command",
        ]
        settings["sandbox"]["mode"] = "off"
        status, saved = self.request(
            "PUT", "/api/settings", settings, token=admin_token
        )
        self.assertEqual(status, 200, saved)

        status, created = self.request(
            "POST", "/api/sessions", {"title": "Stub 会话"}, token=admin_token
        )
        self.assertEqual(status, 201, created)
        session_id = created["session"]["id"]
        status, accepted = self.request(
            "POST",
            f"/api/sessions/{session_id}/messages",
            {"text": "测试 stub 桌面"},
            token=admin_token,
        )
        self.assertEqual(status, 202, accepted)
        run_id = accepted["runId"]
        status, foreground = self.request(
            "POST",
            f"/api/runs/{run_id}/computer/foreground",
            {"decision": "allow_run"},
            token=admin_token,
        )
        self.assertEqual(status, 200, foreground)
        dispatch = self.stub.wait_dispatch(run_id)
        run_ctx = self.run_ctx_from_dispatch(dispatch)
        payload = self.tool_call(
            run_ctx, "screenshot", {"path": "stub.png"}, "cb-stub-screenshot"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "windows-stub")
        self.assertEqual(payload["result"]["width"], 1)
        payload = self.tool_call(
            run_ctx, "keys", {"keys": "ctrl+a"}, "cb-stub-keys"
        )
        self.assertEqual(payload["result"]["backend"], "windows-stub")
        payload = self.tool_call(run_ctx, "ui_tree", {}, "cb-stub-tree")
        self.assertEqual(payload["result"]["backend"], "windows-stub")
        payload = self.tool_call(run_ctx, "list_apps", {}, "cb-stub-apps")
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["backend"], "windows-stub")
        self.assertEqual(payload["result"]["apps"][0]["id"], "stub-app")
        payload = self.tool_call(
            run_ctx,
            "screenshot",
            {
                "path": "stub-region.png",
                "region": {"x": 0, "y": 0, "width": 1, "height": 1},
            },
            "cb-stub-screenshot-region",
        )
        self.assertTrue(payload["result"]["screenshotId"].startswith("shot_"))

        # Background task auto-recovery on restart.
        payload = self.tool_call(
            run_ctx,
            "background_command",
            {"command": "sleep 30"},
            "cb-auto-recover-spawn",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        old_task_id = payload["result"]["taskId"]
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE background_tasks SET status = 'lost' WHERE id = ?",
                (old_task_id,),
            )
            db.commit()
        finally:
            db.close()
        self.stop_platformd()
        self.proc = self.start_platformd()
        deadline = time.monotonic() + 6
        recovered = None
        while time.monotonic() < deadline and recovered is None:
            status, tasks = self.request(
                "GET", "/api/background-tasks", token=admin_token
            )
            if status == 200:
                for task in tasks["tasks"]:
                    if task.get("recoveredFrom") == old_task_id:
                        recovered = task
                        break
            if recovered is None:
                time.sleep(0.1)
        self.assertIsNotNone(recovered, "启动时未自动恢复 lost 后台任务")
        self.assertNotEqual(recovered["id"], old_task_id)


    def test_agent_settings_tools_and_sensitive_fresh_approval(self) -> None:
        session = self.create_session({"title": "配置工具测试"})
        initial_run = self.create_run(session["id"], "先检查默认工具")
        initial_tools = [tool["name"] for tool in initial_run["step"]["tools"]]
        self.assertNotIn("settings_get", initial_tools)
        self.assertNotIn("settings_update", initial_tools)
        self.complete_run(initial_run, "完成")

        self.set_policy(
            ["get_time", "list_notes", "settings_get", "settings_update"], []
        )
        run = self.create_run(session["id"], "修改配置")
        tools = [tool["name"] for tool in run["step"]["tools"]]
        self.assertIn("settings_get", tools)
        self.assertIn("settings_update", tools)

        payload = self.tool_call(run, "settings_get", {}, "cb-settings-get")
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["settings"]["runtime"]["budgetSeconds"], 60)
        self.assertNotIn(
            SECRET_MODEL_TOKEN, json.dumps(payload["result"], ensure_ascii=False)
        )

        # 普通字段：按一般 mutating 工具流程审批，可记住授权。
        normal_args = {
            "reason": "调整超时和窗口宽度",
            "patch": {
                "runtime": {"budgetSeconds": 240},
                "ui": {"width": 800, "quickHeight": 620},
            },
        }
        payload = self.tool_call(run, "settings_update", normal_args, "cb-settings-normal-1")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        self.approve_payload(payload, scope="global")
        payload = self.tool_call(run, "settings_update", normal_args, "cb-settings-normal-2")
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("runtime.budgetSeconds", payload["result"]["changed"])
        self.assertIn("ui.width", payload["result"]["changed"])
        self.assertIn("ui.quickHeight", payload["result"]["changed"])
        current = self.settings_payload()
        self.assertEqual(current["runtime"]["budgetSeconds"], 240)
        self.assertEqual(current["ui"]["width"], 800)
        self.assertEqual(current["ui"]["quickHeight"], 620)

        # 敏感字段即使有持久 grant 和 autoApprove 也必须每次重新审批。
        self.set_policy(
            ["get_time", "list_notes", "settings_get", "settings_update"],
            ["settings_update"],
        )
        sensitive_args = {
            "reason": "开启沙箱网络",
            "patch": {"sandbox": {"network": True}},
        }
        payload = self.tool_call(
            run, "settings_update", sensitive_args, "cb-settings-sensitive-1"
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        approval_id = payload["error"]["details"]["approvalId"]
        status, rejected = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "approve", "scope": "global"},
        )
        self.assertEqual(status, 400, rejected)
        self.assertEqual(rejected["error"]["code"], "FRESH_APPROVAL_REQUIRED")
        self.approve_payload(payload, scope="once")
        payload = self.tool_call(
            run, "settings_update", sensitive_args, "cb-settings-sensitive-2"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["changed"], ["sandbox.network"])
        self.assertTrue(self.settings_payload()["sandbox"]["network"])

        # 只读热键、越界值和未知字段即使自动批准也会被防呆拒绝。
        payload = self.tool_call(
            run,
            "settings_update",
            {"reason": "改热键", "patch": {"ui": {"hotkey": "$mod+x"}}},
            "cb-settings-hotkey",
        )
        self.assertEqual(payload["error"]["code"], "INVALID_SETTINGS", payload)
        self.assertIn("ui.hotkey", payload["error"]["message"])
        payload = self.tool_call(
            run,
            "settings_update",
            {"reason": "越界预算", "patch": {"runtime": {"budgetSeconds": 1}}},
            "cb-settings-range",
        )
        self.assertEqual(payload["error"]["code"], "INVALID_SETTINGS", payload)
        payload = self.tool_call(
            run,
            "settings_update",
            {"reason": "未知字段", "patch": {"runtime": {"unknownField": 1}}},
            "cb-settings-unknown",
        )
        self.assertEqual(payload["error"]["code"], "INVALID_TOOL_ARGS", payload)
        self.assertEqual(self.settings_payload()["runtime"]["budgetSeconds"], 240)

        status, audit = self.api(
            "GET", f"/api/audit?category=settings&sessionId={session['id']}&limit=20"
        )
        self.assertEqual(status, 200, audit)
        updated = [entry for entry in audit["entries"] if entry["action"] == "updated"]
        self.assertEqual(len(updated), 2, audit)
        self.assertTrue(any(
            "runtime.budgetSeconds" in entry["detail"].get("changed", [])
            for entry in updated
        ))

        self.complete_run(run, "配置已修改")

    def test_pet_state_aggregation_and_wakeup_filters(self) -> None:
        self.set_policy(
            [
                "get_time",
                "list_notes",
                "write_note",
                "ask_bot",
                "send_to_bot",
                "task_spawn",
                "assign_task",
                "group_plan",
                "task_status",
            ],
            ["ask_bot", "send_to_bot", "task_spawn", "assign_task", "group_plan"],
        )

        initial = self.pet_view()
        self.assertEqual(initial["defaultBot"]["botId"], "pi")
        self.assertEqual(initial["defaultBot"]["state"], "idle")
        self.assertEqual(initial["customBots"], [])

        # Default bot: active run -> thinking; pending tool approval -> waiting_approval.
        parent_session = self.create_session({"title": "默认 Bot 指挥"})
        parent_run = self.create_run(parent_session["id"], "调度其他 Bot")
        state = self.pet_view()
        self.assertEqual(state["defaultBot"]["state"], "thinking")
        self.assertGreaterEqual(state["defaultBot"]["activeRuns"], 1)
        payload = self.tool_call(
            parent_run,
            "write_note",
            {"title": "pet-default", "body": "approval test"},
            "cb-pet-default-approval",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        state = self.pet_view()
        self.assertEqual(state["defaultBot"]["state"], "waiting_approval")
        self.assertEqual(state["defaultBot"]["pendingApprovals"], 1)
        approval_id = payload["error"]["details"]["approvalId"]
        status, _ = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "deny", "scope": "once"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(self.pet_view()["defaultBot"]["state"], "thinking")

        # Create custom bots for each wakeup path and one direct-chat control.
        def create_bot(name: str, color: str) -> dict:
            status, payload = self.api(
                "POST",
                "/api/bots",
                {"name": name, "description": "pet test", "avatarColor": color},
            )
            self.assertEqual(status, 201, payload)
            return payload["bot"]

        ask_bot = create_bot("PetAsk", "orange")
        task_bot = create_bot("PetTask", "green")
        send_bot = create_bot("PetSend", "purple")
        direct_bot = create_bot("PetDirect", "red")
        group_bot = create_bot("PetGroup", "yellow")

        # Directly chatting with a custom bot is not a default-bot wakeup.
        direct_session = self.create_session(
            {"title": "直接联系", "botId": direct_bot["id"]}
        )
        direct_run = self.create_run(direct_session["id"], "直接任务")
        self.assertNotIn(
            direct_bot["id"],
            [item["botId"] for item in self.pet_view()["customBots"]],
        )
        self.complete_run(direct_run, "直接任务完成", prefix="cb-pet-direct")

        # Approve pi -> custom bot contacts for ask_bot/send_to_bot.
        for target in (ask_bot, send_bot):
            status, contact = self.api(
                "POST",
                "/api/bot-contacts/request",
                {"botId": "pi", "targetBotId": target["id"]},
            )
            self.assertEqual(status, 201, contact)
            status, approved = self.api(
                "POST",
                f"/api/bot-contacts/{contact['id']}/approve",
                {},
            )
            self.assertEqual(status, 200, approved)

        # send_to_bot only delivers a message and must not create a pet.
        payload = self.tool_call(
            parent_run,
            "send_to_bot",
            {"toBotId": send_bot["id"], "body": "仅投递消息"},
            "cb-pet-send-only",
        )
        self.assertEqual(payload["result"]["status"], "delivered")
        self.assertNotIn(
            send_bot["id"],
            [item["botId"] for item in self.pet_view()["customBots"]],
        )

        # ask_bot wakes a custom bot; pending approval on its run -> waiting_approval.
        payload = self.tool_call(
            parent_run,
            "ask_bot",
            {"toBotId": ask_bot["id"], "body": "请处理一个任务"},
            "cb-pet-ask",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        asked_run_id = payload["result"]["runId"]
        dispatch = self.stub.wait_dispatch(asked_run_id)
        asked_ctx = self.run_ctx_from_dispatch(dispatch)
        payload = self.tool_call(
            asked_ctx,
            "write_note",
            {"title": "pet-ask", "body": "needs approval"},
            "cb-pet-ask-approval",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED", payload)
        items = {item["botId"]: item for item in self.pet_view()["customBots"]}
        self.assertIn(ask_bot["id"], items)
        asked = items[ask_bot["id"]]
        self.assertEqual(asked["name"], "PetAsk")
        self.assertEqual(asked["color"], "orange")
        self.assertEqual(asked["state"], "waiting_approval")
        self.assertEqual(asked["source"], "ask_bot")
        self.assertEqual(asked["wokenBy"], "pi")
        self.assertEqual(asked["runId"], asked_run_id)
        self.assertEqual(asked["pendingApprovals"], 1)
        approval_id = payload["error"]["details"]["approvalId"]
        status, _ = self.api(
            "POST",
            f"/api/approvals/{approval_id}/decide",
            {"decision": "deny", "scope": "once"},
        )
        self.assertEqual(status, 200)
        self.complete_run(asked_ctx, "询问完成", prefix="cb-pet-ask")
        items = {item["botId"]: item for item in self.pet_view()["customBots"]}
        self.assertEqual(items[ask_bot["id"]]["state"], "done")

        # task_spawn from a default-bot session wakes the assignee bot.
        payload = self.tool_call(
            parent_run,
            "task_spawn",
            {
                "title": "Pet 子任务",
                "instruction": "执行 Pet 子任务",
                "assigneeBotId": task_bot["id"],
            },
            "cb-pet-task",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        task = payload["result"]["task"]
        self.assertEqual(task["assigneeBotId"], task_bot["id"])
        items = {item["botId"]: item for item in self.pet_view()["customBots"]}
        self.assertIn(task_bot["id"], items)
        self.assertEqual(items[task_bot["id"]]["source"], "task")
        self.assertEqual(items[task_bot["id"]]["taskId"], task["id"])
        self.assertEqual(items[task_bot["id"]]["wokenBy"], "pi")
        self.assertIn(items[task_bot["id"]]["state"], ("waking", "running"))

        # Group plan initiated by the default coordinator wakes its custom assignee.
        status, group = self.api(
            "POST",
            "/api/groups",
            {
                "name": "Pet 协作群",
                "coordinatorBotId": "pi",
                "memberIds": ["pi", group_bot["id"]],
            },
        )
        self.assertEqual(status, 201, group)
        group_id = group["group"]["id"]
        group_session = self.create_session(
            {"title": "Pet 群计划", "groupId": group_id}
        )
        group_run = self.create_run(group_session["id"], "创建 Pet 群计划")
        payload = self.tool_call(
            group_run,
            "group_plan",
            {
                "title": "Pet 计划",
                "tasks": [
                    {
                        "title": "Pet 阶段",
                        "instruction": "执行 Pet 阶段",
                        "assigneeBotId": group_bot["id"],
                    }
                ],
            },
            "cb-pet-group-plan",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        plan_id = payload["result"]["plan"]["id"]
        status, run_plan = self.api("POST", f"/api/group-plans/{plan_id}/run")
        self.assertEqual(status, 200, run_plan)
        self.assertIn(
            group_bot["id"],
            [item["botId"] for item in self.pet_view()["customBots"]],
        )
        group_item = next(
            item
            for item in self.pet_view()["customBots"]
            if item["botId"] == group_bot["id"]
        )
        self.assertEqual(group_item["source"], "group_plan")
        self.assertEqual(group_item["wokenBy"], "pi")
        self.assertEqual(group_item["name"], "PetGroup")

        # Direct custom chat and send_to_bot remain absent from customBots.
        visible_ids = {item["botId"] for item in self.pet_view()["customBots"]}
        self.assertNotIn(direct_bot["id"], visible_ids)
        self.assertNotIn(send_bot["id"], visible_ids)


    def test_session_delete_cleanup_and_run_trace_events(self) -> None:
        session = self.create_session({"title": "可删除会话"})
        sid = session["id"]
        status, created_task = self.api(
            "POST",
            "/api/tasks",
            {
                "title": "测试子任务",
                "instruction": "做一个子任务",
                "parentSessionId": sid,
                "launch": False,
            },
        )
        self.assertEqual(status, 201, created_task)
        task_id = created_task["task"]["id"]
        detail = self.session_view(sid)
        self.assertTrue(
            any(task["id"] == task_id for task in detail["tasks"]), detail
        )
        run = self.create_run(sid, "请查询时间")

        unique = "cb-trace-" + run["run_id"][-8:]
        payload = self.tool_call(
            run, "get_time", {"timezone": "UTC"}, f"{unique}-time"
        )
        self.assertTrue(payload["result"]["ok"], payload)

        raw_dir = self.work_root / "runs" / run["run_id"] / "engine-raw"
        raw_dir.mkdir(parents=True, exist_ok=True)
        raw_file = raw_dir / "events.jsonl"
        expected_thinking = "先分析问题，然后调用工具。"
        raw_file.write_text(
            "\n".join(
                json.dumps(item, ensure_ascii=False)
                for item in [
                    {
                        "type": "message_update",
                        "assistantMessageEvent": {
                            "type": "thinking_start",
                            "contentIndex": 0,
                        },
                    },
                    {
                        "type": "message_update",
                        "assistantMessageEvent": {
                            "type": "thinking_delta",
                            "contentIndex": 0,
                            "delta": "先分析问题，",
                        },
                    },
                    {
                        "type": "message_update",
                        "assistantMessageEvent": {
                            "type": "thinking_delta",
                            "contentIndex": 0,
                            "delta": "然后调用工具。",
                        },
                    },
                    {
                        "type": "message_update",
                        "assistantMessageEvent": {
                            "type": "thinking_end",
                            "contentIndex": 0,
                        },
                    },
                    {
                        "type": "message_end",
                        "message": {
                            "role": "assistant",
                            "content": [],
                            "usage": {
                                "input": 100,
                                "output": 20,
                                "cacheRead": 300,
                                "cacheWrite": 10,
                                "totalTokens": 430,
                                "cost": {"total": 0.0005},
                            },
                        },
                    },
                ]
            )
            + "\n",
            encoding="utf-8",
        )
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            detail = self.session_view(sid)
            if detail["latestRun"].get("thinkingText") == expected_thinking:
                break
            time.sleep(0.05)
        else:
            self.fail(
                f"thinkingText 未同步: {json.dumps(self.session_view(sid)['latestRun'], ensure_ascii=False)}"
            )

        detail = self.session_view(sid)
        events = detail["latestRun"]["events"]
        self.assertTrue(
            any(e["kind"] == "status" and e["status"] == "queued" for e in events),
            events,
        )
        tool_event = next(
            e
            for e in events
            if e["kind"] == "tool" and e.get("toolName") == "get_time"
        )
        self.assertEqual(tool_event["status"], "completed")
        self.assertEqual(tool_event["args"]["timezone"], "UTC")
        self.assertEqual(tool_event["result"]["timezone"], "UTC")

        turn = self.base_event(run, "turn", "cb-trace-turn")
        turn.update(
            {
                "text": "{\"text\":\"处理中\"}",
                "display": "provisional",
            }
        )
        status, receipt = self.callback(turn)
        self.assertEqual(status, 200, receipt)
        events = self.session_view(sid)["latestRun"]["events"]
        self.assertTrue(
            any(e["kind"] == "thinking" and e["status"] == "running" for e in events),
            events,
        )

        status, payload = self.api("DELETE", f"/api/sessions/{sid}")
        self.assertEqual(status, 409, payload)
        self.assertEqual(payload["error"]["code"], "SESSION_BUSY")

        self.complete_run(run, "完成")
        detail = self.session_view(sid)
        self.assertEqual(
            detail["messages"][-1]["thinkingText"], expected_thinking, detail["messages"]
        )
        deadline = time.monotonic() + 3
        usage_summary = {}
        while time.monotonic() < deadline:
            status, usage_payload = self.api("GET", f"/api/usage?sessionId={sid}")
            self.assertEqual(status, 200, usage_payload)
            usage_summary = usage_payload.get("summary") or {}
            if usage_summary.get("inputTokens") == 410:
                break
            time.sleep(0.05)
        self.assertEqual(usage_summary.get("inputTokens"), 410, usage_summary)
        self.assertEqual(usage_summary.get("outputTokens"), 20, usage_summary)
        self.assertEqual(usage_summary.get("costMicros"), 500, usage_summary)
        status, run_view_payload = self.api("GET", f"/api/runs/{run['run_id']}")
        self.assertEqual(status, 200, run_view_payload)
        self.assertEqual(run_view_payload["run"]["usage"]["inputTokens"], 410)
        self.assertEqual(run_view_payload["run"]["usage"]["source"], "engine_raw")
        self.assertTrue(
            any(
                e["kind"] == "tool" and e["status"] == "completed"
                for e in detail["latestRun"]["events"]
            )
        )
        self.assertTrue(
            all(
                e["status"] == "completed"
                for e in detail["latestRun"]["events"]
                if e["kind"] in ("status", "thinking")
            ),
            detail["latestRun"]["events"],
        )
        workdir = Path(detail["session"]["workdir"])
        self.assertTrue(workdir.is_dir())

        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            for table in ("messages", "runs", "run_events"):
                count = db.execute(
                    f"SELECT count(*) FROM {table} WHERE session_id = ?", (sid,)
                ).fetchone()[0]
                self.assertGreater(count, 0, table)
        finally:
            db.close()

        status, deleted = self.api("DELETE", f"/api/sessions/{sid}")
        self.assertEqual(status, 200, deleted)
        self.assertTrue(deleted["ok"])
        status, gone = self.api("GET", f"/api/sessions/{sid}")
        self.assertEqual(status, 404, gone)
        self.assertFalse(workdir.exists())
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            for table in (
                "messages",
                "runs",
                "run_events",
                "approvals",
                "usage_records",
                "attachments",
                "work_locations",
            ):
                count = db.execute(
                    f"SELECT count(*) FROM {table} WHERE session_id = ?", (sid,)
                ).fetchone()[0]
                self.assertEqual(count, 0, table)
            session_count = db.execute(
                "SELECT count(*) FROM sessions WHERE id = ?", (sid,)
            ).fetchone()[0]
            self.assertEqual(session_count, 0)
            task_count = db.execute(
                "SELECT count(*) FROM tasks WHERE id = ? OR parent_session_id = ?",
                (task_id, sid),
            ).fetchone()[0]
            self.assertEqual(task_count, 0)
        finally:
            db.close()

        status, missing = self.api("DELETE", f"/api/sessions/{sid}")
        self.assertEqual(status, 404, missing)
        self.assertEqual(missing["error"]["code"], "SESSION_NOT_FOUND")


    def test_security_presets_and_permission_enforcement(self) -> None:
        status, view = self.api("GET", "/api/settings")
        self.assertEqual(status, 200, view)
        presets = {p["id"]: p for p in view["securityPresets"]}
        self.assertEqual(set(presets), {"readonly", "standard", "workspace", "full"})
        tools = view["availableTools"]
        total = len(tools)
        self.assertGreaterEqual(total, 130)
        mutating = {tool["name"] for tool in tools if tool["mutating"]}
        self.assertEqual(presets["standard"]["allowedCount"], total)
        self.assertEqual(presets["standard"]["autoCount"], 0)
        self.assertGreater(presets["workspace"]["autoCount"], 0)
        self.assertLess(presets["workspace"]["autoCount"], len(mutating))
        self.assertEqual(presets["full"]["autoCount"], len(mutating))
        self.assertGreater(presets["readonly"]["allowedCount"], 0)
        self.assertLess(presets["readonly"]["allowedCount"], total)
        self.assertEqual(presets["readonly"]["mcpPermission"], "never")
        self.assertEqual(presets["standard"]["mcpPermission"], "ask")
        self.assertEqual(presets["full"]["mcpPermission"], "always")

        # 只读预置：只暴露非变更本地只读工具，写工具未声明且被拒绝。
        ro = self.apply_security_preset("readonly")
        ro_policy = ro["policy"]
        self.assertEqual(ro_policy["securityPreset"], "readonly")
        self.assertEqual(ro_policy["autoApproveTools"], [])
        self.assertEqual(ro_policy["categoryPermissions"], {})
        self.assertEqual(ro_policy["mcpPermission"], "never")
        ro_allowed = set(ro_policy["allowedTools"])
        self.assertTrue(ro_allowed)
        self.assertFalse(ro_allowed & mutating)
        self.assertFalse(any(
            name.startswith("browser_") or name in ("web_search", "web_fetch")
            for name in ro_allowed
        ))
        ro_session = self.create_session({"title": "只读预置"})
        ro_run = self.create_run(ro_session["id"], "只读检查")
        ro_names = {tool["name"] for tool in ro_run["step"]["tools"]}
        self.assertIn("get_time", ro_names)
        self.assertNotIn("write_file", ro_names)
        self.assertNotIn("run_command", ro_names)
        payload = self.tool_call(ro_run, "get_time", {"timezone": "UTC"}, "cb-ro-time")
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            ro_run, "write_file", {"path": "ro.txt", "content": "x"}, "cb-ro-write"
        )
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_DECLARED")

        # 建一个 MCP server，验证标准预置下 MCP 默认 ask：只读自动、变更需审批。
        status, created = self.api(
            "POST",
            "/api/mcp-servers",
            {
                "name": "preset-mcp",
                "command": "python3",
                "args": [str(ROOT / "e2e" / "mcp_test_server.py")],
            },
        )
        self.assertEqual(status, 201, created)
        server_id = created["server"]["id"]
        echo_full = f"mcp__{server_id}__echo"
        mutate_full = f"mcp__{server_id}__mutate"

        std = self.apply_security_preset("standard")
        std_policy = std["policy"]
        self.assertEqual(std_policy["securityPreset"], "standard")
        self.assertEqual(std_policy["autoApproveTools"], [])
        self.assertEqual(std_policy["mcpPermission"], "ask")
        self.assertEqual(len(std_policy["allowedTools"]), total)

        std_session = self.create_session({"title": "标准预置"})
        std_run = self.create_run(std_session["id"], "标准检查")
        std_names = {tool["name"] for tool in std_run["step"]["tools"]}
        self.assertTrue(mutating.issubset(std_names))
        self.assertIn(echo_full, std_names)
        self.assertIn(mutate_full, std_names)
        payload = self.tool_call(std_run, "list_notes", {}, "cb-std-read")
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            std_run, "write_file", {"path": "std.txt", "content": "x"}, "cb-std-write"
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        payload = self.tool_call(
            std_run, "memory_add", {"text": "标准预置也需要审批"}, "cb-std-memory"
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        payload = self.tool_call(std_run, echo_full, {"text": "hi"}, "cb-std-mcp-echo")
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(std_run, mutate_full, {"text": "x"}, "cb-std-mcp-mutate")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

        # custom + mcpPermission=never：新 run 不再暴露 MCP，已有 run 也不能再执行。
        settings = self.settings_payload()
        settings["policy"]["securityPreset"] = "custom"
        settings["policy"]["mcpPermission"] = "never"
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        never_session = self.create_session({"title": "MCP 禁用"})
        never_run = self.create_run(never_session["id"], "MCP 禁用检查")
        never_names = {tool["name"] for tool in never_run["step"]["tools"]}
        self.assertNotIn(echo_full, never_names)
        payload = self.tool_call(std_run, echo_full, {"text": "blocked"}, "cb-std-mcp-never")
        self.assertEqual(payload["error"]["code"], "TOOL_NOT_ALLOWED")

        # 工作区预置：本地文件/记忆写入自动批准，命令与删除仍需审批。
        ws = self.apply_security_preset("workspace")
        ws_policy = ws["policy"]
        self.assertEqual(ws_policy["securityPreset"], "workspace")
        self.assertIn("write_file", ws_policy["autoApproveTools"])
        self.assertIn("memory_add", ws_policy["autoApproveTools"])
        self.assertNotIn("run_command", ws_policy["autoApproveTools"])
        self.assertNotIn("memory_remove", ws_policy["autoApproveTools"])
        self.assertNotIn("browser_click", ws_policy["autoApproveTools"])
        self.assertEqual(ws_policy["mcpPermission"], "ask")
        ws_session = self.create_session({"title": "工作区预置"})
        ws_run = self.create_run(ws_session["id"], "工作区检查")
        payload = self.tool_call(
            ws_run, "write_file", {"path": "ws.txt", "content": "ok"}, "cb-ws-write"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            ws_run, "memory_add", {"text": "工作区自动记忆"}, "cb-ws-memory"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        payload = self.tool_call(
            ws_run, "run_command", {"command": "echo workspace"}, "cb-ws-command"
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        payload = self.tool_call(
            ws_run, "memory_remove", {"id": "missing"}, "cb-ws-remove"
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

        # 完全访问：普通命令自动执行，危险命令与敏感配置变更仍强制审批。
        full = self.apply_security_preset("full")
        full_policy = full["policy"]
        self.assertEqual(full_policy["securityPreset"], "full")
        self.assertEqual(full_policy["mcpPermission"], "always")
        full_session = self.create_session({"title": "完全访问预置"})
        full_run = self.create_run(full_session["id"], "完全访问检查")
        payload = self.tool_call(
            full_run, "run_command", {"command": "echo full-ok"}, "cb-full-echo"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertIn("full-ok", json.dumps(payload["result"], ensure_ascii=False))
        payload = self.tool_call(
            full_run,
            "run_command",
            {"command": "rm -rf /tmp/bot-launcher-preset-never-exists"},
            "cb-full-danger",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        payload = self.tool_call(
            full_run,
            "settings_update",
            {"reason": "preset sensitive", "patch": {"sandbox": {"network": True}}},
            "cb-full-settings",
        )
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")

        # 非法等级与非法 Bot 权限覆盖被拒绝。
        bad = self.settings_payload()
        bad["policy"]["securityPreset"] = "bogus"
        status, rejected = self.api("PUT", "/api/settings", bad)
        self.assertEqual(status, 400, rejected)
        self.assertEqual(rejected["error"]["code"], "INVALID_SETTINGS")
        status, bad_bot = self.api(
            "POST",
            "/api/bots",
            {"name": "坏权限", "permissionOverrides": {"run_command": "maybe"}},
        )
        self.assertEqual(status, 400, bad_bot)
        self.assertEqual(bad_bot["error"]["code"], "INVALID_PERMISSION_OVERRIDES")
        status, unknown_bot = self.api(
            "POST",
            "/api/bots",
            {"name": "未知权限", "permissionOverrides": {"no_such_tool": "always"}},
        )
        self.assertEqual(status, 400, unknown_bot)
        self.assertEqual(unknown_bot["error"]["code"], "INVALID_PERMISSION_OVERRIDES")

        # 自定义收窄回单一工具。
        narrowed = self.settings_payload()
        narrowed["policy"].update(
            {
                "securityPreset": "custom",
                "allowedTools": ["get_time"],
                "autoApproveTools": [],
                "categoryPermissions": {},
                "mcpPermission": "never",
            }
        )
        status, payload = self.api("PUT", "/api/settings", narrowed)
        self.assertEqual(status, 200, payload)
        custom_session = self.create_session({"title": "自定义预置"})
        custom_run = self.create_run(custom_session["id"], "自定义检查")
        self.assertEqual(
            [tool["name"] for tool in custom_run["step"]["tools"]], ["get_time"]
        )


    def test_vision_detector_text_pipeline(self) -> None:
        if not self.xvfb_display:
            self.skipTest("Xvfb 不可用，跳过桌面视觉检测测试")
        if not shutil.which("import") or not shutil.which("xdotool"):
            self.skipTest("缺少 import/xdotool，跳过桌面视觉检测测试")
        allowed = ALL_CAPABILITY_TOOLS + ["screen_detect"]
        self.set_policy(allowed, [])
        session = self.create_session({"title": "视觉检测未配置"})
        run = self.create_run(session["id"], "检查视觉检测器")
        payload = self.tool_call(run, "screen_detect", {}, "cb-vision-missing")
        self.assertEqual(payload["error"]["code"], "APPROVAL_REQUIRED")
        self.set_policy(allowed, ["screen_detect"])
        payload = self.tool_call(run, "screen_detect", {}, "cb-vision-not-config")
        self.assertEqual(payload["error"]["code"], "VISION_NOT_CONFIGURED")
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_status)
        self.assertFalse(computer_status["visionDetection"]["configured"])

        detector = Path(self.tmp.name) / "vision_detector.py"
        detector.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "req = json.load(sys.stdin)\n"
            "assert os.path.isfile(req['imagePath']), req\n"
            "assert req['protocolVersion'] == 1, req\n"
            "assert req['width'] > 1 and req['height'] > 1, req\n"
            "print(json.dumps({\n"
            "  'model': 'stub-yolo-ui',\n"
            "  'version': '1.2.3',\n"
            "  'modelHash': 'sha256:stub-yolo',\n"
            "  'backend': 'stub-runtime',\n"
            "  'device': 'cpu',\n"
            "  'ocrText': 'File Edit Save',\n"
            "  'detections': [\n"
            "    {'box': {'x': 10, 'y': 20, 'width': 100, 'height': 40}, 'label': 'button', 'confidence': 0.91, 'text': 'Save'},\n"
            "    {'box': {'x': 10, 'y': 20, 'width': 100, 'height': 40}, 'label': 'lowconf', 'confidence': 0.1},\n"
            "    {'box': {'x': 0, 'y': 0, 'width': req['width'], 'height': req['height']}, 'label': 'window', 'confidence': 0.8}\n"
            "  ]\n"
            "}))\n",
            encoding="utf-8",
        )
        self.extra_env["BOT_LAUNCHER_VISION_DETECTOR_CMD"] = f"python3 {detector}"
        self.stop_platformd()
        self.proc = self.start_platformd()
        self.set_policy(allowed, ["screen_detect", "pointer"])
        workdir = Path(self.tmp.name) / "vision-ws"
        session2 = self.create_session({"title": "视觉检测", "workdir": str(workdir)})
        run2 = self.create_run(session2["id"], "桌面视觉检测")
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_status)
        self.assertTrue(computer_status["visionDetection"]["configured"])
        self.assertEqual(computer_status["visionDetection"]["mode"], "once")
        self.assertFalse(computer_status["visionDetection"]["workerRunning"])
        self.assertIsNone(computer_status["visionDetection"]["lastDetector"])
        payload = self.tool_call(
            run2,
            "screen_detect",
            {"path": "shots/ui.png", "min_confidence": 0.5, "max_items": 1},
            "cb-vision-detect",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_status)
        self.assertEqual(computer_status["visionDetection"]["lastDetector"]["model"], "stub-yolo-ui")
        self.assertEqual(computer_status["visionDetection"]["lastDetector"]["modelHash"], "sha256:stub-yolo")
        self.assertEqual(computer_status["visionDetection"]["lastDetector"]["backend"], "stub-runtime")
        result = payload["result"]
        self.assertEqual(result["model"], "stub-yolo-ui")
        self.assertEqual(result["version"], "1.2.3")
        self.assertEqual(result["modelHash"], "sha256:stub-yolo")
        self.assertEqual(result["backend"], "stub-runtime")
        self.assertEqual(result["device"], "cpu")
        self.assertEqual(result["detectionCount"], 1)
        self.assertEqual(result["totalDetections"], 3)
        self.assertTrue(result["truncated"])
        self.assertEqual(result["fullText"], "File Edit Save")
        self.assertEqual(result["path"], "shots/ui.png")
        self.assertTrue((workdir / "shots" / "ui.png").is_file())
        screenshot_id = result["screenshotId"]
        self.assertTrue(screenshot_id.startswith("shot_"))
        first = result["detections"][0]
        self.assertEqual(first["id"], "det_1")
        self.assertEqual(first["label"], "button")
        self.assertEqual(first["text"], "Save")
        self.assertEqual(first["box"], {"x": 10.0, "y": 20.0, "width": 100.0, "height": 40.0})
        self.assertEqual(first["center"], {"x": 60.0, "y": 40.0})
        payload = self.tool_call(
            run2,
            "pointer",
            {
                "action": "move",
                "x": first["center"]["x"],
                "y": first["center"]["y"],
                "screenshot_id": screenshot_id,
            },
            "cb-vision-pointer",
        )
        self.assertIn("result", payload, payload)
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["x"], 60)
        self.assertEqual(payload["result"]["y"], 40)
        self.assertGreater(result["width"], 100)
        self.assertGreater(result["height"], 60)

    def test_vision_worker_reuse_crash_and_idle_exit(self) -> None:
        if not self.xvfb_display:
            self.skipTest("Xvfb 不可用，跳过视觉 worker 测试")
        if not shutil.which("import") or not shutil.which("xdotool"):
            self.skipTest("缺少 import/xdotool，跳过视觉 worker 测试")
        state_dir = Path(self.tmp.name) / "vision-worker-state"
        state_dir.mkdir()
        events_log = state_dir / "events.log"
        worker = Path(self.tmp.name) / "vision_worker.py"
        worker.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys, time\n"
            "state_dir = sys.argv[1]\n"
            "log = os.path.join(state_dir, 'events.log')\n"
            "with open(log, 'a', encoding='utf-8') as handle:\n"
            "    handle.write(f'start {os.getpid()}\\n')\n"
            "for line in sys.stdin:\n"
            "    line = line.strip()\n"
            "    if not line:\n"
            "        continue\n"
            "    req = json.loads(line)\n"
            "    name = os.path.basename(req.get('imagePath', ''))\n"
            "    with open(log, 'a', encoding='utf-8') as handle:\n"
            "        handle.write(f'request {os.getpid()} {name}\\n')\n"
            "    if name == 'crash.png':\n"
            "        marker = os.path.join(state_dir, 'crashed-once')\n"
            "        if not os.path.exists(marker):\n"
            "            open(marker, 'w', encoding='utf-8').write('1')\n"
            "            os._exit(42)\n"
            "    if not os.path.isfile(req.get('imagePath', '')):\n"
            "        print(json.dumps({'ok': False, 'error': 'image missing'}), flush=True)\n"
            "        continue\n"
            "    print(json.dumps({\n"
            "        'model': 'worker-yolo-ui',\n"
            "        'version': '2.1.0',\n"
            "        'modelHash': 'sha256:worker',\n"
            "        'backend': 'worker-stub',\n"
            "        'device': 'cpu',\n"
            "        'ocrText': 'Worker UI',\n"
            "        'detections': [\n"
            "            {'box': {'x': 10, 'y': 20, 'width': 100, 'height': 40},\n"
            "             'label': 'button', 'confidence': 0.95, 'text': 'Run'}\n"
            "        ]\n"
            "    }), flush=True)\n",
            encoding="utf-8",
        )
        allowed = ALL_CAPABILITY_TOOLS + ["screen_detect"]
        self.extra_env["BOT_LAUNCHER_VISION_DETECTOR_CMD"] = f"python3 {worker} {state_dir}"
        self.extra_env["BOT_LAUNCHER_VISION_DETECTOR_MODE"] = "bogus"
        self.extra_env["BOT_LAUNCHER_VISION_TIMEOUT_SECS"] = "2"
        self.extra_env["BOT_LAUNCHER_VISION_WORKER_IDLE_SECS"] = "1"
        self.stop_platformd()
        self.proc = self.start_platformd()
        self.set_policy(allowed, ["screen_detect"])
        workdir = Path(self.tmp.name) / "vision-worker-ws"
        session = self.create_session({"title": "视觉 worker 配置", "workdir": str(workdir)})
        run = self.create_run(session["id"], "检查非法模式")
        payload = self.tool_call(
            run, "screen_detect", {"path": "shots/invalid.png"}, "cb-vision-invalid-mode"
        )
        self.assertEqual(payload["error"]["code"], "VISION_CONFIG_INVALID")
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_status)
        self.assertEqual(computer_status["visionDetection"]["mode"], "invalid")
        self.assertIn("once / worker", computer_status["visionDetection"]["modeError"])
        self.assertFalse(computer_status["visionDetection"]["workerRunning"])
        self.assertFalse(events_log.exists())

        self.extra_env["BOT_LAUNCHER_VISION_DETECTOR_MODE"] = "worker"
        self.stop_platformd()
        self.proc = self.start_platformd()
        self.set_policy(allowed, ["screen_detect"])
        session = self.create_session({"title": "视觉 worker 复用", "workdir": str(workdir)})
        run = self.create_run(session["id"], "worker 复用检查")

        payload = self.tool_call(
            run, "screen_detect", {"path": "shots/first.png"}, "cb-vision-worker-1"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        self.assertEqual(payload["result"]["model"], "worker-yolo-ui")
        self.assertEqual(payload["result"]["version"], "2.1.0")
        self.assertEqual(payload["result"]["modelHash"], "sha256:worker")
        self.assertEqual(payload["result"]["backend"], "worker-stub")
        self.assertEqual(payload["result"]["detections"][0]["center"], {"x": 60, "y": 40})
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_status)
        info = computer_status["visionDetection"]
        self.assertEqual(info["mode"], "worker")
        self.assertEqual(info["idleTimeoutSeconds"], 1)
        self.assertTrue(info["workerRunning"])
        first_pid = info["workerPid"]
        self.assertIsInstance(first_pid, int)
        self.assertEqual(info["lastDetector"]["model"], "worker-yolo-ui")
        self.assertEqual(info["lastDetector"]["modelHash"], "sha256:worker")
        self.assertEqual(info["lastDetector"]["version"], "2.1.0")
        self.assertEqual(info["lastDetector"]["backend"], "worker-stub")

        payload = self.tool_call(
            run, "screen_detect", {"path": "shots/second.png"}, "cb-vision-worker-2"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(computer_status["visionDetection"]["workerPid"], first_pid)
        events = events_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(sum(1 for line in events if line.startswith("start ")), 1, events)
        requests = [line for line in events if line.startswith("request ")]
        self.assertEqual(len(requests), 2, events)
        self.assertTrue(requests[0].endswith(" first.png"), events)
        self.assertTrue(requests[1].endswith(" second.png"), events)

        payload = self.tool_call(
            run, "screen_detect", {"path": "shots/crash.png"}, "cb-vision-worker-crash"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        status, computer_status = self.api("GET", "/api/computer/status")
        second_pid = computer_status["visionDetection"]["workerPid"]
        self.assertTrue(computer_status["visionDetection"]["workerRunning"])
        self.assertNotEqual(second_pid, first_pid)
        events = events_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(sum(1 for line in events if line.startswith("start ")), 2, events)

        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            status, computer_status = self.api("GET", "/api/computer/status")
            self.assertEqual(status, 200, computer_status)
            if not computer_status["visionDetection"]["workerRunning"]:
                break
            time.sleep(0.1)
        info = computer_status["visionDetection"]
        self.assertFalse(info["workerRunning"], info)
        self.assertIsNone(info["workerPid"], info)
        try:
            os.kill(second_pid, 0)
            alive = True
        except ProcessLookupError:
            alive = False
        except PermissionError:
            alive = True
        self.assertFalse(alive, f"idle vision worker {second_pid} still alive")

        payload = self.tool_call(
            run, "screen_detect", {"path": "shots/shutdown.png"}, "cb-vision-worker-shutdown"
        )
        self.assertTrue(payload["result"]["ok"], payload)
        status, computer_status = self.api("GET", "/api/computer/status")
        shutdown_pid = computer_status["visionDetection"]["workerPid"]
        self.assertTrue(computer_status["visionDetection"]["workerRunning"])
        self.assertIsInstance(shutdown_pid, int)
        self.stop_platformd()
        try:
            os.kill(shutdown_pid, 0)
            shutdown_alive = True
        except ProcessLookupError:
            shutdown_alive = False
        except PermissionError:
            shutdown_alive = True
        self.assertFalse(shutdown_alive, f"vision worker {shutdown_pid} survived daemon shutdown")

    def test_rust_onnx_visiond_real_yolo(self) -> None:
        visiond = ROOT / "visiond" / "target" / "release" / "bot-launcher-visiond"
        model = ROOT / ".cache" / "vision-models" / "yolov8n.onnx"
        labels = ROOT / ".cache" / "vision-models" / "coco.names"
        sample = ROOT / ".cache" / "vision-models" / "bus.jpg"
        if not visiond.exists():
            self.skipTest("缺少 visiond release 二进制，跳真实 ONNX 测试")
        if not (model.exists() and labels.exists() and sample.exists()):
            self.skipTest("缺少 ONNX 模型/标签/样例图，跳真实 ONNX 测试")
        if not self.xvfb_display:
            self.skipTest("Xvfb 不可用，跳过真实 ONNX 桌面测试")
        if not shutil.which("import") or not shutil.which("xdotool") or not shutil.which("display"):
            self.skipTest("缺少 import/xdotool/display，跳过真实 ONNX 桌面测试")
        allowed = ALL_CAPABILITY_TOOLS + ["screen_detect"]
        self.extra_env["BOT_LAUNCHER_VISION_DETECTOR_CMD"] = (
            f"{visiond} --model {model} --labels {labels} --input-size 640 "
            "--threads 2 --model-name yolov8n --model-version 8.3"
        )
        self.extra_env["BOT_LAUNCHER_VISION_DETECTOR_MODE"] = "worker"
        self.extra_env["BOT_LAUNCHER_VISION_WORKER_IDLE_SECS"] = "2"
        self.extra_env["BOT_LAUNCHER_VISION_TIMEOUT_SECS"] = "30"
        self.stop_platformd()
        self.proc = self.start_platformd()
        self.set_policy(allowed, ["screen_detect", "pointer"])
        display_env = os.environ.copy()
        display_env["DISPLAY"] = self.xvfb_display
        viewer = subprocess.Popen(
            [
                shutil.which("display") or "display",
                "-geometry",
                "1024x768+0+0",
                "-backdrop",
                str(sample),
            ],
            env=display_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            mapped = False
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                found = subprocess.run(
                    ["xdotool", "search", "--onlyvisible", "--name", "ImageMagick"],
                    env=display_env,
                    capture_output=True,
                    text=True,
                )
                if found.stdout.strip():
                    mapped = True
                    break
                time.sleep(0.1)
            self.assertTrue(mapped, "bus.jpg 显示窗口未映射")

            workdir = Path(self.tmp.name) / "real-yolo-ws"
            session = self.create_session({"title": "真实 YOLO", "workdir": str(workdir)})
            run = self.create_run(session["id"], "真实 ONNX YOLO 检测")
            started = time.monotonic()
            payload = self.tool_call(
                run,
                "screen_detect",
                {
                    "path": "shots/real-yolo.png",
                    "min_confidence": 0.4,
                    "max_items": 10,
                },
                "cb-real-yolo-1",
            )
            elapsed = time.monotonic() - started
            self.assertTrue(payload["result"]["ok"], payload)
            result = payload["result"]
            self.assertEqual(result["model"], "yolov8n")
            self.assertEqual(result["version"], "8.3")
            self.assertTrue(result["modelHash"].startswith("sha256:"), result)
            self.assertEqual(len(result["modelHash"]), 7 + 64)
            self.assertEqual(result["backend"], "onnxruntime")
            self.assertEqual(result["device"], "cpu")
            self.assertTrue((workdir / "shots" / "real-yolo.png").is_file())
            self.assertEqual(result["width"], 1024)
            self.assertEqual(result["height"], 768)
            labels_found = [item["label"] for item in result["detections"]]
            self.assertIn("bus", labels_found, result)
            self.assertGreaterEqual(labels_found.count("person"), 2, result)
            self.assertLessEqual(result["detectionCount"], 10)
            self.assertGreater(result["detectionCount"], 0)
            self.assertLess(elapsed, 20.0)
            first = result["detections"][0]
            self.assertIn("center", first)
            self.assertGreater(first["box"]["width"], 1)
            status, computer_status = self.api("GET", "/api/computer/status")
            self.assertEqual(status, 200, computer_status)
            info = computer_status["visionDetection"]
            self.assertEqual(info["mode"], "worker")
            self.assertTrue(info["workerRunning"], info)
            first_pid = info["workerPid"]
            self.assertEqual(info["lastDetector"]["model"], "yolov8n")
            self.assertEqual(info["lastDetector"]["modelHash"], result["modelHash"])
            self.assertEqual(info["lastDetector"]["backend"], "onnxruntime")

            payload = self.tool_call(
                run,
                "screen_detect",
                {"path": "shots/real-yolo-2.png", "min_confidence": 0.4, "max_items": 5},
                "cb-real-yolo-2",
            )
            self.assertTrue(payload["result"]["ok"], payload)
            self.assertIsInstance(payload["result"]["screenshotId"], str)
            status, computer_status = self.api("GET", "/api/computer/status")
            self.assertEqual(computer_status["visionDetection"]["workerPid"], first_pid)
            self.assertLessEqual(payload["result"]["detectionCount"], 5)
            second = payload["result"]
            bus = next(item for item in second["detections"] if item["label"] == "bus")
            payload = self.tool_call(
                run,
                "pointer",
                {
                    "action": "move",
                    "x": bus["center"]["x"],
                    "y": bus["center"]["y"],
                    "screenshot_id": second["screenshotId"],
                },
                "cb-real-yolo-pointer",
            )
            self.assertTrue(payload["result"]["ok"], payload)
        finally:
            viewer.terminate()
            try:
                viewer.wait(timeout=2)
            except subprocess.TimeoutExpired:
                viewer.kill()
                viewer.wait(timeout=2)

    def test_rust_onnx_visiond_yolo11_rfdetr_ocr(self) -> None:
        visiond = ROOT / "visiond" / "target" / "release" / "bot-launcher-visiond"
        models = ROOT / ".cache" / "vision-models"
        required = [
            visiond,
            models / "yolo11n.onnx",
            models / "coco.names",
            models / "bus.jpg",
            models / "rfdetr" / "model_int8.onnx",
            models / "rfdetr" / "config.json",
            models / "omniparser" / "icon_detect.onnx",
            models / "ocr" / "ppocrv4_det.onnx",
            models / "ocr" / "ppocrv4_rec.onnx",
            models / "ocr" / "ppocr_keys_v1.txt",
        ]
        if not all(path.exists() for path in required):
            self.skipTest("缺少 visiond 或 YOLO11/RF-DETR/OCR 模型，跳过多模型测试")
        if not shutil.which("convert"):
            self.skipTest("缺少 ImageMagick convert，跳过 OCR 合成图测试")

        def run_worker(args: list[str], request: dict) -> dict:
            proc = subprocess.run(
                [str(visiond), *args],
                input=json.dumps(request, ensure_ascii=False) + "\n",
                text=True,
                capture_output=True,
                timeout=120,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
            lines = [line for line in proc.stdout.splitlines() if line.strip()]
            self.assertTrue(lines, proc.stderr)
            return json.loads(lines[-1])

        def detect_request(image: Path, min_confidence: float = 0.4) -> dict:
            return {
                "protocolVersion": 1,
                "imagePath": str(image),
                "minConfidence": min_confidence,
                "maxItems": 10,
            }

        labels = str(models / "coco.names")
        bus = models / "bus.jpg"
        common = ["--threads", "2"]

        yolo11 = run_worker(
            [
                "--model",
                str(models / "yolo11n.onnx"),
                "--labels",
                labels,
                "--input-size",
                "640",
                "--model-name",
                "yolo11n",
                "--model-version",
                "11",
                *common,
            ],
            detect_request(bus),
        )
        self.assertEqual(yolo11["model"], "yolo11n")
        self.assertEqual(yolo11["version"], "11")
        self.assertTrue(yolo11["modelHash"].startswith("sha256:5ad2aa77"), yolo11)
        yolo11_labels = [item["label"] for item in yolo11["detections"]]
        self.assertIn("bus", yolo11_labels, yolo11)
        self.assertGreaterEqual(yolo11_labels.count("person"), 2, yolo11)

        rfdetr = run_worker(
            [
                "--model",
                str(models / "rfdetr" / "model_int8.onnx"),
                "--backend",
                "rfdetr",
                "--config",
                str(models / "rfdetr" / "config.json"),
                "--input-size",
                "384",
                "--confidence",
                "0.5",
                "--model-name",
                "rfdetr-nano-int8",
                "--model-version",
                "1",
                *common,
            ],
            detect_request(bus, 0.5),
        )
        self.assertEqual(rfdetr["model"], "rfdetr-nano-int8")
        self.assertEqual(rfdetr["backend"], "onnxruntime")
        self.assertTrue(rfdetr["modelHash"].startswith("sha256:b7ac65b9"), rfdetr)
        rf_labels = [item["label"] for item in rfdetr["detections"]]
        self.assertIn("bus", rf_labels, rfdetr)
        self.assertGreaterEqual(rf_labels.count("person"), 2, rfdetr)
        bus_det = next(item for item in rfdetr["detections"] if item["label"] == "bus")
        self.assertGreater(bus_det["confidence"], 0.8)

        icon_labels = Path(self.tmp.name) / "icon.names"
        icon_labels.write_text("icon\n", encoding="utf-8")
        mock_ui = Path(self.tmp.name) / "mock-ui.png"
        subprocess.run(
            [
                shutil.which("convert") or "convert",
                "-size",
                "1024x768",
                "xc:#f3f4f6",
                "-fill",
                "#ffffff",
                "-draw",
                "roundrectangle 60,60 360,140 8,8",
                "-fill",
                "#e5e7eb",
                "-draw",
                "roundrectangle 60,170 500,260 8,8",
                "-fill",
                "#2563eb",
                "-draw",
                "roundrectangle 60,290 220,360 8,8",
                "-fill",
                "#111827",
                "-draw",
                "circle 700,120 740,120",
                "-fill",
                "#ef4444",
                "-draw",
                "roundrectangle 700,200 760,260 8,8",
                "-fill",
                "#10b981",
                "-draw",
                "circle 820,440 870,440",
                "-stroke",
                "#374151",
                "-strokewidth",
                "6",
                "-fill",
                "none",
                "-draw",
                "line 650,500 750,600 line 750,500 650,600",
                str(mock_ui),
            ],
            check=True,
            capture_output=True,
        )
        omniparser = run_worker(
            [
                "--model",
                str(models / "omniparser" / "icon_detect.onnx"),
                "--labels",
                str(icon_labels),
                "--input-size",
                "640",
                "--confidence",
                "0.2",
                "--model-name",
                "omniparser-icon-detect",
                "--model-version",
                "2",
                *common,
            ],
            detect_request(mock_ui, 0.2),
        )
        self.assertEqual(omniparser["model"], "omniparser-icon-detect")
        self.assertTrue(omniparser["modelHash"].startswith("sha256:c0d3d261"), omniparser)
        self.assertGreaterEqual(len(omniparser["detections"]), 2, omniparser)
        self.assertTrue(all(item["label"] == "icon" for item in omniparser["detections"]), omniparser)

        synthetic = Path(self.tmp.name) / "ocr-ui.png"
        subprocess.run(
            [
                shutil.which("convert") or "convert",
                "-size",
                "900x260",
                "xc:white",
                "-fill",
                "black",
                "-font",
                "DejaVu-Sans",
                "-pointsize",
                "48",
                "-annotate",
                "+40+100",
                "Save File Edit",
                "-pointsize",
                "36",
                "-annotate",
                "+40+190",
                "Open Settings Cancel",
                str(synthetic),
            ],
            check=True,
            capture_output=True,
        )
        ocr_common = [
            "--ocr-det",
            str(models / "ocr" / "ppocrv4_det.onnx"),
            "--ocr-rec",
            str(models / "ocr" / "ppocrv4_rec.onnx"),
            "--ocr-dict",
            str(models / "ocr" / "ppocr_keys_v1.txt"),
        ]
        ocr_args = [
            *ocr_common,
            "--model-name",
            "ppocrv4",
            "--model-version",
            "4",
            *common,
        ]
        ocr = run_worker(ocr_args, detect_request(synthetic, 0.0))
        self.assertEqual(ocr["model"], "ppocrv4")
        self.assertTrue(ocr["modelHash"].startswith("sha256:6f73ed25"), ocr)
        ocr_text = ocr.get("ocrText", "")
        self.assertIn("Open", ocr_text)
        self.assertIn("Settings", ocr_text)
        self.assertIn("Cancel", ocr_text)
        self.assertTrue(ocr["detections"], ocr)
        self.assertTrue(all(item["label"] == "text" for item in ocr["detections"]), ocr)
        self.assertTrue(all(item.get("text") for item in ocr["detections"]), ocr)

        combined = run_worker(
            [
                "--model",
                str(models / "yolo11n.onnx"),
                "--labels",
                labels,
                *ocr_common,
                "--threads",
                "2",
                "--model-name",
                "yolo11n+ppocrv4",
                "--model-version",
                "11+4",
            ],
            detect_request(synthetic, 0.4),
        )
        self.assertEqual(combined["model"], "yolo11n+ppocrv4")
        self.assertIn("Open", combined.get("ocrText", ""))
        self.assertTrue(combined["detections"], combined)
        self.assertTrue(all(item.get("text") for item in combined["detections"]), combined)

    def test_vision_model_catalog_install_switch_and_runtime(self) -> None:
        visiond = ROOT / "visiond" / "target" / "release" / "bot-launcher-visiond"
        cache_src = ROOT / ".cache" / "vision-models"
        required = [
            visiond,
            cache_src / "yolo11n.onnx",
            cache_src / "coco.names",
            cache_src / "ocr" / "ppocrv4_det.onnx",
            cache_src / "ocr" / "ppocrv4_rec.onnx",
            cache_src / "ocr" / "ppocr_keys_v1.txt",
            cache_src / "omniparser" / "icon_detect.onnx",
        ]
        if not all(path.exists() for path in required):
            self.skipTest("缺少 visiond 或模型缓存，跳过模型安装管理测试")
        routes = {
            "/yolo11n.onnx": cache_src / "yolo11n.onnx",
            "/ch_PP-OCRv4_det_infer.onnx": cache_src / "ocr" / "ppocrv4_det.onnx",
            "/ch_PP-OCRv4_rec_infer.onnx": cache_src / "ocr" / "ppocrv4_rec.onnx",
            "/ch_PP-OCR_keys_v1.txt": cache_src / "ocr" / "ppocr_keys_v1.txt",
        }

        class MirrorHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args: object) -> None:
                return

            def do_GET(self) -> None:  # noqa: N802
                path = self.path.split("?", 1)[0]
                target = None
                for suffix, file_path in routes.items():
                    if path.endswith(suffix):
                        target = file_path
                        break
                if target is None:
                    body = b"not found"
                    self.send_response(404)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                body = target.read_bytes()
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        server = ThreadingHTTPServer(("127.0.0.1", 0), MirrorHandler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        empty_cache = Path(self.tmp.name) / "vision-cache"
        empty_cache.mkdir()
        install_dir = Path(self.tmp.name) / "vision-installed"
        self.extra_env["BOT_LAUNCHER_VISION_WORKER_BINARY"] = str(visiond)
        self.extra_env["BOT_LAUNCHER_VISION_MODEL_DIR"] = str(install_dir)
        self.extra_env["BOT_LAUNCHER_VISION_MODEL_CACHE"] = str(empty_cache)
        self.extra_env["BOT_LAUNCHER_VISION_HF_MIRROR"] = f"http://127.0.0.1:{server.server_port}"
        self.stop_platformd()
        self.proc = self.start_platformd()
        try:
            status, catalog = self.api("GET", "/api/vision/models")
            self.assertEqual(status, 200, catalog)
            self.assertEqual(catalog["maxWeightBytes"], 500 * 1024 * 1024)
            self.assertTrue(catalog["worker"]["available"], catalog)
            model_map = {item["id"]: item for item in catalog["models"]}
            self.assertTrue(
                {"yolo11n", "yolov8n", "rfdetr_nano_int8", "ppocrv4", "omniparser_icon_detect"}
                <= set(model_map)
            )
            self.assertFalse(any(item["installed"] for item in catalog["models"]))
            self.assertEqual(
                catalog["settings"],
                {"enabled": False, "autoInstall": True, "models": ["yolo11n", "ppocrv4"]},
            )

            settings = self.settings_payload()
            bad = json.loads(json.dumps(settings))
            bad["vision"] = {"enabled": False, "autoInstall": True, "models": ["bogus"]}
            status, payload = self.api("PUT", "/api/settings", bad)
            self.assertEqual(status, 400, payload)
            self.assertEqual(payload["error"]["code"], "INVALID_SETTINGS")
            status, missing = self.api("POST", "/api/vision/models/bogus/install")
            self.assertEqual(status, 404, missing)
            self.assertEqual(missing["error"]["code"], "MODEL_NOT_FOUND")

            status, started = self.api("POST", "/api/vision/models/yolo11n/install")
            self.assertEqual(status, 202, started)
            deadline = time.monotonic() + 15
            yolo11 = None
            while time.monotonic() < deadline:
                status, catalog = self.api("GET", "/api/vision/models")
                yolo11 = next(item for item in catalog["models"] if item["id"] == "yolo11n")
                if yolo11["installed"]:
                    break
                time.sleep(0.1)
            self.assertTrue(yolo11 and yolo11["installed"], catalog)
            installed_model = install_dir / "yolo11n" / "yolo11n.onnx"
            self.assertTrue(installed_model.is_file())
            self.assertEqual(
                hashlib.sha256(installed_model.read_bytes()).hexdigest(),
                "5ad2aa77f7f678c06880f024444cb02f5eb53f991b4a64c819805c6c701fc9b8",
            )
            self.assertTrue((install_dir / "yolo11n" / "coco.names").is_file())
            self.assertTrue((install_dir / "yolo11n" / ".installed.json").is_file())

            settings = self.settings_payload()
            settings["vision"] = {
                "enabled": True,
                "autoInstall": True,
                "models": ["yolo11n", "ppocrv4"],
            }
            status, saved = self.api("PUT", "/api/settings", settings)
            self.assertEqual(status, 200, saved)
            self.assertTrue(saved["settings"]["vision"]["enabled"])
            deadline = time.monotonic() + 20
            ocr_model = None
            while time.monotonic() < deadline:
                status, catalog = self.api("GET", "/api/vision/models")
                ocr_model = next(item for item in catalog["models"] if item["id"] == "ppocrv4")
                if ocr_model["installed"] and catalog["active"]["ready"]:
                    break
                time.sleep(0.1)
            self.assertTrue(ocr_model and ocr_model["installed"], catalog)
            self.assertTrue(catalog["active"]["ready"], catalog)
            self.assertEqual(catalog["active"]["models"], ["yolo11n", "ppocrv4"])
            self.assertTrue((install_dir / "ppocrv4" / "det.onnx").is_file())
            self.assertTrue((install_dir / "ppocrv4" / "rec.onnx").is_file())
            self.assertTrue((install_dir / "ppocrv4" / "keys.txt").is_file())

            status, computer_status = self.api("GET", "/api/computer/status")
            self.assertEqual(status, 200, computer_status)
            vision_status = computer_status["visionDetection"]
            self.assertTrue(vision_status["configured"], vision_status)
            self.assertEqual(vision_status["source"], "settings")
            self.assertEqual(vision_status["mode"], "worker", vision_status)
            self.assertEqual(vision_status["runtime"]["models"], ["yolo11n", "ppocrv4"])

            # Selecting another uninstalled model while the switch is already
            # on must not download automatically (only opening the switch or
            # explicit install does).
            settings = self.settings_payload()
            settings["vision"]["models"] = ["yolo11n", "ppocrv4", "yolov8n"]
            status, saved = self.api("PUT", "/api/settings", settings)
            self.assertEqual(status, 200, saved)
            time.sleep(0.4)
            status, catalog = self.api("GET", "/api/vision/models")
            yolo8 = next(item for item in catalog["models"] if item["id"] == "yolov8n")
            self.assertFalse(yolo8["installed"], yolo8)
            self.assertEqual(yolo8["state"], "not_installed", yolo8)

            # Selecting OmniParser while already enabled must add it as an
            # auxiliary detector in the runtime command (not trigger download).
            omni_dir = install_dir / "omniparser_icon_detect"
            omni_dir.mkdir(parents=True, exist_ok=True)
            (omni_dir / "icon_detect.onnx").symlink_to(cache_src / "omniparser" / "icon_detect.onnx")
            (omni_dir / "labels.txt").write_text("icon\n", encoding="utf-8")
            (omni_dir / ".installed.json").write_text("{}", encoding="utf-8")
            settings = self.settings_payload()
            settings["vision"]["models"] = [
                "yolo11n",
                "ppocrv4",
                "omniparser_icon_detect",
            ]
            status, saved = self.api("PUT", "/api/settings", settings)
            self.assertEqual(status, 200, saved)
            status, catalog = self.api("GET", "/api/vision/models")
            self.assertEqual(
                catalog["active"]["models"],
                ["yolo11n", "omniparser_icon_detect", "ppocrv4"],
                catalog,
            )
            status, computer_status = self.api("GET", "/api/computer/status")
            self.assertEqual(
                computer_status["visionDetection"]["runtime"]["models"],
                ["yolo11n", "omniparser_icon_detect", "ppocrv4"],
            )

            if self.xvfb_display and shutil.which("import") and shutil.which("xdotool"):
                allowed = ALL_CAPABILITY_TOOLS + ["screen_detect"]
                self.set_policy(allowed, ["screen_detect"])
                workdir = Path(self.tmp.name) / "auto-vision-ws"
                session = self.create_session({"title": "自动视觉模型", "workdir": str(workdir)})
                run = self.create_run(session["id"], "自动配置视觉模型")
                payload = self.tool_call(
                    run, "screen_detect", {"path": "shots/auto.png"}, "cb-auto-vision"
                )
                self.assertTrue(payload["result"]["ok"], payload)
                self.assertEqual(
                    payload["result"]["model"],
                    "yolo11n+omniparser-icon-detect+ppocrv4",
                )
                self.assertEqual(payload["result"]["version"], "11+2+4")
                self.assertTrue((workdir / "shots" / "auto.png").is_file())
                status, computer_status = self.api("GET", "/api/computer/status")
                self.assertTrue(computer_status["visionDetection"]["workerRunning"])

            settings = self.settings_payload()
            popped = json.loads(json.dumps(settings))
            popped.pop("vision", None)
            status, payload = self.api("PUT", "/api/settings", popped)
            self.assertEqual(status, 200, payload)
            self.assertTrue(self.settings_payload()["vision"]["enabled"])

            settings = self.settings_payload()
            settings["vision"]["enabled"] = False
            status, saved = self.api("PUT", "/api/settings", settings)
            self.assertEqual(status, 200, saved)
            status, computer_status = self.api("GET", "/api/computer/status")
            self.assertFalse(computer_status["visionDetection"]["configured"])
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                status, computer_status = self.api("GET", "/api/computer/status")
                if not computer_status["visionDetection"]["workerRunning"]:
                    break
                time.sleep(0.05)
            self.assertFalse(computer_status["visionDetection"]["workerRunning"])
        finally:
            server.shutdown()
            server.server_close()

    def test_sidecar_engine_capabilities_and_refresh(self) -> None:
        self.stub.required_token = "sidecar-secret"
        self.stop_platformd()
        self.write_config(sidecar_token="sidecar-secret")
        self.proc = self.start_platformd()

        status, payload = self.api("GET", "/api/engines")
        self.assertEqual(status, 200, payload)
        self.assertEqual(payload["protocolVersions"], [1, 2])
        self.assertEqual(payload["limits"]["concurrencyTotal"], 8)
        self.assertEqual(payload["limits"]["attachmentsMaxCount"], 16)
        self.assertEqual(payload["limits"]["attachmentsMaxBytes"], 33554432)
        self.assertEqual(payload["deliveryModes"], ["callback", "sse"])
        self.assertTrue(payload["authRequired"])
        engines = {engine["name"]: engine for engine in payload["engines"]}
        self.assertNotIn("fake", engines)
        self.assertTrue(engines["pi"]["available"])
        self.assertEqual(engines["pi"]["version"], "1.10.0")
        self.assertEqual(engines["pi"]["parser"], "pi")
        self.assertEqual(engines["pi"]["source"], "config")
        self.assertEqual(engines["pi"]["modelSource"], "engine")
        self.assertTrue(engines["pi"]["supportsAttachments"])
        self.assertTrue(engines["pi"]["supportsMcp"])
        self.assertEqual(engines["omp"]["source"], "discovered")
        self.assertEqual(engines["omp"]["parser"], "omp")
        self.assertFalse(engines["missing-cli"]["available"])
        self.assertIn("未找到", engines["missing-cli"]["unavailableReason"])

        status, refreshed = self.api("POST", "/api/engines/refresh")
        self.assertEqual(status, 200, refreshed)
        refreshed_engines = {engine["name"]: engine for engine in refreshed["engines"]}
        self.assertNotIn("fake", refreshed_engines)
        self.assertEqual(refreshed_engines["pi"]["version"], "1.10.1")
        self.assertEqual(refreshed_engines["omp"]["source"], "discovered")
        self.assertEqual(self.stub.engine_refresh_count, 1)
        request = next(
            req
            for req in self.stub.requests
            if req["path"] == "/v1/admin/engines/refresh"
        )
        self.assertEqual(
            request["headers"].get("authorization"),
            "Bearer sidecar-secret",
        )

        session = self.create_session({"title": "v2.1 会话绑定"})
        run = self.create_run(session["id"], "检查 agentSessionId")
        step = self.base_event(run, "step_completed", "cb-v21-step")
        step.update(
            {
                "status": "submitted",
                "output": {"text": "完成"},
                "agentSessionId": "agent_v21_bind",
            }
        )
        status, receipt = self.callback(step)
        self.assertEqual(status, 200, receipt)
        settled = self.base_event(run, "settled", "cb-v21-settled")
        settled.update(
            {
                "runtimeStatus": "completed",
                "agentSessionId": "agent_v21_bind",
            }
        )
        status, _ = self.callback(settled)
        self.assertEqual(status, 200)
        self.assertEqual(
            self.run_view(run["run_id"])["agentSessionId"], "agent_v21_bind"
        )

    def test_data_retention_cleanup(self) -> None:
        session = self.create_session({"title": "数据保留清理"})
        run = self.create_run(session["id"], "保留清理测试")
        self.complete_run(run, "完成")
        tasks_dir = self.data_dir / "tasks"
        tasks_dir.mkdir(parents=True, exist_ok=True)
        old_log = tasks_dir / "old-task.log"
        new_log = tasks_dir / "new-task.log"
        old_log.write_text("old", encoding="utf-8")
        new_log.write_text("new", encoding="utf-8")
        old_ts = "2000-01-01T00:00:00.000Z"
        new_ts = "2999-01-01T00:00:00.000Z"
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE runs SET created_at = ? WHERE run_id = ?",
                (old_ts, run["run_id"]),
            )
            db.execute(
                "INSERT INTO callbacks(callback_id, kind, body, response, created_at) VALUES (?,?,?,?,?)",
                ("old-startup", "turn", "{}", "{}", old_ts),
            )
            db.execute(
                "INSERT INTO callbacks(callback_id, kind, body, response, created_at) VALUES (?,?,?,?,?)",
                ("new-callback", "turn", "{}", "{}", new_ts),
            )
            db.execute(
                "INSERT INTO audit_log(created_at, category, action, actor, detail_json) VALUES (?,?,?,?,?)",
                (old_ts, "test", "old", "test", "{}"),
            )
            db.execute(
                "INSERT INTO audit_log(created_at, category, action, actor, detail_json) VALUES (?,?,?,?,?)",
                (new_ts, "test", "new", "test", "{}"),
            )
            db.execute(
                "INSERT INTO run_events(session_id, run_id, kind, status, created_at) VALUES (?,?,?,?,?)",
                (session["id"], run["run_id"], "tool", "completed", old_ts),
            )
            db.execute(
                "INSERT INTO run_events(session_id, run_id, kind, status, created_at) VALUES (?,?,?,?,?)",
                (session["id"], run["run_id"], "tool", "completed", new_ts),
            )
            for task_id, status, finished_at, log_path in [
                ("task-old", "completed", old_ts, str(old_log)),
                ("task-new", "completed", new_ts, str(new_log)),
                ("task-running", "running", None, str(new_log)),
            ]:
                db.execute(
                    "INSERT INTO background_tasks(id, session_id, command, status, log_path, created_at, finished_at) VALUES (?,?,?,?,?,?,?)",
                    (task_id, session["id"], "true", status, log_path, old_ts, finished_at),
                )
            db.execute(
                "INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES (?,?,?,?)",
                ("/tmp/expired-lock", session["id"], old_ts, old_ts),
            )
            db.execute(
                "INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES (?,?,?,?)",
                ("/tmp/valid-lock", session["id"], new_ts, new_ts),
            )
            db.commit()
        finally:
            db.close()

        self.stop_platformd()
        self.proc = self.start_platformd()
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline and old_log.exists():
            time.sleep(0.05)
        self.assertFalse(old_log.exists(), "启动清理应删除过期任务日志")
        self.assertTrue(new_log.exists())
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            self.assertEqual(
                db.execute(
                    "SELECT COUNT(*) FROM callbacks WHERE callback_id = 'old-startup'"
                ).fetchone()[0],
                0,
            )
            self.assertEqual(
                db.execute(
                    "SELECT COUNT(*) FROM callbacks WHERE callback_id = 'new-callback'"
                ).fetchone()[0],
                1,
            )
            self.assertEqual(
                db.execute("SELECT COUNT(*) FROM background_tasks WHERE id = 'task-old'").fetchone()[0],
                0,
            )
            self.assertEqual(
                db.execute("SELECT COUNT(*) FROM background_tasks WHERE id = 'task-new'").fetchone()[0],
                1,
            )
            manual_log = tasks_dir / "manual-old.log"
            manual_log.write_text("old", encoding="utf-8")
            db.execute(
                "INSERT INTO callbacks(callback_id, kind, body, response, created_at) VALUES (?,?,?,?,?)",
                ("old-manual", "turn", "{}", "{}", old_ts),
            )
            db.execute(
                "INSERT INTO audit_log(created_at, category, action, actor, detail_json) VALUES (?,?,?,?,?)",
                (old_ts, "test", "old-manual", "test", "{}"),
            )
            db.execute(
                "INSERT INTO run_events(session_id, run_id, kind, status, created_at) VALUES (?,?,?,?,?)",
                (session["id"], run["run_id"], "tool", "completed", old_ts),
            )
            db.execute(
                "INSERT INTO background_tasks(id, session_id, command, status, log_path, created_at, finished_at) VALUES (?,?,?,?,?,?,?)",
                ("task-manual", session["id"], "true", "completed", str(manual_log), old_ts, old_ts),
            )
            db.execute(
                "INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES (?,?,?,?)",
                ("/tmp/manual-expired-lock", session["id"], old_ts, old_ts),
            )
            db.commit()
        finally:
            db.close()
        status, report = self.api("POST", "/api/maintenance/cleanup", {})
        self.assertEqual(status, 200, report)
        self.assertGreaterEqual(report["callbacks"], 1)
        self.assertGreaterEqual(report["auditLog"], 1)
        self.assertGreaterEqual(report["runEvents"], 1)
        self.assertGreaterEqual(report["backgroundTasks"], 1)
        self.assertGreaterEqual(report["folderLocks"], 1)
        self.assertGreaterEqual(report["backgroundLogFiles"], 1)
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            self.assertEqual(
                db.execute("SELECT COUNT(*) FROM callbacks WHERE callback_id = 'old-manual'").fetchone()[0],
                0,
            )
            self.assertEqual(
                db.execute("SELECT COUNT(*) FROM audit_log WHERE action = 'new'").fetchone()[0],
                1,
            )
            self.assertEqual(
                db.execute("SELECT COUNT(*) FROM folder_locks WHERE path = '/tmp/valid-lock'").fetchone()[0],
                1,
            )
        finally:
            db.close()

    def test_screenshot_retention_cleanup(self) -> None:
        self.extra_env["BOT_LAUNCHER_COMPUTER_BACKEND"] = "windows-stub"
        self.stop_platformd()
        self.proc = self.start_platformd()
        self.set_policy(ALL_CAPABILITY_TOOLS, ["screenshot"])
        workdir = Path(self.tmp.name) / "shot-retention-ws"
        session = self.create_session({"title": "截图清理", "workdir": str(workdir)})
        run = self.create_run(session["id"], "截图留存测试")
        payload = self.tool_call(
            run,
            "screenshot",
            {"path": "shots/retained.png"},
            "cb-shot-retention",
        )
        self.assertTrue(payload["result"]["ok"], payload)
        shot = workdir / "shots" / "retained.png"
        self.assertTrue(shot.is_file(), shot)
        self.complete_run(run, "截图完成")
        detail = self.session_view(session["id"])
        step = next(
            item
            for item in detail["computerSteps"]
            if item.get("screenshotPath") == "shots/retained.png"
        )
        self.assertEqual(step["tool"], "screenshot")
        status, computer_status = self.api("GET", "/api/computer/status")
        self.assertEqual(status, 200, computer_status)
        self.assertGreaterEqual(computer_status.get("screenshotRetentionSeconds", 0), 60)

        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "UPDATE computer_steps SET created_at = '2000-01-01T00:00:00.000Z' WHERE run_id = ?",
                (run["run_id"],),
            )
            db.commit()
        finally:
            db.close()

        self.stop_platformd()
        self.proc = self.start_platformd()
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline and shot.exists():
            time.sleep(0.05)
        self.assertFalse(shot.exists(), "过期截图文件应被启动清理")
        detail = self.session_view(session["id"])
        cleaned = next(
            item for item in detail["computerSteps"] if item["tool"] == "screenshot"
        )
        self.assertIsNone(cleaned.get("screenshotPath"))
        # Untouched files in the workspace must remain.
        self.assertTrue((workdir / "shots").is_dir())

    def _update_run_db(self, run_id: str, **columns) -> None:
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            assignments = ", ".join(f"{name} = ?" for name in columns)
            db.execute(
                f"UPDATE runs SET {assignments} WHERE run_id = ?",
                [*columns.values(), run_id],
            )
            db.commit()
        finally:
            db.close()

    def test_run_watchdog_budget_idle_activity_approval_and_extend(self) -> None:
        now = datetime.now(timezone.utc)
        now_iso = now.isoformat().replace("+00:00", "Z")
        old_iso = (now - timedelta(seconds=30)).isoformat().replace("+00:00", "Z")

        session = self.create_session({"title": "看门狗预算"})
        run = self.create_run(session["id"], "延长预算")
        self._update_run_db(
            run["run_id"],
            budget_seconds=2,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=300,
        )
        time.sleep(1.2)
        status, extended = self.api(
            "POST",
            f"/api/runs/{run['run_id']}/extend",
            {"seconds": 10},
        )
        self.assertEqual(status, 200, extended)
        self.assertGreaterEqual(extended["run"]["budgetSeconds"], 12)
        time.sleep(1.4)
        current = self.run_view(run["run_id"])
        self.assertEqual(current["status"], "running", current)
        self.assertEqual(current["phase"], "running")
        self.complete_run(run, "延长后完成")
        completed = self.run_view(run["run_id"])
        self.assertEqual(completed["status"], "completed")
        self.assertEqual(completed["phase"], "completed")

        session2 = self.create_session({"title": "预算耗尽"})
        run2 = self.create_run(session2["id"], "预算耗尽测试")
        self._update_run_db(
            run2["run_id"],
            budget_seconds=1,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=300,
        )
        failed_budget = self.wait_run(
            run2["run_id"], lambda r: r["status"] == "failed", timeout=5
        )
        self.assertEqual(failed_budget["error"]["code"], "RUN_BUDGET_EXCEEDED")
        self.assertEqual(failed_budget["phase"], "failed")
        self.assertEqual(failed_budget["cancelReason"], "budget_exceeded")
        self.stub.wait_cancel(run2["run_id"], timeout=3)

        session3 = self.create_session({"title": "空闲超时"})
        run3 = self.create_run(session3["id"], "空闲超时测试")
        self._update_run_db(
            run3["run_id"],
            budget_seconds=60,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=1,
            last_activity_at=old_iso,
            active_tool_count=0,
            active_model_count=0,
        )
        failed_idle = self.wait_run(
            run3["run_id"], lambda r: r["status"] == "failed", timeout=5
        )
        self.assertEqual(failed_idle["error"]["code"], "ENGINE_IDLE_TIMEOUT")
        self.assertEqual(failed_idle["cancelReason"], "engine_idle_timeout")

        session4 = self.create_session({"title": "模型活动抑制空闲"})
        run4 = self.create_run(session4["id"], "模型活动中")
        self._update_run_db(
            run4["run_id"],
            budget_seconds=60,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=1,
            last_activity_at=old_iso,
            active_model_count=1,
            active_tool_count=0,
        )
        time.sleep(1.6)
        active_view = self.run_view(run4["run_id"])
        self.assertEqual(active_view["status"], "running", active_view)
        self._update_run_db(
            run4["run_id"],
            active_model_count=0,
            last_activity_at=old_iso,
        )
        failed_after_model = self.wait_run(
            run4["run_id"], lambda r: r["status"] == "failed", timeout=5
        )
        self.assertEqual(failed_after_model["error"]["code"], "ENGINE_IDLE_TIMEOUT")

        session5 = self.create_session({"title": "审批暂停预算"})
        run5 = self.create_run(session5["id"], "审批等待不消耗预算")
        self._update_run_db(
            run5["run_id"],
            budget_seconds=1,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=300,
        )
        db = sqlite3.connect(self.data_dir / "platform.sqlite", timeout=5)
        try:
            db.execute(
                "INSERT INTO approvals(id, run_id, session_id, bot_id, tool_name, args_json, "
                "args_hash, callback_id, status, created_at) "
                "VALUES(?,?,?,?,?,?,?,?,?,?)",
                (
                    "appr_watchdog_pending",
                    run5["run_id"],
                    run5["session_id"],
                    "pi",
                    "run_command",
                    json.dumps({"command": "echo pause"}),
                    "hash-watchdog",
                    None,
                    "pending",
                    now_iso,
                ),
            )
            db.commit()
        finally:
            db.close()
        time.sleep(1.6)
        paused_view = self.run_view(run5["run_id"])
        self.assertEqual(paused_view["status"], "running", paused_view)
        self.assertEqual(paused_view["phase"], "waiting_approval")
        self.complete_run(run5, "审批等待后完成")
        finished = self.run_view(run5["run_id"])
        self.assertEqual(finished["status"], "completed")

    def test_run_activity_model_proxy_and_tool_keep_run_alive(self) -> None:
        upstream = StubUpstream(delay=3.0)
        self.addCleanup(upstream.close)
        status, created = self.api(
            "POST",
            "/api/providers",
            {
                "name": "Slow Provider",
                "kind": "openai",
                "baseUrl": upstream.url,
                "tokenEnv": "SLOW_PROVIDER_TOKEN",
                "models": ["slow-model"],
                "defaultModel": "slow-model",
            },
        )
        self.assertEqual(status, 201, created)
        provider_id = created["provider"]["id"]
        status, payload = self.api(
            "PUT", "/api/secrets/SLOW_PROVIDER_TOKEN", {"value": "slow-secret"}
        )
        self.assertEqual(status, 200, payload)
        settings = self.settings_payload()
        settings["runtime"]["providerId"] = provider_id
        settings["runtime"]["modelId"] = None
        settings["runtime"]["baseUrl"] = None
        settings["runtime"]["modelTokenEnv"] = None
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)

        now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
        old_iso = (
            datetime.now(timezone.utc) - timedelta(seconds=30)
        ).isoformat().replace("+00:00", "Z")
        session = self.create_session({"title": "模型活动"})
        run = self.create_run(session["id"], "慢模型请求")
        self._update_run_db(
            run["run_id"],
            budget_seconds=60,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=1,
            last_activity_at=old_iso,
        )
        runtime = run["request"]["runtime"]
        result: dict = {}

        def proxy_call() -> None:
            status_code, body = self.request(
                "POST",
                "/model-proxy/chat/completions",
                {"model": runtime["modelId"], "messages": [{"role": "user", "content": "hi"}]},
                headers={"Authorization": f"Bearer {runtime['modelToken']}"},
            )
            result["status"] = status_code
            result["body"] = body

        worker = threading.Thread(target=proxy_call, daemon=True)
        worker.start()
        time.sleep(1.4)
        mid = self.run_view(run["run_id"])
        self.assertEqual(mid["status"], "running", mid)
        self.assertEqual(mid["phase"], "model", mid)
        self.assertGreaterEqual(mid["activeModelCount"], 1, mid)
        worker.join(timeout=8)
        self.assertEqual(result.get("status"), 200, result)
        self.complete_run(run, "慢模型完成")
        self.assertEqual(self.run_view(run["run_id"])["status"], "completed")

        self.set_policy(["get_time", "list_notes", "run_command"], ["run_command"])
        session2 = self.create_session({"title": "工具执行活动"})
        run2 = self.create_run(session2["id"], "长命令")
        self._update_run_db(
            run2["run_id"],
            budget_seconds=60,
            budget_active_ms=0,
            budget_started_at=now_iso,
            idle_timeout_seconds=1,
            last_activity_at=old_iso,
        )
        tool_result: dict = {}

        def tool_call() -> None:
            tool_result["payload"] = self.tool_call(
                run2,
                "run_command",
                {"command": "sleep 2 && printf tool-ok", "timeout_seconds": 6},
                "cb-long-tool",
            )

        tool_worker = threading.Thread(target=tool_call, daemon=True)
        tool_worker.start()
        time.sleep(1.3)
        mid_tool = self.run_view(run2["run_id"])
        self.assertEqual(mid_tool["status"], "running", mid_tool)
        self.assertEqual(mid_tool["phase"], "tool", mid_tool)
        self.assertGreaterEqual(mid_tool["activeToolCount"], 1, mid_tool)
        tool_worker.join(timeout=8)
        self.assertIn("result", tool_result.get("payload", {}))
        self.assertTrue(tool_result["payload"]["result"]["ok"], tool_result)
        self.complete_run(run2, "长命令完成")
        self.assertEqual(self.run_view(run2["run_id"])["status"], "completed")

    def test_model_proxy_first_byte_timeout(self) -> None:
        self.stop_platformd()
        cfg = json.loads(self.config_path.read_text(encoding="utf-8"))
        cfg["modelProxy"] = {
            "tokenGraceSeconds": 300,
            "firstByteTimeoutSeconds": 5,
            "streamIdleTimeoutSeconds": 5,
        }
        self.config_path.write_text(json.dumps(cfg, ensure_ascii=False), encoding="utf-8")
        self.proc = self.start_platformd()

        upstream = StubUpstream(delay=7.0)
        self.addCleanup(upstream.close)
        status, created = self.api(
            "POST",
            "/api/providers",
            {
                "name": "Timeout Provider",
                "kind": "openai",
                "baseUrl": upstream.url,
                "tokenEnv": "TIMEOUT_PROVIDER_TOKEN",
                "models": ["timeout-model"],
                "defaultModel": "timeout-model",
            },
        )
        self.assertEqual(status, 201, created)
        provider_id = created["provider"]["id"]
        status, payload = self.api(
            "PUT", "/api/secrets/TIMEOUT_PROVIDER_TOKEN", {"value": "timeout-secret"}
        )
        self.assertEqual(status, 200, payload)
        settings = self.settings_payload()
        settings["runtime"]["providerId"] = provider_id
        settings["runtime"]["modelId"] = None
        settings["runtime"]["baseUrl"] = None
        settings["runtime"]["modelTokenEnv"] = None
        status, payload = self.api("PUT", "/api/settings", settings)
        self.assertEqual(status, 200, payload)
        session = self.create_session({"title": "首包超时"})
        run = self.create_run(session["id"], "慢响应")
        runtime = run["request"]["runtime"]
        started = time.monotonic()
        status, timed_out = self.request(
            "POST",
            "/model-proxy/chat/completions",
            {"model": runtime["modelId"], "messages": [{"role": "user", "content": "hi"}]},
            headers={"Authorization": f"Bearer {runtime['modelToken']}"},
        )
        elapsed = time.monotonic() - started
        self.assertEqual(status, 504, timed_out)
        self.assertEqual(timed_out["error"]["code"], "MODEL_FIRST_BYTE_TIMEOUT")
        self.assertGreaterEqual(elapsed, 4.5)
        self.complete_run(run, "首包超时后结束")


if __name__ == "__main__":
    unittest.main(verbosity=2)
