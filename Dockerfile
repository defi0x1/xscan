# syntax=docker/dockerfile:1
FROM node:24-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web ./
RUN npm run build

FROM rust:1-slim-trixie AS server
RUN apt-get update && apt-get install -y --no-install-recommends build-essential cmake pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /app/server
COPY server ./
COPY --from=web /web/dist /app/web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/server/target \
    cargo build --release --locked && cp target/release/xscan /usr/local/bin/xscan

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=server /usr/local/bin/xscan /usr/local/bin/xscan
USER nobody
ENV LISTEN=0.0.0.0:8090
EXPOSE 8090
STOPSIGNAL SIGINT
CMD ["xscan"]
