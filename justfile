default:
    @just --list

check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo clippy -p beamspeak-web -p beamspeak-spatial -p beamspeak-media --target wasm32-unknown-unknown --locked -- -D warnings
    cargo test --workspace --locked
    packaging/tests/publish.sh

web:
    scripts/build-web.sh

# Build packages into target/packages: arch, debian, windows, macos, ios or android. `server` is for `just deploy`.
package platform:
    packaging/package.sh {{ quote(platform) }}

# Upload packages to Forgejo: linux, windows, macos or android. `github` puts all that are built there.
publish platform *mode:
    packaging/{{ if platform =~ "^(linux|github)$" { "publish-" + platform + ".sh" } else { "publish-archive.sh " + quote(platform) } }} {{ mode }}

# Upload the packages for all platforms, with a list of them.
publish-archive *mode:
    packaging/publish-archive.sh all {{ mode }}

# Install the server package from `just package server` on the machine.
deploy *args:
    cd infra/pulumi && bun install --frozen-lockfile && pulumi up --stack prod {{ args }}

# `down FOLDER` keeps a last backup there and deletes the machine. `up BACKUP` brings it back.
spin direction place:
    scripts/spin.sh {{ quote(direction) }} {{ quote(place) }}

# Put the page in website/ at beamspeak.io.
site *args:
    cd website && pnpm install --frozen-lockfile && pnpm run deploy {{ args }}
