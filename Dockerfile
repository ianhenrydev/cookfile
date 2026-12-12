# syntax=docker/dockerfile:1

# Keep in step with the stable toolchain CI uses.
ARG RUST_VERSION=1.100

FROM docker.io/library/rust:${RUST_VERSION}-slim-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
    && cp target/release/cookfile /usr/local/bin/cookfile \
    && mkdir /data

# Distroless: glibc, CA certs, and tzdata, but no shell. Runs as uid 65532.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /usr/local/bin/cookfile /usr/local/bin/cookfile
COPY --from=build --chown=nonroot:nonroot /data /data
ENV COOKFILE_SERVER_BIND=0.0.0.0:8080 \
    COOKFILE_DATABASE_PATH=/data/cookfile.db
VOLUME ["/data"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/cookfile"]
CMD ["serve"]
