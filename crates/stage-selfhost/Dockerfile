FROM rust:1.99-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY src-tauri/ src-tauri/
RUN cargo build --locked --release -p stage-selfhost

FROM debian:trixie-slim
COPY --from=build /src/target/release/stage-selfhost /usr/local/bin/stage-selfhost
RUN install -d -m 0700 -o 10001 -g 10001 /data
USER 10001:10001
ENV STAGE_DATA=/data STAGE_PORT=18871
EXPOSE 18871
ENTRYPOINT ["/usr/local/bin/stage-selfhost"]
