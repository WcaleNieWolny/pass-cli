/*
 *  Copyright (c) 2026 Proton AG
 *  This file is part of Proton AG and Proton Pass.
 *
 *  Proton Pass is free software: you can redistribute it and/or modify
 *  it under the terms of the GNU General Public License as published by
 *  the Free Software Foundation, either version 3 of the License, or
 *  (at your option) any later version.
 *
 *  Proton Pass is distributed in the hope that it will be useful,
 *  but WITHOUT ANY WARRANTY; without even the implied warranty of
 *  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 *  GNU General Public License for more details.
 *
 *  You should have received a copy of the GNU General Public License
 *  along with Proton Pass.  If not, see <https://www.gnu.org/licenses/>.
 *
 */

use super::common::{ItemQuery, ShareQuery};
use crate::commands::item::agent_monitor::{ensure_reason_if_agent, send_reason_if_agent};
use crate::helpers::CliPassClient as PassClient;
use anyhow::{Context, Result, anyhow, bail};
use pass::domain::{
    EventAction, ExtraFieldKind, ItemContent, ItemData, Passkey, UpdateFieldResult,
    update_field_with_kind, validate_totp,
};
use std::io::Read;

fn parse_fields(fields: Vec<String>) -> Result<Vec<(String, String)>> {
    fields
        .iter()
        .map(|field_str| {
            let parts: Vec<&str> = field_str.splitn(2, '=').collect();
            if parts.len() != 2 {
                Err(anyhow!(
                    "Invalid field format '{}'. Expected 'field_name=field_value'",
                    field_str
                ))
            } else {
                Ok((parts[0].to_string(), parts[1].to_string()))
            }
        })
        .collect()
}

/// Reads a file, or stdin for "-". The contents are secret, so errors never include them.
fn read_input(source: &str, what: &str) -> Result<String> {
    if source == "-" {
        let mut contents = String::new();
        std::io::stdin()
            .read_to_string(&mut contents)
            .with_context(|| format!("Error reading {what} from stdin"))?;
        Ok(contents)
    } else {
        std::fs::read_to_string(source)
            .with_context(|| format!("Error reading {what} file: {source}"))
    }
}

/// Reads one passkey as JSON (the stored `Passkey` shape).
fn read_passkey(source: &str) -> Result<Passkey> {
    let json = read_input(source, "passkey")?;
    // Report only the position: serde's message can quote values, and this one holds a private key.
    serde_json::from_str(&json).map_err(|e| {
        anyhow!(
            "Error parsing passkey JSON (line {}, column {}); see PASSKEYS.md",
            e.line(),
            e.column()
        )
    })
}

/// Reads one otpauth://totp/ URI; surrounding whitespace (the trailing newline) is dropped.
fn read_totp_uri(source: &str) -> Result<String> {
    let uri = read_input(source, "TOTP URI")?.trim().to_string();
    // The library error is dropped on purpose: it could quote the secret.
    if !uri.starts_with("otpauth://totp/") || validate_totp(&uri).is_err() {
        bail!(
            "Invalid TOTP: expected one otpauth://totp/ URI with a valid secret (value not shown)"
        );
    }
    Ok(uri)
}

fn add_passkey(content: &mut ItemData, passkey: Passkey) -> Result<()> {
    match &mut content.content {
        ItemContent::Login(login) => {
            login.passkeys.push(passkey);
            Ok(())
        }
        _ => bail!("--add-passkey only works on login items"),
    }
}

fn set_totp(content: &mut ItemData, uri: String) -> Result<()> {
    match &mut content.content {
        ItemContent::Login(login) => {
            login.totp_uri = uri;
            Ok(())
        }
        _ => bail!("--set-totp only works on login items"),
    }
}

pub async fn run(
    client: PassClient,
    share_query: ShareQuery,
    item_query: ItemQuery,
    fields: Vec<String>,
    field_type: ExtraFieldKind,
    add_passkey_from: Option<String>,
    set_totp_from: Option<String>,
) -> Result<()> {
    if add_passkey_from.as_deref() == Some("-") && set_totp_from.as_deref() == Some("-") {
        bail!("Only one of --add-passkey and --set-totp can read stdin; pass the other as a file");
    }
    let parsed_fields = parse_fields(fields)?;
    let passkey = add_passkey_from.as_deref().map(read_passkey).transpose()?;
    let totp_uri = set_totp_from.as_deref().map(read_totp_uri).transpose()?;

    if parsed_fields.is_empty() && passkey.is_none() && totp_uri.is_none() {
        return Err(anyhow!(
            "No fields to update. Use --field, --add-passkey or --set-totp to specify what to update"
        ));
    }

    ensure_reason_if_agent(&client)?;

    let share_id = share_query.share_id(&client).await?;
    let item_id = item_query.item_id(&share_id, &client).await?;

    let item_details = client
        .view_item(&share_id, &item_id)
        .await
        .context("Error retrieving item")?;

    let mut updated_content = item_details.item.content;

    // Track the results
    let mut fields_updated = 0;
    let mut fields_created = 0;

    // Update each field
    for (field_name, field_value) in parsed_fields {
        match update_field_with_kind(&mut updated_content, &field_name, &field_value, field_type) {
            Ok(UpdateFieldResult::FieldUpdated) => {
                println!("Updated field: {}", field_name);
                fields_updated += 1;
            }
            Ok(UpdateFieldResult::CustomFieldCreated) => {
                println!("Created new custom field: {}", field_name);
                fields_created += 1;
            }
            Err(e) => {
                return Err(anyhow!("Error updating field '{}': {}", field_name, e));
            }
        }
    }

    if let Some(passkey) = passkey {
        add_passkey(&mut updated_content, passkey)?;
        println!("Added passkey");
    }

    if let Some(uri) = totp_uri {
        set_totp(&mut updated_content, uri)?;
        println!("Set TOTP");
    }

    client
        .update_item(&share_id, &item_id, updated_content)
        .await
        .context("Error updating item")?;
    send_reason_if_agent(&client, EventAction::ItemUpdate, &share_id, Some(&item_id)).await?;

    eprintln!(
        "Item updated successfully: {} field(s) updated, {} custom field(s) created",
        fields_updated, fields_created
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pass::domain::{LoginItem, NoteItem};
    use std::io::Write;

    const PASSKEY_JSON: &str = r#"{
        "key_id": "k", "content": [1, 2], "domain": "example.com", "rp_id": "example.com",
        "rp_name": "Example", "user_name": "u", "user_display_name": "U", "user_id": [3],
        "create_time": 1700000000, "note": "", "credential_id": [4, 5], "user_handle": [6]
    }"#;

    fn item(content: ItemContent) -> ItemData {
        ItemData::new("t".into(), "n".into(), "uuid".into(), content, vec![]).unwrap()
    }

    fn passkey(key_id: &str) -> Passkey {
        let mut passkey: Passkey = serde_json::from_str(PASSKEY_JSON).unwrap();
        passkey.key_id = key_id.to_string();
        passkey
    }

    #[test]
    fn read_passkey_from_file() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(PASSKEY_JSON.as_bytes()).unwrap();
        let passkey = read_passkey(file.path().to_str().unwrap()).unwrap();
        assert_eq!("example.com", passkey.rp_id);
        assert_eq!(vec![4, 5], passkey.credential_id);
        assert!(passkey.creation_data.is_none());
    }

    #[test]
    fn read_passkey_rejects_missing_fields() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(br#"{"key_id": "k"}"#).unwrap();
        let err = read_passkey(file.path().to_str().unwrap()).unwrap_err();
        assert!(format!("{err:#}").contains("Error parsing passkey JSON"));
    }

    #[test]
    fn read_passkey_error_does_not_echo_values() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(br#"{"key_id": "k", "content": "SECRET-KEY-MATERIAL"}"#)
            .unwrap();
        let err = read_passkey(file.path().to_str().unwrap()).unwrap_err();
        assert!(!format!("{err:#}").contains("SECRET-KEY-MATERIAL"));
    }

    #[test]
    fn add_passkey_appends_and_keeps_existing_content() {
        let mut data = item(ItemContent::Login(LoginItem {
            email: "".into(),
            username: "me".into(),
            password: "".into(),
            urls: vec![],
            totp_uri: "".into(),
            passkeys: vec![passkey("old")],
            autofill_urls: vec![],
        }));
        add_passkey(&mut data, passkey("new")).unwrap();
        let ItemContent::Login(login) = data.content else {
            panic!("Expected Login content");
        };
        assert_eq!("me", login.username);
        let key_ids: Vec<_> = login.passkeys.iter().map(|p| p.key_id.as_str()).collect();
        assert_eq!(vec!["old", "new"], key_ids);
    }

    const TOTP_URI: &str = "otpauth://totp/Example:alice?secret=JBSWY3DPEHPK3PXP&issuer=Example";

    fn temp_file(contents: &str) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        file
    }

    #[test]
    fn read_totp_uri_trims_trailing_newline() {
        let file = temp_file(&format!("{TOTP_URI}\n"));
        assert_eq!(
            TOTP_URI,
            read_totp_uri(file.path().to_str().unwrap()).unwrap()
        );
    }

    #[test]
    fn read_totp_uri_rejects_invalid_values_without_echoing_them() {
        for value in [
            "JBSWY3DPEHPK3PXP",
            "otpauth://hotp/Example?secret=SECRETVALUE",
            "https://example.com/?secret=SECRETVALUE",
            "otpauth://totp/Example?secret=",
            "otpauth://totp/Example?issuer=Example",
            "",
        ] {
            let file = temp_file(value);
            let err = read_totp_uri(file.path().to_str().unwrap()).unwrap_err();
            let message = format!("{err:#}");
            assert!(message.contains("Invalid TOTP"), "{value}");
            assert!(value.is_empty() || !message.contains(value), "{value}");
            assert!(!message.contains("SECRETVALUE") && !message.contains("JBSWY3DPEHPK3PXP"));
        }
    }

    #[test]
    fn set_totp_replaces_uri_and_keeps_passkeys() {
        let mut data = item(ItemContent::Login(LoginItem {
            email: "".into(),
            username: "me".into(),
            password: "pw".into(),
            urls: vec![],
            totp_uri: "otpauth://totp/Old?secret=GEZDGNBVGY3TQOJQ".into(),
            passkeys: vec![passkey("kept")],
            autofill_urls: vec![],
        }));
        set_totp(&mut data, TOTP_URI.to_string()).unwrap();
        let ItemContent::Login(login) = data.content else {
            panic!("Expected Login content");
        };
        assert_eq!(TOTP_URI, login.totp_uri);
        assert_eq!("pw", login.password);
        assert_eq!("kept", login.passkeys[0].key_id);
    }

    #[test]
    fn set_totp_rejects_non_login_items() {
        let mut data = item(ItemContent::Note(NoteItem));
        let err = set_totp(&mut data, TOTP_URI.to_string()).unwrap_err();
        assert!(err.to_string().contains("only works on login items"));
    }

    #[test]
    fn add_passkey_rejects_non_login_items() {
        let mut data = item(ItemContent::Note(NoteItem));
        let err = add_passkey(&mut data, passkey("k")).unwrap_err();
        assert!(err.to_string().contains("only works on login items"));
    }

    #[test]
    fn parse_fields_empty() {
        let fields = parse_fields(vec![]).expect("should be able to parse fields");
        assert_eq!(fields.len(), 0);
    }

    #[test]
    fn parse_fields_single() {
        let fields = parse_fields(vec!["a=1".to_string()]).expect("should be able to parse fields");
        assert_eq!(fields.len(), 1);

        let field = fields.first().unwrap();
        assert_eq!(field.0, "a");
        assert_eq!(field.1, "1");
    }

    #[test]
    fn parse_fields_multiple() {
        let fields = parse_fields(vec!["a=1".to_string(), "b=2".to_string()])
            .expect("should be able to parse fields");
        assert_eq!(fields.len(), 2);

        let mut fields_iter = fields.into_iter();
        let first_field = fields_iter.next().unwrap();
        assert_eq!(first_field.0, "a");
        assert_eq!(first_field.1, "1");

        let second_field = fields_iter.next().unwrap();
        assert_eq!(second_field.0, "b");
        assert_eq!(second_field.1, "2");
    }

    #[test]
    fn parse_fields_no_equal() {
        let err =
            parse_fields(vec!["abc".to_string()]).expect_err("should not be able to parse fields");
        assert!(err.to_string().contains("Invalid field format"));
    }

    #[test]
    fn parse_fields_many_equals() {
        let fields =
            parse_fields(vec!["a=1=2".to_string()]).expect("should be able to parse fields");
        let field = fields.first().unwrap();
        assert_eq!(field.0, "a");
        assert_eq!(field.1, "1=2");
    }

    #[test]
    fn parse_fields_one_valid_one_error() {
        let err = parse_fields(vec!["a=1".to_string(), "b".to_string()])
            .expect_err("should not be able to parse fields");
        assert!(err.to_string().contains("Invalid field format"));
    }
}
