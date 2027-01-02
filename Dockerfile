# Only the list of libraries, so that changing our code does not compile them again.
FROM rust:1.96-slim-trixie AS libraries
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY keeper/Cargo.toml ./keeper/
RUN mkdir src keeper/src && echo 'fn main() {}' | tee src/main.rs > keeper/src/main.rs && touch keeper/src/lib.rs

# Cleans the empty programs, or cargo could take them for ours.
FROM libraries AS build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked && cargo clean --release -p assistant -p keeper
COPY src ./src
COPY container/never ./container/never
COPY keeper ./keeper
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked && cp target/release/assistant target/release/keeper /

# The programs that make documents. Debian's pandoc cannot make Word files in its sandbox.
FROM debian:trixie-slim AS documents
RUN apt-get update && apt-get install -y --no-install-recommends xz-utils
ADD --checksum=sha256:b1b952cf00581713d9141f571b1855bc40fc766061ea97e51bba6f48efa0ddac \
    https://github.com/jgm/pandoc/releases/download/3.15/pandoc-3.15-linux-amd64.tar.gz /tmp/pandoc.tar.gz
ADD --checksum=sha256:a6d077d0a95eed5a2eba715b2dae06be954f624ccbf85758a03f389ded33118c \
    https://github.com/typst/typst/releases/download/v0.15.1/typst-x86_64-unknown-linux-musl.tar.xz /tmp/typst.tar.xz
RUN mkdir /programs \
    && tar -xzf /tmp/pandoc.tar.gz -C /programs --strip-components=2 --no-same-owner --wildcards "*/bin/pandoc" \
    && tar -xJf /tmp/typst.tar.xz -C /programs --strip-components=1 --no-same-owner --wildcards "*/typst"

# Only built with: docker build --target test .
FROM libraries AS test
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo test --no-run --locked && cargo clean -p assistant -p keeper
COPY --from=documents /programs /usr/local/bin/
RUN mkdir /usr/local/share/no-files
COPY src ./src
COPY container/never ./container/never
COPY keeper ./keeper
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo test --locked -- --include-ignored

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates chromium chromium-sandbox iptables procps socat xvfb \
      libreoffice-calc-nogui python3-docx python3-matplotlib python3-openpyxl python3-xlsxwriter \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --uid 10001 bot && useradd --uid 10002 --create-home browser && useradd --uid 10003 maker \
    && useradd --uid 10004 keeper \
    && mkdir /data && chown bot /data && chmod 700 /data \
    && install -d -o browser -g browser -m 0700 /home/browser/.agent-browser /home/browser/.agent-browser/kept \
    && install -d -o keeper -g keeper -m 0700 /var/lib/keeper \
    && install -d -o keeper -g bot -m 0710 /run/keeper/bot \
    && install -d -o keeper -g browser -m 0710 /run/keeper/browser
ADD --checksum=sha256:02a8212b11c45807eea77cee4dd3cd394f5b7574106d3b7f9d289fc23b934603 --chmod=755 \
    https://github.com/vercel-labs/agent-browser/releases/download/v0.45.1/agent-browser-linux-x64 /usr/local/bin/agent-browser
ADD --checksum=sha256:6021eda5f2c95e37c7fc1966debccf3714f8740e2784ed9e9d0087b21a0ccf06 \
    https://github.com/stripe/smokescreen/releases/download/v1.0.1/smokescreen_v1.0.1_linux_amd64.tar.gz /tmp/smokescreen.tar.gz
RUN tar -xzf /tmp/smokescreen.tar.gz -C /usr/local/bin --strip-components=1 --wildcards "*/smokescreen" && rm /tmp/smokescreen.tar.gz
COPY --chmod=755 container/start container/start-keeper container/account container/start-browser container/start-workspace container/workspace container/maker container/as-user container/browser-session container/chromium-sandboxed /usr/local/bin/
COPY container/never /usr/local/share/never-kept
COPY container/office /usr/local/share/office
# LibreOffice needs /tmp or /var/tmp, and "maker" may only write in /work. Nobody else uses this one.
RUN mkdir /usr/local/share/no-files && rmdir /var/tmp && ln -s /work/.tmp /var/tmp
COPY --from=documents /programs /usr/local/bin/
COPY --from=build /assistant /keeper /usr/local/bin/
# Starts as root only to lock the browser in. The bot runs as "bot".
ENTRYPOINT ["start"]
