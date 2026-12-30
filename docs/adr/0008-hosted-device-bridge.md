# ADR 0008: Hosted device bridge for account-only marketplaces

- Status: accepted for phase 1; its bridge was replaced by ADR 0012, and point 2 (sessions stay on the device) and point 4 (a person solves sign-in and challenges) stand
- Date: 2026-12-28

## Context

PaapeShopper covers public catalogues with manifest sources and API-key
accounts. Some marketplaces do not offer an official API for a personal buyer
account (OLX, Facebook Marketplace) or gate it behind a partner programme, and
some account data is only visible inside the official app. The previous
Mercado Livre path used a remote Playwright browser with screenshots and
coordinate clicks; it was fragile, short-lived and rejected by the owner.

The owner has spare Android phones and can also run Android VMs. The goal is a
hosted device that PaapeShopper can use on behalf of the paapeOS server, so
other household members do not need a secondary phone, while sessions remain
long-lived like in the official apps.

## Decision

1. **A hosted Android device is a first-class source host.** It may be a
   physical phone (USB or wireless ADB) or an Android VM/emulator on a host
   machine. The host runs `deploy/device-host/device_host.py`, an authenticated
   ADB bridge exposing only `/health`, `/screenshot`, `/ui`, `/launch`, `/tap`,
   `/swipe`, `/text` and `/key`.
2. **Sessions stay on the device.** PaapeShopper never receives the marketplace
   app's cookies, refresh tokens or passwords. The agent reads the UI hierarchy
   and screenshot and sends user-like input; the official app stores its own
   session on the device.
3. **One profile per person and source.** A physical device can host several
   isolated Android users/profiles, or a fleet of phones/VMs can be used. No
   two people share a logged-in app session. Revoking a connection clears or
   resets that profile's app data.
4. **Login and challenges are solved by the person on the device.** The broker
   may open a short-lived screen session (scrcpy/WebRTC) gated by a paapeOS
   one-time ticket. After login, the app session normally persists for months;
   CAPTCHA/2FA/anti-bot are never bypassed.
5. **The server-side broker allocates hosts and normalizes results.** It
   matches a `person + source` request to a free profile, runs the source
   workflow, records provenance (`via device`, timestamp), applies rate limits
   and degrades honestly when the device is offline or the app blocks access.
6. **Mercado Livre uses official OAuth first.** Its app on a hosted device is
   only a fallback if the official API does not expose the needed data after
   app approval. OLX/Facebook use the device bridge because they have no
   official personal-account API.

## Security and privacy

- Bridge token is a host-to-broker secret, bound to private LAN/Tailscale or
  an authenticated reverse proxy; never exposed publicly.
- Per-person Android profiles; no shared marketplace account.
- No secret or screen content in logs; screenshot/UI only on demand.
- Device host has no shell endpoint and validates packages, URLs and key names.
- Automation of official apps can still violate marketplace terms and risk the
  account; that risk is accepted only for the owner's own accounts and is
  never delegated to third parties.

## Phase 1 (this change)

- `deploy/device-host/device_host.py` + README, exercised on the Android SDK
  emulator in a workstation: `/health`, `/launch`, `/screenshot`, `/ui`, `/key`
  work against Android 16 (x86_64).

## Phase 2 (next)

- Rust broker (`device_hosts`, per-person profile allocation in SQLite,
  pairing token, task queue, audit events).
- PaapeShopper source adapter and portal screen for device status and on-demand
  login session.
- OLX workflow first, then Facebook Marketplace; Mercado Livre OAuth app
  registration and live API validation in parallel.

## Consequences

- The interim supervised browser worker remains for Mercado Livre only until
  OAuth is live; it is not extended to other marketplaces.
- Hosting a shared device requires Android profile isolation and storage
  accounting; VMs that fail Play Integrity are limited to sources that do not
  require device attestation.
