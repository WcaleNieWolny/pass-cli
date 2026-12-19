#!/usr/bin/env bash
# Weekly update of this fork (see PASSKEYS.md). Run from a checkout of the `passkeys` branch:
#   scripts/update-fork.sh
# Fetches upstream, fast-forwards origin/main to upstream/main, rebases `passkeys` onto it,
# runs the pass and pass-cli tests, builds the release binary, signs it, pushes both branches
# and installs to ~/.local/bin/pass-cli (override with PASS_CLI_DEST). On a conflict or a
# failed test/build the branch is put back where it was, nothing is pushed or installed, and
# the script exits non-zero.
#
# Signing: with a real certificate and a fixed identifier the designated requirement stays the
# same across builds, so the macOS Keychain keeps trusting each rebuild (no new "Always Allow"
# prompt for the ProtonPassCLI session key). Keep SIGN_IDENTIFIER stable forever.
set -euo pipefail

CARGO="${CARGO:-$HOME/.cargo/bin/cargo}"
DEST="${PASS_CLI_DEST:-$HOME/.local/bin/pass-cli}"
# SHA-1 of "Apple Development: miuzik.king@gmail.com (S852V374V6)" (valid until 2027-05-05).
SIGN_IDENTITY="${PASS_CLI_SIGN_IDENTITY:-86B1746A1486D7305F0897A0E5376D956D03379D}"
SIGN_IDENTIFIER="me.proton.pass.cli"
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

fail() { echo "update-fork: $*" >&2; exit 1; }

[ "$(git branch --show-current)" = passkeys ] || fail "check out the passkeys branch first"
# Cargo prunes upstream's private SDK crates from Cargo.lock on every build; keep upstream's file.
git checkout -- Cargo.lock
git diff --quiet HEAD || fail "the working tree has changes; commit or remove them first"
# `-v` lists only valid identities, so a missing or expired certificate fails here.
security find-identity -v -p codesigning | grep -q "$SIGN_IDENTITY" \
    || fail "signing identity $SIGN_IDENTITY is missing or expired; nothing changed"

git fetch -q upstream
git fetch -q origin
old_head=$(git rev-parse HEAD)
remote_head=$(git rev-parse -q --verify origin/passkeys || true)
if [ -n "$remote_head" ] && ! git merge-base --is-ancestor "$remote_head" "$old_head"; then
    fail "origin/passkeys has commits this checkout lacks; pull them first"
fi
restore() { git reset -q --hard "$old_head"; git checkout -- Cargo.lock; }

if ! git rebase -q upstream/main; then
    git rebase --abort
    fail "rebase onto upstream/main conflicts; passkeys left at ${old_head:0:7}, nothing installed"
fi
if ! "$CARGO" test -q -p pass -p pass-cli; then
    restore
    fail "tests failed; passkeys reset to ${old_head:0:7}, nothing pushed or installed"
fi
if ! "$CARGO" build -q --release -p pass-cli; then
    restore
    fail "release build failed; passkeys reset to ${old_head:0:7}, nothing pushed or installed"
fi
git checkout -- Cargo.lock

new_bin=target/release/pass-cli
codesign --force --sign "$SIGN_IDENTITY" --identifier "$SIGN_IDENTIFIER" --timestamp=none \
    "$new_bin" || fail "codesign failed; nothing pushed or installed"
codesign -d -r- "$new_bin" 2>&1 | grep -q "certificate leaf" \
    || fail "signature has no certificate-based requirement; nothing pushed or installed"

git push -q origin upstream/main:refs/heads/main || fail "could not fast-forward origin main"
git push -q --force-with-lease="passkeys:${remote_head}" origin passkeys:passkeys \
    || fail "could not push passkeys; nothing installed"

old_version=$("$DEST" --version 2>/dev/null || echo "none")
new_version=$("$new_bin" --version)
mkdir -p "$(dirname "$DEST")"
cp "$new_bin" "$DEST.new"
mv -f "$DEST.new" "$DEST"
echo "pass-cli: ${old_version} -> ${new_version} (${DEST})"
