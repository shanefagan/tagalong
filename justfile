default:
    @just --list

# Everything that has to be right before a commit
check:
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked

# Build it and put it into ~/.cargo/bin
install:
    cargo install --path . --locked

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
