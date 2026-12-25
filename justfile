default:
    @just --list

check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

web:
    scripts/build-web.sh

# Build packages into target/packages: arch, debian or macos.
package platform:
    packaging/package.sh {{ quote(platform) }}

# Upload the client's packages to Forgejo: linux, or later macos.
publish platform mode="":
    packaging/publish.sh {{ quote(platform) }} {{ quote(mode) }}

# Install the server package from `just package debian` on the machine.
deploy *args:
    cd infra/pulumi && bun install --frozen-lockfile && pulumi up --stack prod {{ args }}

# `down FOLDER` keeps a last backup there and deletes the machine. `up BACKUP` brings it back.
spin direction place:
    scripts/spin.sh {{ quote(direction) }} {{ quote(place) }}
