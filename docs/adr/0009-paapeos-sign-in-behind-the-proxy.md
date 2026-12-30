# ADR 0009 — The storefront opens with the sign-in of paapeOS

- Status: accepted
- Date: 2026-12-30
- Amends: ADR 0004, point 6 (the web interface has a second way in)
- Relates to: Mpaape/paapeos ADR 85 (forward authentication)

## Context

A person signed in to paapeOS met a second sign-in here, with a token typed by
hand. paapeOS already answers a reverse proxy that asks whether a request may
pass, and with `identity_headers` tells the application a name: `Remote-User`,
`Remote-Name`, `Remote-Groups`.

Those headers are plain text. paapeOS signs nothing in them, and says so: an
application may believe them only when nothing but the proxy reaches it. In a
cluster the proxy's address changes, so what can be configured is often the
whole pod network, where any other program could claim to be anybody.

## Decision

1. **Off by default.** Without configuration no identity header is read, and
   the personal token stays the only sign-in. It keeps working beside this one.
2. **Two conditions, both required.** The connection comes from an address in
   `SHOPPER_TRUSTED_PROXIES`, and the request carries
   `X-Shopper-Proxy-Proof` with the secret of `SHOPPER_PROXY_SECRET`, which the
   proxy adds to what it lets through. One set without the other stops the
   daemon at start. A network of every address and a secret under 32 characters
   are refused.
3. **What each failure means.** From any other address the headers are ignored:
   the visitor is whoever their own cookie says, or nobody. From the proxy's
   address, a name with a missing, wrong or repeated proof is answered `403`,
   even with a good cookie: something is misconfigured or somebody is trying.
4. **Only the web interface reads names.** REST and MCP keep asking for their
   bearer token, and the paapeOS app protocol for its install secret.
5. **Each person is their own profile.** `Remote-User` is the name a person
   signs in with; the app protocol names the same person by an opaque key,
   under which this app already keeps their data. An authenticated call of the
   app protocol that carries both joins them (`paapeos_people`). Until it
   comes, the name has a profile of its own, hashed so that it is never the
   profile of a local token of the same name; what was kept there moves on the
   first join. Accounts at stores do not move, because their secrets are
   sealed for the profile that made them: they are connected again.
6. **The role decides the stores.** `operator` in `Remote-Groups` may turn
   stores on and off; every other role has the personal scopes.
7. **Forms are signed per person**, with a key derived from the proxy secret
   and the name. No session is kept here.
8. **Signing out is paapeOS's.** The next request would open again, so the
   button says where to sign out (`SHOPPER_PAAPEOS_URL`) and drops the own
   cookies. When paapeOS ends the session the proxy sends no request here.

## Consequences

- One sign-in, and one button that closes the shop with the rest.
- The secret is known to the proxy and to this app. Whoever reads the proxy's
  configuration can be anybody here, as they already could by changing it.
- A name given to another person in paapeOS reaches the profile of the first
  until the new person opens the app inside paapeOS once, which joins the name
  to their new key. An operator who gives a program's credential the exact name
  of a person joins that name to the credential's owner.

## Alternatives

- **The address alone**, as most applications do. Rejected: in a cluster it
  means every pod.
- **A ticket from the app protocol to the browser.** It would need no proxy,
  but a link with somebody else's ticket would open somebody else's profile.
- **OpenID Connect.** paapeOS is not a provider (its ADR 17).
