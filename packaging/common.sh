# Shared by the scripts here.
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
out="$root/target/packages"

die() { printf '%s: %s\n' "${0##*/}" "$*" >&2; exit 1; }

need() {
    local tool
    for tool; do command -v "$tool" >/dev/null || die "required tool not found: $tool"; done
}

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "unsupported version: $version"
# Raise this to publish the same version again.
release=1

# install_client BINARIES STAGE
install_client() {
    local assets="$root/packaging/assets"
    install -Dm755 "$1/beamspeak-desktop" "$2/usr/bin/beamspeak"
    install -Dm755 "$1/beamspeak-spatial" "$2/usr/bin/beamspeak-tower"
    install -Dm644 -t "$2/usr/share/applications" "$assets"/*.desktop
    install -Dm644 "$assets/beamspeak.svg" "$2/usr/share/icons/hicolor/scalable/apps/beamspeak.svg"
}

# install_server BINARIES STAGE
install_server() {
    install -Dm755 -t "$2/usr/bin" "$1/beamspeak-server" "$1/beamspeak-accounts" "$1/beamspeak-store" \
        "$root/packaging/assets/beamspeak-backup"
    install -Dm644 -t "$2/usr/lib/systemd/system" "$root"/packaging/assets/*.service
    mkdir -p "$2/usr/share/beamspeak"
    cp -r --no-preserve=mode "$root/target/web" "$2/usr/share/beamspeak/web"
}
