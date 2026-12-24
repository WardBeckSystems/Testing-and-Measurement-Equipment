# One image for every instrument of the bench: the lab manager binary in its `instrument` mode.
FROM rust:1-slim-bookworm AS build
WORKDIR /source
COPY manager/ .
RUN cargo build --release

FROM debian:bookworm-slim
COPY --from=build /source/target/release/apk-lab-manager /usr/local/bin/
USER nobody
CMD ["apk-lab-manager", "instrument"]
