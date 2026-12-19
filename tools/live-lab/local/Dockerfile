# The local lab's two images (local.sh builds them): `run` is the remote side (Chromium, sound,
# tc), `build` compiles the Linux binary.
FROM node:22-bookworm-slim AS run
RUN apt-get update -q && apt-get install -y -q --no-install-recommends chromium pulseaudio pulseaudio-utils \
    fonts-inter fonts-noto-mono fonts-liberation iproute2 ethtool procps curl ca-certificates && rm -rf /var/lib/apt/lists/*

FROM rust:1-bookworm AS build
RUN apt-get update -q && apt-get install -y -q --no-install-recommends nasm clang libclang-dev cmake && rm -rf /var/lib/apt/lists/*
