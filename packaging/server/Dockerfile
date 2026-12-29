FROM rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    clang cmake libclang-dev openssl pkg-config python3
WORKDIR /src
COPY rust-toolchain.toml Cargo.lock ./
RUN rustup show active-toolchain && rustup target add wasm32-unknown-unknown && \
    version=$(awk '/^name = "wasm-bindgen"$/ {getline; print $3}' Cargo.lock | tr -d '"') && \
    cargo install --locked wasm-bindgen-cli --version "=$version"
COPY Cargo.toml ./
COPY crates/ crates/
COPY scripts/build-web.sh scripts/
RUN cargo build --locked --release -p beamspeak-server -p beamspeak-accounts -p beamspeak-store
RUN scripts/build-web.sh && test -s target/web/index.html
COPY packaging/assets/beamspeak-backup /usr/bin/beamspeak-backup
COPY packaging/tests/encryption.sh packaging/tests/
RUN PATH="/src/target/release:$PATH" packaging/tests/encryption.sh

FROM debian:trixie-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    age bash ca-certificates coreutils diffutils findutils libssl3t64 libstdc++6 tar && \
    rm -rf /var/lib/apt/lists/* && install -d -o 10001 -g 10001 /data
COPY --from=build /src/target/release/beamspeak-server /src/target/release/beamspeak-accounts /src/target/release/beamspeak-store /usr/bin/beamspeak-backup /usr/bin/
COPY --from=build /src/target/web/ /usr/share/beamspeak/web/
ARG REVISION
LABEL org.opencontainers.image.revision=$REVISION
USER 10001:10001
WORKDIR /data
RUN beamspeak-server --help >/dev/null && beamspeak-accounts serve --help >/dev/null && \
    beamspeak-store --help >/dev/null && test -x /usr/bin/beamspeak-backup && \
    test -r /usr/share/beamspeak/web/index.html && age --version && tar --version
ENTRYPOINT ["/usr/bin/beamspeak-server"]
