FROM rust:1-trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
    clang cmake dpkg-dev libasound2-dev libfontconfig-dev libopus-dev libudev-dev \
    libwayland-dev libx11-xcb-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev mold \
    && chmod -R a+w /usr/local/rustup
