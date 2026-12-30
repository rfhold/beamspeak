FROM rust:1-trixie
RUN dpkg --add-architecture arm64 && apt-get update && apt-get install -y --no-install-recommends \
    clang cmake dpkg-dev gcc-aarch64-linux-gnu g++-aarch64-linux-gnu just libclang-dev mold nasm pkg-config \
    && for arch in amd64 arm64; do apt-get install -y --no-install-recommends \
        libasound2-dev:$arch libfontconfig-dev:$arch libopus-dev:$arch libpipewire-0.3-dev:$arch libudev-dev:$arch \
        libwayland-dev:$arch libx11-xcb-dev:$arch libxkbcommon-dev:$arch \
        libxkbcommon-x11-dev:$arch libxcb1-dev:$arch || exit 1; done \
    && chmod -R a+w /usr/local/rustup
