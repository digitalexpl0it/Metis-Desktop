//! Copy items from a GNOME login keyring into the Metis vault.
//!
//! The Metis session owns `org.freedesktop.secrets`. Existing Chrome / GDM
//! secrets live in `~/.local/share/keyrings/login.keyring` until this import
//! runs. GNOME files stay on disk for a later GNOME login.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::vault::Vault;

pub fn gnome_keyring_present() -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let Some(home) = home else {
        return false;
    };
    let dir = home.join(".local/share/keyrings");
    dir.join("login.keyring").is_file() || dir.join("user.keystore").is_file()
}

pub fn already_imported() -> bool {
    marker_path().is_file()
}

pub fn mark_imported() {
    if let Some(path) = marker_path().parent() {
        let _ = std::fs::create_dir_all(path);
    }
    let _ = std::fs::write(marker_path(), b"1\n");
}

fn marker_path() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from(".local/state"));
    state.join("metis/gnome-keyring-imported")
}

/// Import from the Secret Service that currently owns the session bus.
pub async fn import_from_session(vault: &mut Vault) -> Result<usize, String> {
    let conn = Connection::session().await.map_err(|e| e.to_string())?;
    import_from_connection(vault, &conn).await
}

pub async fn import_from_connection(vault: &mut Vault, conn: &Connection) -> Result<usize, String> {
    let session = open_plain_session(conn).await?;
    let collections = list_collections(conn).await?;
    let mut added = 0;
    for collection in collections {
        unlock_collection(conn, &collection).await?;
        for item in list_items(conn, &collection).await? {
            let label = item_label(conn, &item).await.unwrap_or_default();
            let attributes = item_attributes(conn, &item).await.unwrap_or_default();
            let (secret, content_type) = item_secret(conn, &item, &session).await?;
            if vault
                .search(&attributes)
                .iter()
                .any(|existing| existing.attributes == attributes)
            {
                continue;
            }
            let id = format!("g{}", added + vault_len(vault));
            vault
                .upsert(id, label, attributes, secret, content_type, true)
                .map_err(|e| e.to_string())?;
            added += 1;
        }
    }
    Ok(added)
}

fn vault_len(vault: &Vault) -> usize {
    vault.items().count()
}

pub fn stop_gnome_keyring() {
    let _ = Command::new("gnome-keyring-daemon")
        .arg("--quit")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

async fn open_plain_session(conn: &Connection) -> Result<OwnedObjectPath, String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.secrets"),
            "/org/freedesktop/secrets",
            Some("org.freedesktop.Secret.Service"),
            "OpenSession",
            &("plain", Variant::from("")),
        )
        .await
        .map_err(|e| e.to_string())?;
    let (_output, session): (OwnedVariant, OwnedObjectPath) =
        reply.body().deserialize().map_err(|e| e.to_string())?;
    Ok(session)
}

async fn list_collections(conn: &Connection) -> Result<Vec<OwnedObjectPath>, String> {
    let proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .await
    .map_err(|e| e.to_string())?;
    proxy
        .get_property("Collections")
        .await
        .map_err(|e| e.to_string())
}

async fn unlock_collection(conn: &Connection, collection: &OwnedObjectPath) -> Result<(), String> {
    let locked: bool = zbus::Proxy::new(
        conn,
        "org.freedesktop.secrets",
        collection.as_str(),
        "org.freedesktop.Secret.Collection",
    )
    .await
    .map_err(|e| e.to_string())?
    .get_property("Locked")
    .await
    .unwrap_or(true);
    if !locked {
        return Ok(());
    }
    Err("GNOME login keyring is locked".into())
}

async fn list_items(
    conn: &Connection,
    collection: &OwnedObjectPath,
) -> Result<Vec<OwnedObjectPath>, String> {
    zbus::Proxy::new(
        conn,
        "org.freedesktop.secrets",
        collection.as_str(),
        "org.freedesktop.Secret.Collection",
    )
    .await
    .map_err(|e| e.to_string())?
    .get_property("Items")
    .await
    .map_err(|e| e.to_string())
}

async fn item_label(conn: &Connection, item: &OwnedObjectPath) -> Result<String, String> {
    zbus::Proxy::new(
        conn,
        "org.freedesktop.secrets",
        item.as_str(),
        "org.freedesktop.Secret.Item",
    )
    .await
    .map_err(|e| e.to_string())?
    .get_property("Label")
    .await
    .map_err(|e| e.to_string())
}

async fn item_attributes(
    conn: &Connection,
    item: &OwnedObjectPath,
) -> Result<HashMap<String, String>, String> {
    zbus::Proxy::new(
        conn,
        "org.freedesktop.secrets",
        item.as_str(),
        "org.freedesktop.Secret.Item",
    )
    .await
    .map_err(|e| e.to_string())?
    .get_property("Attributes")
    .await
    .map_err(|e| e.to_string())
}

async fn item_secret(
    conn: &Connection,
    item: &OwnedObjectPath,
    session: &OwnedObjectPath,
) -> Result<(String, String), String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.secrets"),
            item.as_str(),
            Some("org.freedesktop.Secret.Item"),
            "GetSecret",
            &(session,),
        )
        .await
        .map_err(|e| e.to_string())?;
    let secret: crate::dbus_api::WireSecret =
        reply.body().deserialize().map_err(|e| e.to_string())?;
    let value = String::from_utf8_lossy(&secret.value).into_owned();
    let content_type = if secret.content_type.is_empty() {
        "text/plain".into()
    } else {
        secret.content_type
    };
    Ok((value, content_type))
}

pub fn secrets_owner_is_gnome() -> bool {
    Command::new("busctl")
        .args(["--user", "status", "org.freedesktop.secrets"])
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .is_some_and(|text| text.contains("gnome-keyring"))
}
