FROM archlinux:base-devel
RUN pacman -Syu --noconfirm --needed alsa-lib clang cmake fontconfig git just libpipewire \
    libxkbcommon libxkbcommon-x11 nasm ninja opus rustup vulkan-icd-loader wayland \
    && pacman -Scc --noconfirm \
    && useradd -m builder
