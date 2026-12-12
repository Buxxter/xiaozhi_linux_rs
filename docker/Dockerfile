# syntax=docker/dockerfile:1

# Build the client from this repository at the checked out commit.
FROM rust:1.100.1-slim-bookworm AS build

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential \
        pkg-config \
        libasound2-dev \
        libopus-dev \
        libspeexdsp-dev \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src

# config.toml is required by build.rs (compile-time defaults).
COPY . .

RUN cargo build --release

# Runtime image: ALSA, PulseAudio client plugin, Opus, SpeexDSP.
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
        libasound2 \
        libasound2-plugins \
        libopus0 \
        libspeexdsp1 \
        gettext-base \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY --from=build /src/target/release/xiaozhi_linux_rs /usr/local/bin/xiaozhi_linux_rs

# The config is rendered from the environment at start: the template is
# substituted by `entrypoint.sh`. Override the whole template by mounting a
# file over /etc/xiaozhi/xiaozhi_config.template.json and setting
# CONFIG_TEMPLATE if the path differs.
COPY docker/xiaozhi_config.template.json /etc/xiaozhi/xiaozhi_config.template.json
COPY docker/entrypoint.sh /usr/local/bin/xiaozhi-entrypoint.sh
RUN sed -i 's/\r$//' /usr/local/bin/xiaozhi-entrypoint.sh \
    && chmod +x /usr/local/bin/xiaozhi-entrypoint.sh

WORKDIR /data
ENTRYPOINT ["/usr/local/bin/xiaozhi-entrypoint.sh"]
