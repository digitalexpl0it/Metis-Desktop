//! Metis Secret Service daemon — owns `org.freedesktop.secrets` when no other
//! provider is already on the session bus.

use std::process::ExitCode;

use tracing_subscriber::EnvFilter;
use zbus::Connection;

use metis_secretsd::dbus_api::{
    AppState, COLLECTION_PATH, CollectionIface, MetisSecretsIface, SERVICE_PATH, ServiceIface,
    register_existing_items,
};
use metis_secretsd::login::{current_runtime_dir, take_ticket};
use metis_secretsd::migrate::{
    already_imported, gnome_keyring_present, import_from_session, mark_imported,
    secrets_owner_is_gnome, stop_gnome_keyring,
};
use metis_secretsd::vault::Vault;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("metis_secretsd=info,warn")),
        )
        .init();

    if unsafe { libc::geteuid() } == 0 {
        eprintln!("metis-secretsd: refuse to run as root");
        return ExitCode::from(1);
    }

    let import_only = std::env::args().any(|a| a == "--import-running");

    let mut vault = match if ticket_present() {
        Vault::open_login_default()
    } else {
        Vault::open_default()
    } {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(%err, "failed to open vault");
            return ExitCode::from(1);
        }
    };

    if let Err(err) = apply_login_ticket(&mut vault).await {
        tracing::warn!(%err, "login ticket unlock failed");
    }

    if import_only {
        if already_imported() {
            tracing::info!("Secret Service items already imported");
            return ExitCode::SUCCESS;
        }
        return match import_now(&mut vault).await {
            Ok(n) => {
                tracing::info!(items = n, "imported Secret Service items");
                ExitCode::SUCCESS
            }
            Err(err) => {
                tracing::error!(%err, "import failed");
                ExitCode::from(1)
            }
        };
    }

    if secrets_owner_is_gnome() {
        if vault.is_locked() {
            tracing::warn!("vault is locked — leaving gnome-keyring on the bus");
            return ExitCode::from(1);
        }
        if gnome_keyring_present()
            && !already_imported()
            && let Err(err) = migrate_gnome(&mut vault).await
        {
            tracing::warn!(%err, "GNOME keyring import skipped");
        }
        stop_gnome_keyring();
        std::thread::sleep(std::time::Duration::from_millis(200));
    } else if gnome_keyring_present() && !already_imported() && !vault.is_locked() {
        tracing::warn!("GNOME keyring files exist but the login keyring is not running unlocked");
    }

    let connection = match Connection::session().await {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(%err, "session bus connect failed");
            return ExitCode::from(1);
        }
    };

    match connection.request_name("org.freedesktop.secrets").await {
        Ok(_) => {}
        Err(err) => {
            tracing::error!(
                %err,
                "could not claim org.freedesktop.secrets — another provider is running"
            );
            return ExitCode::from(1);
        }
    }

    let state = AppState::new(vault, connection.clone());

    if let Err(err) = connection
        .object_server()
        .at(
            SERVICE_PATH,
            ServiceIface {
                state: state.clone(),
            },
        )
        .await
    {
        tracing::error!(%err, "serve Service failed");
        return ExitCode::from(1);
    }

    if let Err(err) = connection
        .object_server()
        .at(
            SERVICE_PATH,
            MetisSecretsIface {
                state: state.clone(),
            },
        )
        .await
    {
        tracing::error!(%err, "serve org.metis.Secrets1 failed");
        return ExitCode::from(1);
    }

    if let Err(err) = connection
        .object_server()
        .at(
            COLLECTION_PATH,
            CollectionIface {
                state: state.clone(),
            },
        )
        .await
    {
        tracing::error!(%err, "serve Collection failed");
        return ExitCode::from(1);
    }

    if let Err(err) = register_existing_items(&state).await {
        tracing::error!(%err, "register items failed");
        return ExitCode::from(1);
    }

    tracing::info!("metis-secretsd listening on org.freedesktop.secrets");

    tokio::signal::ctrl_c().await.ok();
    tracing::info!("shutting down");
    ExitCode::SUCCESS
}

fn ticket_present() -> bool {
    let uid = libc_geteuid();
    metis_secretsd::login::ticket_path(&current_runtime_dir(uid)).is_file()
}

async fn apply_login_ticket(vault: &mut Vault) -> Result<(), String> {
    let uid = libc_geteuid();
    let Some(ticket) = take_ticket(&current_runtime_dir(uid)).map_err(|e| e.to_string())? else {
        return Ok(());
    };
    vault
        .unlock_with_dek(*ticket.dek)
        .map_err(|e| e.to_string())?;
    if let Some(password) = ticket.password.as_deref() {
        let mut legacy = Vault::open_default().map_err(|e| e.to_string())?;
        if legacy.unlock_with_login_password(password).is_ok() {
            let _ = vault.merge_from(&legacy);
        }
    }
    tracing::info!("vault unlocked from login ticket");
    Ok(())
}

async fn import_now(vault: &mut Vault) -> Result<usize, String> {
    if vault.is_locked() {
        return Err("vault is locked".into());
    }
    let n = import_from_session(vault).await?;
    mark_imported();
    Ok(n)
}

async fn migrate_gnome(vault: &mut Vault) -> Result<(), String> {
    if !secrets_owner_is_gnome() {
        return Err("GNOME keyring is not running unlocked".into());
    }
    let n = import_from_session(vault).await?;
    tracing::info!(items = n, "imported GNOME login keyring");
    mark_imported();
    stop_gnome_keyring();
    Ok(())
}

fn libc_geteuid() -> u32 {
    unsafe { libc::geteuid() }
}
