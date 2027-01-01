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
| Prompt injection from listing or question content into an agent | Listing, question and answer text is data in MCP results with a fixed warning and `third_party_text`; no tool reads instructions from content, and none buys, pays, confirms, contacts, fetches any URL, drives a browser or reads a cookie. The worst a text gets is one request inside the limits, which waits for the person. Contacts in it are covered and the asker is never returned (ADR 0013) | `AC-26`, `mcp.rs::an_agent_that_obeys_the_text_of_an_offer_only_leaves_a_request_waiting`, `mcp.rs::listing_questions_are_paginated_third_party_data_and_never_orders` |
| Orders in letters nobody sees, or marks that turn a line of the page | They are left out when a listing is read, when an agent gets it and when the page of a request quotes it; names and titles are compared without them | `shopper-domain::normalize::tests::what_nobody_sees_does_not_stay_in_a_text_nor_makes_another_name`, `shopper-web/tests/requests.rs::the_words_of_a_seller_stay_inside_their_quotes` |
| An agent hides its traces or undoes what is not its own | It erases neither the history nor the searches of the person, and takes back only its own requests. What it opened, by MCP or REST, is beside what it asks for | `api.rs::an_agent_erases_no_history_and_what_it_opened_here_is_shown_beside_its_request`, `requests.rs::an_agent_ends_only_what_it_asked_for` |
| An agent confirms its own request | Confirming exists only on a page, for a person paapeOS vouched for in that request. The token of an agent opens no page; a session opened with any token sees no request, limit or agent, and signs in to no store; REST, MCP and the app protocol have no route for it | `shopper-web/tests/requests.rs::no_token_and_no_other_person_sees_or_answers`, `web.rs::the_token_of_an_agent_opens_no_page`, `api.rs::an_agent_reads_no_contact_and_finds_no_way_to_confirm` |
| The same purchase asked twice, by two calls at once, another key or another agent | A request has an identity (person, kind, store, listing, variant) and a unique index; it holds for seven days after the yes, and until the person says whether they paid | `shopper-engine/tests/requests.rs::twenty_equal_calls_at_once_are_one_request_from_any_agent` |
| An agent floods the person by undoing and asking again | Each agent has a ceiling of five requests in a local day; the same question on a listing is refused after three tries; a repeated notice uses the first request as its key | `requests.rs::a_question_is_by_hand_with_its_own_limits_and_a_daily_cap_per_agent`, `::asking_the_same_thing_again_does_not_notify_twice` |
| The price changes between the request and the yes | It is read when the request is made, when its page opens and at the yes; the form carries the digest of what was shown. A higher total, another title, seller or condition makes the earlier yes worthless. A store that cannot be read again: the page says from when the price is | `requests.rs::a_price_that_rose_takes_the_yes_back`, `::another_title_at_the_same_price_takes_the_yes_back`, `::an_offer_that_became_a_bid_is_not_said_to_have_its_price_checked`, `shopper-web/tests/requests.rs::a_form_from_before_the_price_rose_is_refused_and_the_page_shows_the_difference` |
| An open session in other hands | Wider limits, the token of an agent and going on after "Parar tudo" ask for a code (Argon2id, five wrong ones close it for an hour); wider limits hold after one hour and send a notice. Stopping asks for nothing. The payment is in the store | `requests.rs::five_wrong_codes_close_it_for_an_hour` |
| A seller asked to be erased comes back | What was asked is remembered beside the database as a digest; it is applied again every quarter of an hour, also over a restored copy | `requests.rs::who_asked_to_be_erased_stays_erased_after_an_old_copy_is_restored` |
| IDOR between people | Ownership is checked in the engine for every id, cursor, favorite, collection, watch, alert, search and export | `AC-09` engine/API tests |
| Cursor forgery or replay across people | Cursors are HMAC-signed, bound to person, run and expiry | cursor tests |
| A forged name in `Remote-User` | Read only when configured, only from the proxy's address and only with the proxy's secret; ignored from elsewhere, refused with a wrong proof; REST and MCP never read it (ADR 0009) | `shopper-web/tests/web.rs::a_name_from_anywhere_but_the_proxy_is_ignored`, `::a_forged_or_missing_proof_is_refused_even_with_a_good_cookie`, `shopperd/tests/e2e.rs::a_real_connection_from_the_proxy_opens_the_shop_and_no_other_does` |
| CSRF on browser writes | Session cookie is `HttpOnly` and `SameSite=Strict`; every state-changing form carries a CSRF token bound to the session; JSON API uses bearer tokens, never cookies | web CSRF test |
| Token or secret leakage in logs, errors and URLs | Tokens stored as SHA-256 hashes; secrets never serialized; error responses use stable codes without upstream bodies or query strings containing secrets; redaction in logs | auth tests |
| Idempotency replay confusion | Keys are stored per person, operation and request hash; identical replay returns the original response; different body is `409`; the key is written before the operation, so equal calls at once run once and a call cut in the middle is not repeated | `AC-19`, `engine.rs::equal_calls_at_the_same_moment_run_once`, `::a_call_cut_in_the_middle_is_not_run_again_and_one_that_failed_is` |
| Rate-limit bypass or CAPTCHA solving | Persistent states stop the operation; no proxy rotation, no solver, no stealth profile; retry only for transient errors with `Retry-After` and bounded attempts | `AC-07`, `AC-08` |
| Malicious or incompatible source extension | Closed-schema manifests, no scripts/eval/shell/free URLs, validated transforms, signed catalog index (Ed25519), SHA-256 artifact check, staging without execution, permission diff approval, rollback only to non-revoked versions | catalog/update tests |
| A program puts a person's store account at risk | A device reads a store only after the owner of the account said yes on the page with the terms, and only for a search on the page; MCP, REST, monitors and the command line never reach it; behind paapeOS a session of a token counts as a program (ADR 0012) | `shopper-engine/tests/devices.rs`, `shopper-web/tests/devices.rs::behind_paapeos_a_token_alone_does_not_speak_for_the_person` |
| A stolen device token, or a device that lies | The token opens only its own work and ends when the device is taken away; what it sends is validated like any listing, links only of the store, pictures only JPEG up to 60 kB, and only its owner sees them | `shopper-engine/tests/devices.rs` |
| Guessed or repeated pairing code | 30^8 codes, ten minutes, one use, 20 wrong ones a minute. Whoever sends wrong ones without rest can only keep others from pairing meanwhile | `devices.rs::guessing_codes_is_stopped`, `::one_code_asked_by_two_programs_at_once_pairs_one` |
| Words of a search or of a screen used as a command | Words go percent-encoded into one address, and `adb` gets only values of an allowed alphabet; the text of a card is never matched against the words of the application, and only described nodes are touched | `shopper-device/src/adb.rs`, `shopper-device/tests/visita.rs::words_of_a_title_are_never_followed`, `emulador.rs` |
| Watch storm or duplicate alerts | Per-watch lease, bounded batch per scheduler tick, occurrence fingerprint unique index, baseline on first successful query run, price transitions with rearm | `AC-12`, `AC-13`, `AC-21` |
| Unbounded resource use | Response size, DOM/JSON limits, regex length limit, selector count limit, HTTP concurrency caps, search deadline, bounded outbox batch | limit tests |
| Backup or restore corruption | Online `VACUUM INTO` backup, restore test, migrations transactional | restore test |

Residual risks of the requests of agents: a program that controls the open
browser of the person can press the button; the person can confirm without
reading, or pay twice in the store; an agent has other tools this server does
not see; a personal token given to an agent before still opens the other
pages. The page Agentes lists the personal tokens and says so.

Residual risks and explicit non-goals for P0: OAuth flows, interactive
browser login, Vaultwarden service identity integration, a public MCP gateway
and a third-party executable extension
runtime are not shipped; until they are, the corresponding endpoints answer
`unsupported_operation` or the feature stays out of the manifest.
