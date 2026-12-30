# Builds for Windows on x64 and ARM, without Windows or its SDK.
FROM rust:1-trixie AS shaders
# Debian's own is too old to read HLSL.
RUN apt-get update && apt-get install -y --no-install-recommends \
    bison flex libjson-perl libvulkan-dev libxml-perl mingw-w64-tools pkg-config spirv-headers
ADD --checksum=sha256:6f8cdbfc52e36eb74ab6aff42b1e958c3d9af912ab8f23d16d63711f2bab051b \
    https://dl.winehq.org/vkd3d/source/vkd3d-2.2.tar.xz /tmp/vkd3d.tar.xz
RUN mkdir /tmp/vkd3d && cd /tmp/vkd3d && tar -xJf ../vkd3d.tar.xz --strip-components=1 \
    && WIDL=x86_64-w64-mingw32-widl ./configure --disable-doxygen-doc --disable-shared --disable-tests --enable-static --without-ncurses \
    && make -j"$(nproc)" && install vkd3d-compiler /usr/local/bin/

FROM rust:1-trixie
RUN apt-get update && apt-get install -y --no-install-recommends clang cmake icoutils just librsvg2-bin nasm ninja-build zip \
    && chmod -R a+w /usr/local/rustup
ARG mingw=llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64
ADD --checksum=sha256:7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be \
    https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/$mingw.tar.xz /tmp/mingw.tar.xz
RUN mkdir /opt/mingw && tar -xJf /tmp/mingw.tar.xz -C /opt/mingw --strip-components=1 && rm /tmp/mingw.tar.xz
COPY --from=shaders /usr/local/bin/vkd3d-compiler /usr/local/bin/
ENV PATH=$PATH:/opt/mingw/bin
