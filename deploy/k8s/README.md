# Installing PaapeShopper on k3s (homelab / Makai pattern)

This follows the same pattern as the other personal apps of the house
(`paape-finance`, `paape-goals`): one namespace, a Longhorn PVC for the
private SQLite store, a ClusterIP Service, and **no public Ingress by
default** — only paapeOS talks to the app inside the cluster through the app
protocol. The dedicated web UI (and `/mcp`) can optionally be published with
your own Traefik Ingress.

Files here:

- `paapeshopper.yaml` — namespace, PVC (1 GiB, Longhorn), Deployment
  (non-root uid 10001, read-only root, `/data` volume, secret file) and
  Service `paapeshopper:8787`.
- `ingress.example.yaml` — optional Traefik Ingress for the web UI/MCP.
- `../paapeos/config.additions.toml` — the `[[sections]]` and
  `[app_platform] allowed_hosts` entries paapeOS needs.
- `../Dockerfile` — image builder (binary + `sources/`).

## 1. Prepare paapeOS

Merge `deploy/paapeos/config.additions.toml` into the paapeOS configuration
on the server (`[[sections]] id = "shopping"` plus the service host in
`[app_platform] allowed_hosts`), check and restart paapeOS. `[[sections]]`
must be declared before installing the app, otherwise paapeOS refuses the
manifest with `manifest field app.section is not a section of this
installation`. `paapeos app validate .` on this repository already accepts the
manifest and only reminds that `shopping` must exist at install time.

## 2. Build and import the image

The image is amd64. Build and publish it as a private package (or import it
manually on the nodes that hold Longhorn volumes, as done for the other
apps):

```sh
# build from the repository root
docker buildx build --platform linux/amd64 -f deploy/Dockerfile \
  -t ghcr.io/mpaape/paapeshopper:0.2.0 --load .

# option A: push to the (private) registry, then pull normally
docker push ghcr.io/mpaape/paapeshopper:0.2.0

# option B (homelab, private package, no registry pull): import on every node
# that can run the PVC, e.g. the two storage nodes
docker save ghcr.io/mpaape/paapeshopper:0.2.0 | gzip > /tmp/paapeshopper.tar.gz
# on each node:
k3s ctr images import /tmp/paapeshopper.tar.gz
```

Set the image tag in `deploy/k8s/paapeshopper.yaml` to the version you built.
Replace `--web-base-url https://shopper.example.org` (or the
`SHOPPER_WEB_BASE_URL`) with the browser-facing URL of your web UI, or leave
it as `http://127.0.0.1:8787` and use `kubectl port-forward` when browsing
without an Ingress.

## 3. Deploy

```sh
kubectl apply -f deploy/k8s/paapeshopper.yaml
kubectl -n paapeshopper rollout status deploy/paapeshopper
```

The `paapeshopper-secret` volume is optional at this point: the manifest and
`/paapeos/v1/health` are served without a secret, so paapeOS can install the
app and print the secret once.

## 4. Install the app in paapeOS

From a host with the `paapeos` CLI and an operator token:

```sh
paapeos app install \
  --endpoint http://paapeshopper.paapeshopper.svc.cluster.local:8787 \
  --grant-notify \
  --grant-action search_products \
  --grant-action favorite_add \
  --grant-action favorite_remove \
  --grant-action watch_pause \
  --grant-action watch_resume
```

Copy the app secret printed once into the namespace:

```sh
kubectl -n paapeshopper create secret generic paapeshopper-secret \
  --from-literal=app_secret='<secret printed by paapeos app install>'
```

The daemon reads `/run/secrets/paapeshopper/app_secret` on every call, so the
secret starts working as soon as the kubelet projects it; no restart is
needed in principle. If the pod was already running with the optional Secret
absent, projection may lag: if calls still answer 401, run
`kubectl -n paapeshopper rollout restart deploy/paapeshopper`.

## Account credential master key

`account_secrets` is encrypted with XChaCha20-Poly1305 using a 32-byte master
key that lives only in a Kubernetes Secret, separate from the PVC. Create it
once and keep it safe: a database backup cannot be decrypted without the
corresponding key and version.

```sh
kubectl -n paapeshopper create secret generic paapeshopper-master-key \
  --from-literal=master_key="$(openssl rand -base64 32)" \
  --from-literal=key_version=1
kubectl -n paapeshopper rollout restart deploy/paapeshopper
```

Restart picks up the optional env vars. Keep the master key in your password
vault as well; rotating it requires re-encrypting existing secrets with the new
key and updating `key_version`.

## Mobile account portal

Account pages (`/accounts`, `/accounts/connect`) use HTTPS at the public
`--web-base-url` (for example `https://shopper.example.org` behind the Traefik
Ingress with TLS). In the paapeOS app, the **Fontes** screen issues a
one-time ticket link for the paapeOS-authenticated person; the phone exchanges
it for a short-lived HttpOnly account session, posts the API key directly to
PaapeShopper in the request body, and can test and revoke the account. The
loopback default produces no mobile links. Do not put API keys in URLs or pass
them through paapeOS commands/events. Verify:

```sh
paapeos app list
paapeos app screen paapeshopper explore
# or from anywhere with network access to the service:
# paapeos app check http://paapeshopper.paapeshopper.svc.cluster.local:8787 \
#   --secret-file app_secret --person <someone> --role member --expect-buttons
```

Notifications: each person opts in with `paapeos notifications subscribe
apps` (the manifest declares the `alert_created` event with `notify =
"opt_in"`). The internal alert inbox is always complete regardless of
notifications.

## 5. People, tokens and agents

- **Web UI:** create a personal token in the store (prints once) and sign in
  at the UI:

  ```sh
  kubectl -n paapeshopper exec deploy/paapeshopper -- \
    paapeshopperd --db /data/shopper.db token create \
      --person operator --label web --scopes all
  ```

  `person` is the opaque key paapeOS will send as `X-Paapeos-Person` when a
  person uses the app inside paapeOS (visible with `paapeos whoami` or in the
  audit log). If the same human uses both the web UI and the paapeOS app,
  create the token with the same `--person` key so favorites and monitors are
  shared.
- **Hermes / MCP agents inside the cluster:** create a token with the
  narrowest scopes (for example `sources:read,listings:read,favorites:read,
  favorites:write,watches:read,watches:write`) and point the MCP client at
  `http://paapeshopper.paapeshopper.svc.cluster.local:8787/mcp` with
  `Authorization: Bearer <token>`. Keep MCP off the public Ingress unless
  the threat model says otherwise (ADR 0006).
- **Dedicated web UI outside the cluster:** apply
  `deploy/k8s/ingress.example.yaml` with your host and TLS, and keep
  `SHOPPER_WEB_BASE_URL` equal to that browser-facing URL so cards opened
  from inside paapeOS land on the right host.

## Updating

Import/push the new image, bump the tag in `paapeshopper.yaml`, apply, then
refresh what paapeOS knows about the app:

```sh
kubectl apply -f deploy/k8s/paapeshopper.yaml
paapeos app update paapeshopper
# For an installation with the standard grants, add search and retain the others.
paapeos app update paapeshopper --grant-notify --grant-action search_products --grant-action favorite_add --grant-action favorite_remove --grant-action watch_pause --grant-action watch_resume
```

Migrations run automatically on startup (`Recreate` strategy stops the old
pod first; the SQLite store lives on the Longhorn PVC).

## Backup and restore

The whole state is `/data/shopper.db` (plus `-wal`/`-shm` while running) on
the `paapeshopper-data` PVC. For a consistent online copy:

```sh
kubectl -n paapeshopper exec deploy/paapeshopper -- \
  paapeshopperd --db /data/shopper.db backup --to /data/backup-$(date +%F).db
kubectl -n paapeshopper cp deploy/paapeshopper:/data/backup-$(date +%F).db ./backup.db
```

Restore: stop the deployment (`kubectl -n paapeshopper scale deploy/paapeshopper --replicas=0`),
copy the backup to `/data/shopper.db` (removing stale `-wal`/`-shm`) and
scale back to 1. Account secrets and browser profiles never enter the plain
backup. Longhorn snapshots of the PVC are a complementary option.

## Local verification done with the real paapeOS binary

- `paapeos app validate .` with paapeOS 0.18.1: manifest accepted (4 widgets,
  4 actions, 1 events), with the reminder that section `shopping` must exist
  at install time.
- `paapeos app check http://127.0.0.1:<port> --secret-file <file> --person
  <key> --role member --lang pt --expect-buttons` against a locally running
  daemon with fixture data: manifest, entry, health, secret refusals (no
  secret and wrong secret → 401), the four screens, the personal action
  button on the monitors table, events and local search all passed (exit 0).
