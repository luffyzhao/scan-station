#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""条码上传 mock 服务端：项目测试时接收 Luffy Workstation 的条码上传。

与 upload_worker 的投递协议对齐：
  接收  POST 任意路径，body 为条码事件 JSON（eventId/text/format/...）
  校验  Idempotency-Key 头 = base64(text 的 UTF-8 字节)，作为幂等键去重
  校验  Authorization: Bearer <token>（用 --token 开启，缺失/错误回 401）
  返回  {"message": str, "status": "success"|"warn"|"error",
         "data": {"<key>": [tips...]}}，客户端据 message 播报、tips 上屏

测试钩子（按条码 text 前缀触发，便于验证客户端重试/死信/展示逻辑）：
  RETRY500*  → 500（可重试：客户端指数退避重投，耗尽转死信）
  RETRY429*  → 429 + Retry-After: 2（可重试，客户端按提示延迟重投）
  FAIL400*   → 400（终态失败，不重试）
  WARN*      → 200 但 status=warn，带两条提示
  BIZERR*    → 200 但 status=error（业务失败，客户端不重试）
  其他        → 200 status=success，message「入库成功」

幂等语义：只对已 2xx 处理的键去重。同一 Idempotency-Key 再次到达时
直接回 200「重复请求已忽略」，不再触发钩子——模拟真实服务端
"已处理但响应丢失，客户端重发" 的场景（协议文档 §5.3 L3）。

用法：
  python scripts/test_upload.py                      # 0.0.0.0:8080
  python scripts/test_upload.py --port 9000 --token abc123
  python scripts/test_upload.py --delay 300          # 每次响应延迟 300ms
  python scripts/test_upload.py --db uploads.jsonl   # 落盘留存
"""

import argparse
import base64
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

RESPONSE_BODY_MAX_BYTES = 4096  # 客户端读取上限（data/upload.rs），服务端不超限


class State:
    """服务状态：幂等键集合（只记 2xx）、计数、可选落盘。"""

    def __init__(self, token: str, delay_ms: float, db_path: str):
        self.token = token
        self.delay_ms = delay_ms
        self.db_path = db_path
        self.seen_keys = set()
        self.received = 0
        self.duplicated = 0
        self.rejected = 0
        self.lock = threading.Lock()
        self.db_file = open(db_path, "a", encoding="utf-8") if db_path else None

    def record(self, line: dict):
        if self.db_file:
            self.db_file.write(json.dumps(line, ensure_ascii=False) + "\n")
            self.db_file.flush()


STATE: State


def decode_key(header: str) -> str:
    """Idempotency-Key = base64(text)；解码失败按原文返回。"""
    try:
        return base64.b64decode(header.encode("ascii")).decode("utf-8")
    except Exception:
        return header


def make_response(text: str) -> tuple:
    """按 text 前缀决定响应。返回 (http_status, body_dict)。"""
    if text.startswith("RETRY500"):
        return 500, {"message": "模拟服务端故障", "status": "error"}
    if text.startswith("RETRY429"):
        return 429, {"message": "模拟限流", "status": "error"}
    if text.startswith("FAIL400"):
        return 400, {"message": "模拟参数错误（终态）", "status": "error"}
    if text.startswith("WARN"):
        return 200, {
            "message": "入库成功（有告警）",
            "status": "warn",
            "data": {"notice": ["库存不足，请复核", "批次号未登记"]},
        }
    if text.startswith("BIZERR"):
        return 200, {
            "message": "业务校验失败：条码未备案",
            "status": "error",
            "data": {"notice": ["该条码不在白名单"]},
        }
    return 200, {
        "message": "入库成功",
        "status": "success",
        "data": {"notice": [f"mock 接收于 {time.strftime('%H:%M:%S')}"]},
    }


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "BarcodeUploadMock/1.0"

    def log_message(self, *args):  # 静默默认访问日志，自己打印
        pass

    def _send_json(self, status: int, body: dict, extra_headers=None):
        payload = json.dumps(body, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        for name, value in (extra_headers or []):
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        if self.path in ("/", "/health"):
            with STATE.lock:
                body = {
                    "message": "barcode upload mock 正常",
                    "status": "success",
                    "data": {
                        "stats": [
                            f"累计接收 {STATE.received}",
                            f"幂等去重 {STATE.duplicated}",
                            f"鉴权拒绝 {STATE.rejected}",
                        ]
                    },
                }
            self._send_json(200, body)
        else:
            self._send_json(404, {"message": "not found", "status": "error"})

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        try:
            body = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            self._send_json(400, {"message": "请求体不是合法 JSON", "status": "error"})
            return

        # 鉴权：配置了 --token 就必须带对 Bearer。
        if STATE.token:
            expect = f"Bearer {STATE.token}"
            if self.headers.get("Authorization") != expect:
                with STATE.lock:
                    STATE.rejected += 1
                print(f"[{time.strftime('%H:%M:%S')}] 401 鉴权失败：{self.headers.get('Authorization')!r}")
                self._send_json(401, {"message": "鉴权失败", "status": "error"})
                return

        key_header = self.headers.get("Idempotency-Key", "")
        text = body.get("text", "") if isinstance(body, dict) else ""
        key_text = decode_key(key_header)
        event_id = body.get("eventId", "?") if isinstance(body, dict) else "?"

        # L3 幂等：已 2xx 处理过的键直接回成功，不再触发钩子。
        with STATE.lock:
            duplicate = key_header in STATE.seen_keys
            STATE.received += 1
            if duplicate:
                STATE.duplicated += 1
        if duplicate:
            print(f"[{time.strftime('%H:%M:%S')}] 200 幂等去重：text={key_text!r} eventId={event_id}")
            self._send_json(200, {"message": "重复请求已忽略", "status": "success"})
            return

        if key_header and key_text != text:
            print(f"[{time.strftime('%H:%M:%S')}] 警告：Idempotency-Key 解码 {key_text!r} 与 body text {text!r} 不一致")

        status, resp_body = make_response(text)
        if 200 <= status < 300:
            with STATE.lock:
                STATE.seen_keys.add(key_header)
        STATE.record({
            "at": time.strftime("%Y-%m-%dT%H:%M:%S"),
            "httpStatus": status,
            "idempotencyKey": key_text,
            "body": body,
        })

        fmt = body.get("format", "?") if isinstance(body, dict) else "?"
        print(f"[{time.strftime('%H:%M:%S')}] {status} text={text!r} format={fmt} eventId={event_id}")

        if STATE.delay_ms > 0:
            time.sleep(STATE.delay_ms / 1000)
        extra = [("Retry-After", "2")] if status == 429 else None
        self._send_json(status, resp_body, extra)


def main() -> int:
    global STATE
    parser = argparse.ArgumentParser(
        description="条码上传 mock 服务端：接收并应答 Workstation 的条码上传。",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--host", default="0.0.0.0", help="监听地址（默认 0.0.0.0）")
    parser.add_argument("--port", type=int, default=8080, help="监听端口（默认 8080）")
    parser.add_argument("--token", default="", help="要求 Bearer Token（默认不校验）")
    parser.add_argument("--delay", type=float, default=0, help="每次响应延迟毫秒（默认 0）")
    parser.add_argument("--db", default="", help="把每次请求落盘到 JSONL 文件")
    args = parser.parse_args()

    STATE = State(args.token, args.delay, args.db)
    server = ThreadingHTTPServer((args.host, args.port), Handler)
    url = f"http://127.0.0.1:{args.port}/upload"
    print(f"条码上传 mock 已启动：{url}")
    print("在 Workstation「上传设置」里填入上面的地址即可联调；Ctrl+C 停止。")
    print("测试钩子：RETRY500* / RETRY429* / FAIL400* / WARN* / BIZERR*")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n已停止。")
    finally:
        server.server_close()
        if STATE.db_file:
            STATE.db_file.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
