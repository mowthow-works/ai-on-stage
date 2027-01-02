FROM node:22-bookworm-slim AS web
WORKDIR /web
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY vite.web.config.ts ./
COPY ui ui
RUN npm run build:web

FROM rust:1.99-trixie AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY src-tauri src-tauri
RUN cargo build --locked --release -p stage-selfhost

FROM debian:trixie-slim
RUN install -d -m 0700 -o 10001 -g 10001 /data
COPY --from=builder /src/target/release/stage-selfhost /usr/local/bin/stage-selfhost
USER 10001:10001
COPY --from=web /web/dist-web /opt/stage/web
ENV STAGE_WEB=/opt/stage/web
ENV STAGE_DATA=/data STAGE_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/stage-selfhost"]
