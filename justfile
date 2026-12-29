default:
    @just --list

# Everything that has to be right before a commit
check:
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked

# Dependencies: no known vulnerabilities, and only licences and sources that fit (deny.toml). Needs cargo-deny
deny:
    cargo deny --locked check

# Write down new options and fields, which then stay as they are (docs/stable.md). It refuses if one is gone
record:
    TAGALONG_RECORD=1 cargo test --locked stable

# Build it and put it into ~/.cargo/bin
install:
    cargo install --path . --locked

# The packages for Arch, Debian and Fedora, into dist/. What it needs is in packaging/build
packages:
    packaging/build

# Install a package from dist/ in a new container (archlinux, debian:stable, fedora …), and let it update another
try image:
    docker run --rm -e GITHUB_TOKEN -v "$PWD:/src:ro" {{ image }} bash /src/packaging/try

# The notes for a tag, from CHANGELOG.md
notes tag:
    @packaging/notes {{ tag }}

# Make a signed tag with its notes. Then: git push origin v0.6.0, and just sign v0.6.0
tag tag: (check-tag tag)
    packaging/notes {{ tag }} | git tag -s --cleanup=whitespace -F - {{ tag }}

# Whether a tag is for the version in Cargo.toml, and CHANGELOG.md says what is new
check-tag tag:
    packaging/notes {{ tag }} > /dev/null
    test "{{ tag }}" = "v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

# A whole release of the commit you are at: waits for its checks, tags it, waits for the packages, signs and publishes
release tag *more: (check-tag tag)
    packaging/notes {{ tag }} > .git/TAG_NOTES
    cargo run --release --locked -- release {{ tag }} --notes .git/TAG_NOTES --install-notes {{ more }}

# Only its last step, after the tag was pushed: sign what the workflow built, and publish it
sign tag *more:
    cargo run --release --locked -- sign https://github.com/shanefagan/tagalong {{ tag }} --install-notes {{ more }}

# Look for new releases once a day, with a notification
daily:
    install -Dm644 -t ~/.config/systemd/user packaging/tagalong.service packaging/tagalong.timer
    systemctl --user daemon-reload
    systemctl --user enable --now tagalong.timer

# Remove both again. What you follow stays in ~/.config/tagalong
uninstall:
    -systemctl --user disable --now tagalong.timer
    rm -f ~/.config/systemd/user/tagalong.service ~/.config/systemd/user/tagalong.timer
    -cargo uninstall tagalong
