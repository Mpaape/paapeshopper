# Build stage: compile the single binary from the locked workspace.
# Used for the k3s deployment in deploy/k8s/ (build with --platform linux/amd64).
FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p shopperd

# Runtime stage: small Debian with CA certificates and a non-root user. Only
# the binary and the reviewed manifests directory are shipped: the catalog is
# embedded in the binary, fixtures are test data and never copied here, and
# Chromium browser workers are deferred (docs/plan.md).
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-directory /data --shell /usr/sbin/nologin paapeshopper \
    && mkdir -p /data /app \
    && chown -R paapeshopper:paapeshopper /data
COPY --from=build /src/target/release/paapeshopperd /usr/local/bin/paapeshopperd
COPY --from=build /src/sources /app/sources
USER paapeshopper
WORKDIR /app
ENV SHOPPER_DB=/data/shopper.db
VOLUME ["/data"]
EXPOSE 8787
ENTRYPOINT ["paapeshopperd"]
CMD ["serve", "--bind", "0.0.0.0:8787", "--sources", "/app/sources"]
