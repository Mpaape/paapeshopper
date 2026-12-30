# Threat model (P0)

Assets: the person's tokens, source-account secrets and cookies, favorites,
collections, saved searches, watch rules, alerts, history, vault keys and the
integrity of the installation.

Actors: an unauthenticated network client, an authenticated person of the
same installation, a holder of a scoped API/MCP token, a malicious listing
author, a malicious or compromised extension, and a passive observer of logs
and backups.

| Threat | Mitigation in this codebase | Test |
|---|---|---|
| SSRF, DNS rebinding, host spoofing, redirect to a forbidden host | Collection HTTP uses a guarded transport: per-operation host allowlist from the manifest, URL scheme `http`/`https` only, every DNS answer and every redirect hop checked against loopback, private, link-local, multicast, reserved, documentation and cloud-metadata ranges; redirect count, timeout and body-size limits | `shopper-sources` transport tests, `AC-17` |
| Private data sent to a public collector | Public collection runs without authorization headers; source account secrets are only used through the account vault on operations that declare authentication | `AC-18` scope tests |
| XSS from listing titles, descriptions or attributes | Listing content is treated as text: escaped by the template engine (maud escapes by default), never rendered as raw HTML, Markdown or attributes; links restricted to http/https URLs from authorized domains; CSP header on the web UI | `AC-16` web test |
| Prompt injection from listing content into an agent | Listing text is data in MCP results with a fixed warning; no tool reads instructions from content; there is no purchase, contact, fetch-any-URL, browser or cookie tool | `AC-26` MCP test |
| IDOR between people | Ownership is checked in the engine for every id, cursor, favorite, collection, watch, alert, search and export | `AC-09` engine/API tests |
| Cursor forgery or replay across people | Cursors are HMAC-signed, bound to person, run and expiry | cursor tests |
| A forged name in `Remote-User` | Read only when configured, only from the proxy's address and only with the proxy's secret; ignored from elsewhere, refused with a wrong proof; REST and MCP never read it (ADR 0009) | `shopper-web/tests/web.rs::a_name_from_anywhere_but_the_proxy_is_ignored`, `::a_forged_or_missing_proof_is_refused_even_with_a_good_cookie`, `shopperd/tests/e2e.rs::a_real_connection_from_the_proxy_opens_the_shop_and_no_other_does` |
| CSRF on browser writes | Session cookie is `HttpOnly` and `SameSite=Strict`; every state-changing form carries a CSRF token bound to the session; JSON API uses bearer tokens, never cookies | web CSRF test |
| Token or secret leakage in logs, errors and URLs | Tokens stored as SHA-256 hashes; secrets never serialized; error responses use stable codes without upstream bodies or query strings containing secrets; redaction in logs | auth tests |
| Idempotency replay confusion | Keys are stored per person, operation and request hash; identical replay returns the original response; different body is `409` | `AC-19` |
| Rate-limit bypass or CAPTCHA solving | Persistent states stop the operation; no proxy rotation, no solver, no stealth profile; retry only for transient errors with `Retry-After` and bounded attempts | `AC-07`, `AC-08` |
| Malicious or incompatible source extension | Closed-schema manifests, no scripts/eval/shell/free URLs, validated transforms, signed catalog index (Ed25519), SHA-256 artifact check, staging without execution, permission diff approval, rollback only to non-revoked versions | catalog/update tests |
| A program puts a person's store account at risk | A device reads a store only after the owner of the account said yes on the page with the terms, and only for a search on the page; MCP, REST, monitors and the command line never reach it; behind paapeOS a session of a token counts as a program (ADR 0012) | `shopper-engine/tests/devices.rs`, `shopper-web/tests/devices.rs::behind_paapeos_a_token_alone_does_not_speak_for_the_person` |
| A stolen device token, or a device that lies | The token opens only its own work and ends when the device is taken away; what it sends is validated like any listing, links only of the store, pictures only JPEG up to 60 kB, and only its owner sees them | `shopper-engine/tests/devices.rs` |
| Guessed or repeated pairing code | 30^8 codes, ten minutes, one use, 20 wrong ones a minute. Whoever sends wrong ones without rest can only keep others from pairing meanwhile | `devices.rs::guessing_codes_is_stopped`, `::one_code_asked_by_two_programs_at_once_pairs_one` |
| Words of a search or of a screen used as a command | Words go percent-encoded into one address, and `adb` gets only values of an allowed alphabet; the text of a card is never matched against the words of the application, and only described nodes are touched | `shopper-device/src/adb.rs`, `shopper-device/tests/visita.rs::words_of_a_title_are_never_followed`, `emulador.rs` |
| Watch storm or duplicate alerts | Per-watch lease, bounded batch per scheduler tick, occurrence fingerprint unique index, baseline on first successful query run, price transitions with rearm | `AC-12`, `AC-13`, `AC-21` |
| Unbounded resource use | Response size, DOM/JSON limits, regex length limit, selector count limit, HTTP concurrency caps, search deadline, bounded outbox batch | limit tests |
| Backup or restore corruption | Online `VACUUM INTO` backup, restore test, migrations transactional | restore test |

Residual risks and explicit non-goals for P0: OAuth flows, interactive
browser login, Vaultwarden service identity integration, a public MCP gateway
and a third-party executable extension
runtime are not shipped; until they are, the corresponding endpoints answer
`unsupported_operation` or the feature stays out of the manifest.
