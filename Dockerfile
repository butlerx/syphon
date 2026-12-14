FROM rust:1-slim AS builder
WORKDIR /usr/src/syphon
COPY . .
RUN cargo install --locked --path . \
 && sed 's/127\.0\.0\.1:/0.0.0.0:/' configs/config.toml > /config.toml

FROM gcr.io/distroless/cc-debian12
LABEL org.opencontainers.image.source="https://github.com/butlerx/syphon"
COPY --from=builder /usr/local/cargo/bin/syphon /usr/local/bin/syphon
# The default config, but listening on every interface.
COPY --from=builder /config.toml /etc/syphon/config.toml
EXPOSE 2003/tcp 2003/udp 2006/tcp
ENTRYPOINT ["/usr/local/bin/syphon", "--config", "/etc/syphon/config.toml"]
