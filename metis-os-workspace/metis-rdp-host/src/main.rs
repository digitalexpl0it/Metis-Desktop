//! Metis-native RDP host: portal ScreenCast → PipeWire → FreeRDP shadow.
//!
//! Spawned by `metis-remote native enable`. Captures the Wayland session via
//! xdg-desktop-portal ScreenCast (metis-portal) and serves RDP on TCP 3389 so
//! Metis Viewer / FreeRDP clients can connect. Supports multi-monitor via a
//! virtual-desktop atlas. GRD remains the product default.

mod capture;
mod framebuf;
mod input;
mod layout;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tracing_subscriber::EnvFilter;

use crate::framebuf::FrameBuffer;
use crate::input::InputBridge;
use crate::layout::{fetch_layout_from_compositor, layout_path, save_layout};

const DEFAULT_PORT: u16 = 3389;

#[link(name = "metis_shadow", kind = "static")]
unsafe extern "C" {
    fn metis_rdp_server_run(
        shm_path: *const libc::c_char,
        input_path: *const libc::c_char,
        port: u16,
        password: *const libc::c_char,
    ) -> libc::c_int;
    fn metis_rdp_server_stop();
}

/// `$XDG_RUNTIME_DIR/metis` — fail closed, never falls back to a shared `/tmp`.
fn runtime_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .context("XDG_RUNTIME_DIR is unset or not a directory (refusing /tmp fallback)")?;
    Ok(base.join("metis"))
}

/// Configured RDP password (env override, else `rdp-password` file). May be empty;
/// the caller must refuse to serve RDP without one.
fn password_from_env_or_file(dir: &std::path::Path) -> String {
    if let Ok(p) = std::env::var("METIS_RDP_PASSWORD") {
        return p;
    }
    // Strip only the trailing newline written by `metis-remote` so passwords with
    // leading/trailing spaces survive.
    std::fs::read_to_string(dir.join("rdp-password"))
        .map(|s| s.trim_end_matches(['\r', '\n']).to_string())
        .unwrap_or_default()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("info".parse()?))
        .init();

    // Portal consent is skipped by metis-portal itself when remote.json.enabled
    // and this process is the live host recorded in `native-rdp.pid`.

    let port = std::env::var("METIS_RDP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let dir = runtime_dir()?;
    std::fs::create_dir_all(&dir).context("create runtime dir")?;

    // Fail closed before touching the portal: never run an open RDP server.
    let password = password_from_env_or_file(&dir);
    if password.is_empty() {
        anyhow::bail!(
            "no RDP password configured — run `metis-remote set-credentials <user>` \
             (expected {}/rdp-password); refusing to start an unauthenticated server",
            dir.display()
        );
    }

    let layout = Arc::new(fetch_layout_from_compositor());
    let layout_file = layout_path(&dir);
    save_layout(&layout_file, &layout).context("write rdp-layout.json")?;
    // SAFETY: single-threaded before FreeRDP thread; C reads this at EnumMonitors.
    unsafe {
        std::env::set_var("METIS_RDP_LAYOUT_PATH", &layout_file);
    }

    let shm_path = dir.join("rdp-frames.shm");
    let input_path = dir.join("rdp-input.sock");

    let frames = Arc::new(Mutex::new(
        FrameBuffer::create(&shm_path, layout.atlas_width, layout.atlas_height)
            .context("create frame SHM")?,
    ));
    let input = InputBridge::start(&input_path).context("input bridge")?;
    let _capture = capture::CaptureSession::start(Arc::clone(&frames), Arc::clone(&layout))
        .await
        .context("start ScreenCast capture")?;

    let shm_c = std::ffi::CString::new(shm_path.to_string_lossy().as_bytes())?;
    let input_c = std::ffi::CString::new(input_path.to_string_lossy().as_bytes())?;
    let pass_c = std::ffi::CString::new(password.as_str())?;

    tracing::info!(
        %port,
        shm = %shm_path.display(),
        layout = %layout_file.display(),
        monitors = layout.monitors.len(),
        atlas_w = layout.atlas_width,
        atlas_h = layout.atlas_height,
        "metis-rdp-host: starting FreeRDP shadow (portal capture)"
    );

    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let server = std::thread::Builder::new()
        .name("metis-rdp-shadow".into())
        .spawn(move || {
            // SAFETY: the CStrings outlive the call (moved into this closure).
            let rc = unsafe {
                metis_rdp_server_run(shm_c.as_ptr(), input_c.as_ptr(), port, pass_c.as_ptr())
            };
            let _ = done_tx.send(rc);
        })?;

    let early_exit = tokio::select! {
        _ = tokio::signal::ctrl_c() => None,
        rc = done_rx => Some(rc.unwrap_or(-1)),
    };
    if early_exit.is_none() {
        tracing::info!("metis-rdp-host: shutting down");
        unsafe {
            metis_rdp_server_stop();
        }
    }
    let _ = server.join();
    drop(input);
    match early_exit {
        None | Some(0) => Ok(()),
        Some(rc) => anyhow::bail!(
            "FreeRDP shadow server exited with code {rc} ({})",
            server_rc_reason(rc)
        ),
    }
}

/// Meaning of `metis_rdp_server_run` return codes (see `c/metis_shadow.h`).
fn server_rc_reason(rc: libc::c_int) -> &'static str {
    match rc {
        1 => "server allocation failed",
        2 => "server init failed",
        3 => "listen/start failed (port in use?)",
        4 => "no password configured",
        5 => "could not enforce TLS-only security",
        _ => "unknown failure",
    }
}
