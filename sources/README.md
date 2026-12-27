# Reviewed source manifests

This directory holds **reviewed, real-origin manifests** shipped with a
release. It is intentionally empty of real origins in this build: no origin
has completed the authorization and certification gates of
`docs/certification-matrix.md`, and listing a name here without evidence would
claim coverage that does not exist.

The synthetic origins used by tests and local exploration live in
`../fixtures/sources/` (`loja-exemplo`, `classificados-exemplo`,
`fonte-expirada`) on `example.invalid`; they are always loaded with
`--fixtures` and marked as fixtures.

See `docs/source-manifest.md` for the manifest contract and the steps to add a
reviewed source, and `docs/certification-matrix.md` for the evidence each
origin needs before it can be marked certified for `search`, `get_listing` or
watch operations.
