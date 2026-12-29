# Device host: Android bridge for account-only sources

Some marketplaces do not expose an official API for a personal buyer account
(OLX, Facebook Marketplace) or restrict it behind a partner program. The
supported way to reach those sources without storing passwords or bypassing
anti-bot is a **dedicated Android device**: a physical phone or an Android VM
that runs the official app, keeps the person's session on the device, and lets
PaapeShopper ask for normalized results through a small host-side bridge.

This directory contains the first piece: `device_host.py`, an HTTP daemon that
runs on the machine with ADB access to the device (USB or `adb connect`).
Marketplace credentials never leave the device; the bridge only reads the UI
hierarchy/screenshot and sends taps, typing and key events.

## API

Every request requires `Authorization: Bearer $DEVICE_HOST_TOKEN`.

| Method | Path | Body / result |
|---|---|---|
| GET | `/health` | `{"status":"ok","model":...,"android":...}` (503 while booting/offline) |
| GET | `/screenshot` | PNG of the current device screen |
| GET | `/ui` | `{"xml":"<hierarchy ...>"}` from `uiautomator dump` |
| POST | `/launch` | `{"package":"com.android.chrome"}` or `{"url":"https://..."}` |
| POST | `/tap` | `{"x":540,"y":1600}` |
| POST | `/swipe` | `{"x1":540,"y1":1800,"x2":540,"y2":600,"duration_ms":300}` |
| POST | `/text` | `{"text":"..."}` (Android `input text`; ASCII, spaces become `%s`) |
| POST | `/key` | one of `enter`, `tab`, `backspace`, `back`, `home`, `recents`, `escape`, `search` |

## Run

Requirements: Python 3.11+, `adb` on `PATH` (or `ADB_BIN`), one authorised
Android device (physical or emulator/VM).

```sh
export DEVICE_HOST_TOKEN="$(openssl rand -hex 32)"   # share only with the broker
export ANDROID_SERIAL="emulator-5554"                # optional with one device
export DEVICE_HOST_BIND=127.0.0.1                    # put behind a private tunnel/reverse proxy
python3 device_host.py
```

Smoke test:

```sh
curl -H "Authorization: Bearer $DEVICE_HOST_TOKEN" http://127.0.0.1:8790/health
curl -H "Authorization: Bearer $DEVICE_HOST_TOKEN" http://127.0.0.1:8790/ui
```

The token is a host-to-broker secret, not a marketplace credential. Bind the
daemon to a private interface (LAN/Tailscale) or behind an authenticated
reverse proxy; never expose it to the public Internet.

## Hosting models

- **Physical phone (recommended for Facebook/Mercado Livre app):** real
  hardware passes Play Integrity/SafetyNet checks that emulators fail. Enable
  wireless debugging or plug it into a small Linux host; log in to the app
  directly on the device once; keep the device charging with a charge limiter.
- **Android VM (recommended for OLX/WebView/micro-clients and experiments):**
  KVM/QEMU, Redroid, Waydroid or Android-x86 on a dedicated host. Snapshots and
  backups are easy, but Play Integrity may fail and some apps detect emulators.
  Clone snapshots *before* login so every profile has a unique Android ID.
- **Emulator on a workstation (PoC only):** the Android SDK AVD with Google
  APIs is enough to exercise `/health`, `/ui`, `/screenshot` and `/launch`.
  It is not a 24/7 host.

A single Android device can hold multiple isolated Android users/profiles, but
each person must have their own profile and app login. Never share one logged-in
marketplace account between people.

## Mercado Livre search

Use a dedicated, signed-in Android profile. Set `ANDROID_SERIAL` explicitly and
`DEVICE_HOST_SEARCH_ONLY=1` to expose only health and the authenticated
`POST /marketplace/search` route. Its JSON body is
`{"source":"mercado-livre","query":"SSD 2 TB"}`. The bridge returns the first
visible product, the share URL and its selected price in BRL cents when known.
It uses the device clipboard, replacing its previous contents. It supports
short ASCII queries and the Brazilian Portuguese interface.

For the daemon, supply `SHOPPER_DEVICE_PERSON` (the exact paapeOS person ID),
`SHOPPER_DEVICE_URL` (HTTPS or loopback HTTP) and `SHOPPER_DEVICE_TOKEN`
(the same secret as `DEVICE_HOST_TOKEN`, at least 32 characters). The feature
is opt-in. An explicit source disable still takes priority. Other users
cannot submit searches through the assigned profile. The Android workflow
can take up to 90 seconds. Reopen Explorar to see the result.

## Remaining work

The multi-device workflow still
needs the broker described in `docs/adr/0008-hosted-device-bridge.md`:
- register/pair hosts and allocate a profile per `person + source`;
- call the bridge, run the source workflow (search/open item/read account),
  normalize results and expose them as a PaapeShopper source;
- stream a screen session for the person to solve a login/challenge via a
  paapeOS ticket, then keep the session on the device.

The existing Mercado Livre supervised browser worker remains the interim
fallback until OAuth (official API) or the hosted device broker replaces it.
