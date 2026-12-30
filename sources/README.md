# Reviewed source manifests

One small manifest for each real store shipped with a release. Most of them
name a **platform** (`platform: { kind: vtex_catalog }`), whose operations are
written once in `crates/shopper-extract/platforms/`; the rest describe their own
page.

- `enabled: true` is on from the start. `enabled: false` with an access basis
  that permits collection comes turned off, says why in a comment and in the
  catalogue, and a person may turn it on.
- `carrefour` and `havan` have no `search`: their robots.txt closes it.
- `ask` is a word the store certainly sells, used by probes and by
  `paapeshopperd source ask`.

To see whether they still answer:

```sh
paapeshopperd source ask                    # one search each, and what changed
paapeshopperd source ask --full --only waz  # also an empty word, one listing, link and picture
```

The synthetic origins used by tests and local exploration live in
`../fixtures/sources/` and are only loaded with `--fixtures`.

See `docs/source-manifest.md` for the format and the steps to add a store, and
`docs/certification-matrix.md` for the evidence each one needs.
