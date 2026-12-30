FROM rust:1.99-trixie AS builder
WORKDIR /src
COPY . .
RUN cargo build --release -p stage-selfhost

FROM debian:trixie-slim
RUN install -d -m 0700 -o 10001 -g 10001 /data
COPY --from=builder /src/target/release/stage-selfhost /usr/local/bin/stage-selfhost
USER 10001:10001
ENV STAGE_DATA=/data STAGE_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/stage-selfhost"]
