# Writing passkeys (fork of protonpass/pass-cli)

This fork adds two ways to store a passkey in a Proton Pass login, and a way
to set a login's TOTP from stdin. Upstream pass-cli can read passkeys
(`item view --output json`) but not write them.

| Command | What it does |
|---|---|
| `pass-cli item create login --from-template <path\|->` | The template JSON may hold a `passkeys` array. Each entry is stored on the new login. |
| `pass-cli item update --add-passkey <path\|->` | Appends one passkey to an existing **login** (read-modify-write, everything else kept). Can be combined with `--field`. |
| `pass-cli item update --set-totp <path\|->` | Sets or replaces the built-in TOTP (`totp_uri`) of an existing **login** (read-modify-write, passkeys and everything else kept). See [TOTP](#totp). |

`-` reads the JSON from stdin. The passkey holds a private key, so pass it by
stdin or a private file, never on the command line.

## JSON shape

Exactly the stored `Passkey` type of proton-pass-common (`proton-pass-types`,
serde derive), which is also what `item view --output json` prints. Byte
fields are JSON arrays of numbers (0-255), not base64.

```json
{
  "key_id": "string",
  "content": [48, 129, 135],
  "domain": "example.com",
  "rp_id": "example.com",
  "rp_name": "Example",
  "user_name": "alice@example.com",
  "user_display_name": "Alice",
  "user_id": [1, 2, 3],
  "create_time": 1797700000,
  "note": "",
  "credential_id": [4, 5, 6],
  "user_handle": [1, 2, 3],
  "creation_data": {
    "os_name": "macOS",
    "os_version": "26.2",
    "device_name": "MacBook Pro",
    "app_version": "passkey-provider 1.0"
  }
}
```

All fields are required except `creation_data` (may be omitted or `null`).
`create_time` is Unix seconds (`u32`).

## Mapping from `CreatePasskeyIosResponse`

proton-pass-common's `CreatePasskeyIosResponse` (`proton-pass-mobile/src/passkey.rs`)
maps to the stored passkey like this:

| `CreatePasskeyIosResponse` | Stored `Passkey` |
|---|---|
| `key_id` | `key_id` |
| `passkey` | `content` |
| `domain` | `domain` |
| `rp_id` (`Option`) | `rp_id`, falling back to `domain` when `None` |
| `rp_name` | `rp_name` |
| `user_name` | `user_name` |
| `user_display_name` | `user_display_name` |
| `user_id` | `user_id` |
| `credential_id` | `credential_id` |
| `user_handle` (`Option`) | `user_handle`, empty array when `None` |
| (caller) | `create_time` = now, `note` = `""`, `creation_data` = `{os_name, os_version, device_name, app_version}` |

`client_data_hash`, `attestation_object` and `prf` are not stored: they only go
back to the OS in the registration response.

## Examples

New login with a passkey:

```sh
pass-cli item create login --vault-name Personal --from-template - <<'EOF'
{"title": "example.com", "username": "alice@example.com",
 "urls": ["https://example.com"], "passkeys": [ <passkey JSON> ]}
EOF
```

Prints the new item ID.

Add a passkey to an existing login:

```sh
pass-cli item update --share-id <SHARE_ID> --item-id <ITEM_ID> --add-passkey - < passkey.json
```

Prints `Added passkey`. Without `--share-id`/`--vault-name` the default vault
is used. Non-login items are rejected. Agent sessions still need
`PROTON_PASS_AGENT_REASON`, as for any other write.

## TOTP

`--set-totp` reads one `otpauth://totp/...` URI from a file or stdin (`-`).
Surrounding whitespace, such as the trailing newline, is dropped. The URI must
start with `otpauth://totp/` and pass the library's TOTP check (`validate_totp`:
parsable, non-empty secret, a code can be generated). Otherwise it fails with
`Invalid TOTP: expected one otpauth://totp/ URI with a valid secret (value not
shown)`; errors never include the value. It replaces any existing TOTP and
leaves the custom TOTP fields alone.

```sh
printf '%s\n' "$uri" | pass-cli item update --share-id <SHARE_ID> --item-id <ITEM_ID> --set-totp -
```

Prints `Set TOTP`. Only one of `--add-passkey` and `--set-totp` can read stdin
in the same call; pass the other as a file.

## Updating the fork

`scripts/update-fork.sh` rebases this branch on upstream, tests, builds and
installs to `~/.local/bin/pass-cli`. See the comment at its top.
