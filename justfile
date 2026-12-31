default:
    @just --list

check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo clippy -p beamspeak-web -p beamspeak-spatial -p beamspeak-media --target wasm32-unknown-unknown --locked -- -D warnings
    cargo test --workspace --locked
    bash packaging/tests/ci.sh
    bash packaging/tests/native-rc.sh
    packaging/tests/publish.sh

web:
    scripts/build-web.sh

# Build packages into target/packages: arch, debian, windows, macos, ios, android or server.
package platform:
    packaging/package.sh {{ quote(platform) }}

ci platform:
    bash packaging/ci.sh {{ quote(platform) }}

# Sign and push a native release candidate for every platform.
native-rc version:
    bash packaging/native-rc.sh {{ quote(version) }}

# Upload packages to Forgejo: linux, windows, macos or android. `github` puts all that are built there.
publish platform *mode:
    packaging/{{ if platform =~ "^(linux|github)$" { "publish-" + platform + ".sh" } else { "publish-archive.sh " + quote(platform) } }} {{ mode }}

# Upload the packages for all platforms, with a list of them.
publish-archive *mode:
    packaging/publish-archive.sh all {{ mode }}

# Put the page in website/ at beamspeak.io.
site *args:
    cd website && pnpm install --frozen-lockfile && pnpm run deploy {{ args }}
