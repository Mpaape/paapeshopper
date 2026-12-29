"""Host-side ADB bridge for a dedicated Android device.

This process runs on a machine that can reach one Android device through ADB
(USB or wireless debugging). It does not hold marketplace credentials: the
account session stays inside the official apps on the device. Callers can read
the screen/UI hierarchy, launch an app or URL, and send tap/swipe/text/key
events; PaapeShopper's device broker is responsible for allocating one device
per person and for authenticating callers.

Security:
- every endpoint requires `Authorization: Bearer $DEVICE_HOST_TOKEN`;
- only a small allowlist of intents/actions is exposed;
- all arguments are validated and passed to adb without a remote shell where
  possible; URL/text payloads are quoted for `adb shell`;
- no request body, token, or screen content is logged.

Environment:
  DEVICE_HOST_TOKEN   required shared secret
  DEVICE_HOST_BIND    default 0.0.0.0
  DEVICE_HOST_PORT    default 8790
  ANDROID_SERIAL      optional adb serial (needed with more than one device)
  ADB_BIN             adb executable (default: adb)
"""
from __future__ import annotations

import hmac
import json
import os
import re
import shlex
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

ADB_BIN = os.environ.get("ADB_BIN", "adb")
SERIAL = os.environ.get("ANDROID_SERIAL") or None
TOKEN = os.environ.get("DEVICE_HOST_TOKEN", "")
BIND = os.environ.get("DEVICE_HOST_BIND", "0.0.0.0")
SEARCH_ONLY = os.getenv("DEVICE_HOST_SEARCH_ONLY") == "1"
PORT = int(os.environ.get("DEVICE_HOST_PORT", "8790"))

ADB_LOCK = threading.RLock()
PACKAGE_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z0-9_]+)+$")
KEYS = {
    "enter": "KEYCODE_ENTER",
    "tab": "KEYCODE_TAB",
    "backspace": "KEYCODE_DEL",
    "back": "KEYCODE_BACK",
    "home": "KEYCODE_HOME",
    "recents": "KEYCODE_APP_SWITCH",
    "escape": "KEYCODE_ESCAPE",
    "search": "KEYCODE_SEARCH",
}


class DeviceError(RuntimeError):
    pass


def adb(args: list[str], *, timeout: float = 20.0, binary: bool = False) -> bytes | str:
    cmd = [ADB_BIN]
    if SERIAL:
        cmd += ["-s", SERIAL]
    cmd += args
    try:
        done = subprocess.run(cmd, capture_output=True, timeout=timeout)
    except FileNotFoundError as exc:
        raise DeviceError("adb not installed") from exc
    except subprocess.TimeoutExpired as exc:
        raise DeviceError("adb command timed out") from exc
    if done.returncode != 0:
        message = done.stderr.decode("utf-8", "replace").strip()[:200]
        raise DeviceError(message or "adb command failed")
    if binary:
        return done.stdout
    return done.stdout.decode("utf-8", "replace")


def shell(command: str, *, timeout: float = 15.0) -> str:
    return str(adb(["shell", command], timeout=timeout))


def device_state() -> dict:
    with ADB_LOCK:
        booted = shell("getprop sys.boot_completed", timeout=8).strip()
        if booted != "1":
            raise DeviceError("device is not booted")
        model = shell("getprop ro.product.model", timeout=8).strip()
        release = shell("getprop ro.build.version.release", timeout=8).strip()
        return {"status": "ok", "model": model, "android": release}


def launch_package(package: str) -> None:
    if not PACKAGE_RE.match(package):
        raise DeviceError("invalid package name")
    with ADB_LOCK:
        # `monkey` resolves the launcher activity without us hardcoding one.
        out = shell(f"monkey -p {shlex.quote(package)} -c android.intent.category.LAUNCHER 1")
        if "No activities found" in out or "monkey aborted" in out:
            raise DeviceError("app has no launchable activity")


def launch_url(url: str) -> None:
    parsed = urlparse(url)
    if parsed.scheme not in ("http", "https") or not parsed.hostname:
        raise DeviceError("only http(s) URLs are accepted")
    with ADB_LOCK:
        shell(f"am start -a android.intent.action.VIEW -d {shlex.quote(url)}")


def tap(x: int, y: int) -> None:
    with ADB_LOCK:
        shell(f"input tap {int(x)} {int(y)}")


def swipe(x1: int, y1: int, x2: int, y2: int, duration_ms: int) -> None:
    duration = max(50, min(int(duration_ms), 3000))
    with ADB_LOCK:
        shell(f"input swipe {int(x1)} {int(y1)} {int(x2)} {int(y2)} {duration}")


def type_text(text: str) -> None:
    if not isinstance(text, str) or not text or len(text) > 2000:
        raise DeviceError("text must have 1..2000 characters")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in text):
        raise DeviceError("control characters are not accepted")
    # `input text` uses %s for spaces; single-quote for the remote shell.
    encoded = text.replace(" ", "%s")
    with ADB_LOCK:
        shell(f"input text {shlex.quote(encoded)}")


def key(name: str) -> None:
    code = KEYS.get(name.lower().strip()) if isinstance(name, str) else None
    if not code:
        raise DeviceError("unsupported key")
    with ADB_LOCK:
        shell(f"input keyevent {code}")


def screenshot() -> bytes:
    with ADB_LOCK:
        data = adb(["exec-out", "screencap", "-p"], binary=True, timeout=25)
    if not isinstance(data, bytes) or not data.startswith(b"\x89PNG"):
        raise DeviceError("device did not return a PNG")
    return data


def ui_hierarchy() -> str:
    with ADB_LOCK:
        shell("uiautomator dump /data/local/tmp/paapeshopper-window.xml", timeout=20)
        xml = adb(["exec-out", "cat", "/data/local/tmp/paapeshopper-window.xml"], timeout=20)
    text = xml if isinstance(xml, str) else xml.decode("utf-8", "replace")
    if "<hierarchy" not in text:
        raise DeviceError("device did not return a UI hierarchy")
    return text


class Handler(BaseHTTPRequestHandler):
    server_version = "PaapeShopperDeviceHost/1"

    def log_message(self, fmt: str, *args) -> None:
        print("device-host", fmt % args, flush=True)

    def _authorized(self) -> bool:
        header = self.headers.get("Authorization", "")
        expected = f"Bearer {TOKEN}"
        return bool(TOKEN) and hmac.compare_digest(header, expected)

    def _send(self, code: int, body, ctype: str = "application/json") -> None:
        data = body if isinstance(body, bytes) else (
            body.encode("utf-8") if isinstance(body, str) else json.dumps(body).encode("utf-8")
        )
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(data)
        except BrokenPipeError:
            pass

    def _body(self) -> dict:
        length = int(self.headers.get("Content-Length") or 0)
        if length <= 0 or length > 100_000:
            return {}
        try:
            value = json.loads(self.rfile.read(length).decode("utf-8"))
        except Exception:
            return {}
        return value if isinstance(value, dict) else {}

    def _guard(self) -> bool:
        if self._authorized():
            return True
        self._send(401, {"error": "unauthorized"})
        return False

    def do_GET(self) -> None:
        if not self._guard():
            return
        path = urlparse(self.path).path
        try:
            if path == "/health":
                return self._send(200, device_state())
            if SEARCH_ONLY:
                return self._send(404, {"error": "not found"})
            if path == "/screenshot":
                return self._send(200, screenshot(), "image/png")
            if path == "/ui":
                return self._send(200, {"xml": ui_hierarchy()})
            return self._send(404, {"error": "not found"})
        except DeviceError as exc:
            return self._send(503, {"error": str(exc)})

    def do_POST(self) -> None:
        if not self._guard():
            return
        path = urlparse(self.path).path
        body = self._body()
        try:
            if path == "/marketplace/search":
                if body.get("source") != "mercado-livre":
                    return self._send(400, {"error": "unsupported_source"})
                import mercado_livre
                return self._send(200, mercado_livre.search(body.get("query")))
            if SEARCH_ONLY:
                return self._send(404, {"error": "not found"})
            if path == "/launch":
                if isinstance(body.get("url"), str):
                    launch_url(body["url"])
                elif isinstance(body.get("package"), str):
                    launch_package(body["package"])
                else:
                    return self._send(400, {"error": "package or url required"})
                return self._send(200, {"ok": True})
            if path == "/tap":
                tap(body.get("x"), body.get("y"))
                return self._send(200, {"ok": True})
            if path == "/swipe":
                swipe(body.get("x1"), body.get("y1"), body.get("x2"), body.get("y2"), body.get("duration_ms", 300))
                return self._send(200, {"ok": True})
            if path == "/text":
                type_text(body.get("text"))
                return self._send(200, {"ok": True})
            if path == "/key":
                key(body.get("key"))
                return self._send(200, {"ok": True})
            return self._send(404, {"error": "not found"})
        except (DeviceError, TypeError, ValueError) as exc:
            return self._send(400, {"error": str(exc)})


def main() -> None:
    if not TOKEN:
        raise SystemExit("DEVICE_HOST_TOKEN is required")
    server = ThreadingHTTPServer((BIND, PORT), Handler)
    print(f"device host listening on {BIND}:{PORT}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
