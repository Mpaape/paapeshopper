"""Supervised browser worker for PaapeShopper account sessions.

Internal-only HTTP service. It never logs storage_state, cookies or page text.
A person views screenshots and drives clicks/typing through the authenticated
PaapeShopper portal; login and challenges are always solved by that person.
"""
import json
import secrets
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

from playwright.sync_api import sync_playwright

SESSIONS = {}
PLAYWRIGHT = None
BROWSER = None
# Playwright's sync API is not thread-safe. The server is threaded so /health
# answers while one browser action is in flight; browser work still runs one
# request at a time.
BROWSER_LOCK = threading.Lock()
SOURCE_START = {
    "mercado-livre": "https://www.mercadolivre.com.br/",
}
ALLOWED_HOSTS = ("mercadolivre.com.br", "mercadolivre.com", "mercadolibre.com")


def host_allowed(url):
    try:
        parsed = urlparse(url)
        host = (parsed.hostname or "").lower()
        return parsed.scheme in ("http", "https") and any(
            host == h or host.endswith("." + h) for h in ALLOWED_HOSTS
        )
    except Exception:
        return False


def state(page):
    return {"url": page.url, "title": page.title()[:200]}


def new_context(storage_state=None):
    kwargs = {
        "viewport": {"width": 390, "height": 780},
        "locale": "pt-BR",
        "timezone_id": "America/Sao_Paulo",
        "user_agent": "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
        "is_mobile": True,
        "has_touch": True,
        "extra_http_headers": {"Accept-Language": "pt-BR,pt;q=0.9,en;q=0.8"},
    }
    if storage_state is not None:
        kwargs["storage_state"] = storage_state
    return BROWSER.new_context(**kwargs)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        print("browser", fmt % args, flush=True)

    def _json(self):
        length = int(self.headers.get("Content-Length") or 0)
        if length <= 0 or length > 2_000_000:
            return {}
        try:
            return json.loads(self.rfile.read(length).decode("utf-8"))
        except Exception:
            return {}

    def _send(self, code, body, ctype="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        parts = urlparse(self.path).path.strip("/").split("/")
        if len(parts) == 3 and parts[0] == "sessions" and parts[2] == "screenshot":
            session = SESSIONS.get(parts[1])
            if not session:
                return self._send(404, {"error": "session not found"})
            try:
                with BROWSER_LOCK:
                    png = session["page"].screenshot(type="png")
                return self._send(200, png, "image/png")
            except Exception:
                return self._send(500, {"error": "screenshot failed"})
        if self.path == "/health":
            return self._send(200, {"status": "ok"})
        return self._send(404, {"error": "not found"})

    def do_POST(self):
        parts = urlparse(self.path).path.strip("/").split("/")
        body = self._json()
        with BROWSER_LOCK:
            return self._handle_post(parts, body)

    def _handle_post(self, parts, body):
        try:
            if parts == ["sessions"]:
                source = str(body.get("source_id", ""))
                start = SOURCE_START.get(source)
                if not start:
                    return self._send(400, {"error": "no supervised login for this source"})
                context = new_context()
                page = context.new_page()
                page.goto(start, wait_until="commit", timeout=30000)
                page.wait_for_timeout(2000)
                sid = secrets.token_urlsafe(24)
                SESSIONS[sid] = {"context": context, "page": page, "source_id": source}
                return self._send(200, {"session_id": sid, **state(page)})
            if len(parts) == 3 and parts[0] == "sessions":
                sid, action = parts[1], parts[2]
                session = SESSIONS.get(sid)
                if not session:
                    return self._send(404, {"error": "session not found"})
                page = session["page"]
                if action == "click":
                    page.mouse.click(float(body.get("x", 0)), float(body.get("y", 0)))
                    page.wait_for_timeout(900)
                    return self._send(200, state(page))
                if action == "type":
                    page.keyboard.type(str(body.get("text", "")), delay=15)
                    page.wait_for_timeout(200)
                    return self._send(200, state(page))
                if action == "key":
                    key = str(body.get("key", "Enter"))
                    if key not in ("Enter", "Tab", "Backspace", "Escape"):
                        return self._send(400, {"error": "key not allowed"})
                    page.keyboard.press(key)
                    page.wait_for_timeout(800)
                    return self._send(200, state(page))
                if action == "navigate":
                    url = str(body.get("url", ""))
                    if url.startswith("/"):
                        url = urlparse(page.url).scheme + "://" + urlparse(page.url).netloc + url
                    if not host_allowed(url):
                        return self._send(400, {"error": "url outside the marketplace"})
                    page.goto(url, wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(1000)
                    return self._send(200, state(page))
                if action == "finish":
                    storage = session["context"].storage_state()
                    result = {"storage_state": storage, **state(page)}
                    try:
                        session["context"].close()
                    except Exception:
                        pass
                    SESSIONS.pop(sid, None)
                    return self._send(200, result)
                if action == "cancel":
                    try:
                        session["context"].close()
                    except Exception:
                        pass
                    SESSIONS.pop(sid, None)
                    return self._send(200, {"cancelled": True})
                return self._send(404, {"error": "unknown action"})
            if parts == ["read"]:
                storage = body.get("storage_state")
                url = str(body.get("url", ""))
                if not isinstance(storage, dict) or not host_allowed(url):
                    return self._send(400, {"error": "invalid read request"})
                context = new_context(storage)
                page = context.new_page()
                try:
                    page.goto(url, wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(2500)
                    final_url = page.url
                    title = page.title()[:250]
                    try:
                        has_password = page.locator("input[type=password]").count() > 0
                    except Exception:
                        has_password = False
                    lowered = (final_url + " " + title).lower()
                    needs_login = has_password or "/login" in lowered or "lgz/msl/login" in lowered
                    text = page.locator("body").inner_text(timeout=8000)[:4000]
                    return self._send(200, {
                        "needs_login": needs_login,
                        "url": final_url,
                        "title": title,
                        "text": text,
                    })
                finally:
                    try:
                        context.close()
                    except Exception:
                        pass
            return self._send(404, {"error": "not found"})
        except Exception as exc:
            return self._send(500, {"error": type(exc).__name__})


def main():
    global PLAYWRIGHT, BROWSER
    PLAYWRIGHT = sync_playwright().start()
    BROWSER = PLAYWRIGHT.chromium.launch(
        headless=True,
        args=["--no-sandbox", "--disable-dev-shm-usage", "--disable-gpu", "--disable-blink-features=AutomationControlled"],
    )
    server = ThreadingHTTPServer(("0.0.0.0", 3000), Handler)
    print("browser worker listening on 3000", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
