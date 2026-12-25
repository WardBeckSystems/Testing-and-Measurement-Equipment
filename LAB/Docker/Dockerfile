# One image for every instrument of the bench: the lab manager binary in its `instrument` mode.
# Both images are pinned by digest: the tag says which release it is, the digest is what is pulled.
# To move one: take the new tag and its digest from Docker Hub, and change both here.
FROM rust:1.100.1-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build
WORKDIR /source
COPY manager/ .
RUN cargo build --release --locked

FROM debian:bookworm-20261218-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
COPY --from=build /source/target/release/test-equipment-host /usr/local/bin/
USER nobody
CMD ["test-equipment-host", "instrument"]
