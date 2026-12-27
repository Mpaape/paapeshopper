# ADR 0007 — Sources update independently of the engine through a verified catalog

- Status: accepted
- Date: 2026-12-27
- Issue: Mpaape/paapeos#151 (third complement)

## Context

Fixing one broken selector must not require publishing a new version of
PaapeShopper. The catalog of sources, their manifests, fixtures and
changelogs must be distributable, verifiable and reversible per source. The
third complement of the issue makes independent distribution of declarative
extensions a P0 requirement, while executable third-party runtime code stays
behind a separate ADR and security gates.

## Decision

1. **Engine and extensions have separate versions.** The engine is the
   `paapeshopperd` binary (SemVer). Each source is a declarative package with
   its own SemVer, minimum engine compatibility, permission fingerprint,
   fixtures and changelog.
2. **Signed catalog index.** A JSON index (`schema_version`, `catalog_id`,
   `revision`, `generated_at`, `plugins[]` with `id`, `version`,
   `engine_compatibility`, `plugin_api_version`, `channel`, `artifact_url`,
   `sha256`, `size_bytes`, `permission_fingerprint`, `changelog`, `status`)
   is fetched over HTTPS with ETag/`If-Modified-Since` and backoff. The index
   is signed with Ed25519; artifacts are fetched into staging, size-limited,
   checked for SHA-256, signature, schema, engine compatibility, path safety
   and permission diff before activation. A hash without a signature is not
   authenticity.
3. **Atomic activation.** Activation switches the active version pointer in
   the store; running jobs finish on the version they started with; new jobs
   use the new version. A crash before or after the switch leaves either the
   old or the new consistent version. User data (favorites, watches,
   history, listing ids) is independent of the package version. Rollback
   returns to the last intact, compatible, non-revoked version.
4. **P0 delivery.** Sources shipped in this repository are validated at
   startup and by `paapeshopperd source check`; each manifest carries its own
   SemVer version and `extractor_version` (`id@version`) in provenance. No
   executable third-party runtime is loaded; manifests are data only. The
   signed index client, Ed25519 verification, staged activation and rollback
   pipeline are **specified by this ADR as the next increment and are not yet
   implemented** (no catalog module, no fixture-catalog tests). They are
   tracked as open in `docs/plan.md`; this ADR does not claim them as shipped.
5. **Channels and pins.** Stable and experimental channels, per-source
   version pin, manual or automatic check every 6 h with jitter, and
   opt-in auto-update per source. Any new domain, capability or permission
   requires explicit approval even with auto-update enabled. Network or
   catalog failure never means withdrawal; withdrawal is only an explicit
   signed state.

## Consequences

- The update pipeline, rollback and crash recovery are covered by tests with
  synthetic packages (`AC` items of the third complement) and require no
  network.
- A remote catalog rollout and executable extension runtime remain explicit
  later steps with their own ADRs, not hidden scope in P0.
