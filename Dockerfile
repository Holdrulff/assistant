FROM rust:1.96-slim-trixie AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY container/never ./container/never
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/target \
    cargo build --release --locked && cp target/release/assistant /assistant

# Only built with: docker build --target test .
FROM build AS test
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/target \
    cargo test --locked

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates chromium chromium-sandbox iptables procps socat \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --uid 10001 bot && useradd --uid 10002 --create-home browser \
    && mkdir /data && chown bot /data && chmod 700 /data \
    && install -d -o browser -g browser -m 0700 /home/browser/.agent-browser /home/browser/.agent-browser/kept
ADD --checksum=sha256:02a8212b11c45807eea77cee4dd3cd394f5b7574106d3b7f9d289fc23b934603 --chmod=755 \
    https://github.com/vercel-labs/agent-browser/releases/download/v0.45.1/agent-browser-linux-x64 /usr/local/bin/agent-browser
ADD --checksum=sha256:6021eda5f2c95e37c7fc1966debccf3714f8740e2784ed9e9d0087b21a0ccf06 \
    https://github.com/stripe/smokescreen/releases/download/v1.0.1/smokescreen_v1.0.1_linux_amd64.tar.gz /tmp/smokescreen.tar.gz
RUN tar -xzf /tmp/smokescreen.tar.gz -C /usr/local/bin --strip-components=1 --wildcards "*/smokescreen" && rm /tmp/smokescreen.tar.gz
COPY --chmod=755 container/start container/account container/start-browser container/as-user container/browser-session container/chromium-sandboxed /usr/local/bin/
COPY container/never /usr/local/share/never-kept
COPY --from=build /assistant /usr/local/bin/assistant
# Starts as root only to lock the browser in. The bot runs as "bot".
ENTRYPOINT ["start"]
