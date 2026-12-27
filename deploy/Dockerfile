# Build stage: compile the single binary from the locked workspace.
FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p shopperd

# Runtime stage: small Debian with CA certificates, non-root user, no shell
# tooling in the app path. Chromium is NOT part of this image: browser
# collection workers are deferred (see docs/plan.md).
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-directory /data --shell /usr/sbin/nologin paapeshopper \
    && mkdir -p /data /app \
    && chown -R paapeshopper:paapeshopper /data
COPY --from=build /src/target/release/paapeshopperd /usr/local/bin/paapeshopperd
COPY --from=build /src/fixtures /app/fixtures
COPY --from=build /src/sources /app/sources
COPY --from=build /src/catalog /app/catalog
USER paapeshopper
WORKDIR /app
ENV SHOPPER_DB=/data/shopper.db
VOLUME ["/data"]
EXPOSE 8787
ENTRYPOINT ["paapeshopperd"]
CMD ["serve", "--bind", "0.0.0.0:8787", "--sources", "/app/sources"]
