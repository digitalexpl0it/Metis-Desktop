//! Settings → System → Metis Remote (RUDP streaming host).
//!
//! Classic RDP / GRD stays on the Remote access page.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use metis_config::{
    EncodeCopyPath, EncodeGpuCache, EncodeGpuPreference, EncodeReason, EncodeScoreInput,
    RudpConfig, RudpEncoderBackend, RudpStreamQuality, RudpVideoCodec,
};
use metis_i18n::tr;
use metis_remote::AccountInfo;

use crate::{runtime, ui};

pub fn build() -> gtk::Widget {
    let (scroller, content) = ui::page_for("rudp");
    let cfg = Rc::new(RefCell::new(metis_config::load_rudp_config()));
    let toggling = Rc::new(Cell::new(false));

    let hint = gtk::Label::new(Some(&tr(
        "Metis Remote is the primary low-latency desktop stream (RUDP). It uses \
         local system accounts (PAM). Classic RDP and third-party tools stay under \
         Remote access.",
    )));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("metis-settings-hint");
    content.append(&hint);

    // Shown when the compositor's crash-loop guard switched the host off.
    let guard_banner = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    guard_banner.add_css_class("metis-settings-banner");
    guard_banner.set_margin_bottom(12);
    let guard_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    guard_icon.set_valign(gtk::Align::Start);
    guard_banner.append(&guard_icon);
    let guard_text = gtk::Label::new(None);
    guard_text.set_xalign(0.0);
    guard_text.set_wrap(true);
    guard_text.set_hexpand(true);
    guard_banner.append(&guard_text);
    let guard_dismiss = gtk::Button::with_label(&tr("Dismiss"));
    guard_dismiss.set_valign(gtk::Align::Center);
    guard_banner.append(&guard_dismiss);
    content.append(&guard_banner);

    let (host_card, host_body) =
        ui::section_with_icon(&tr("Metis Remote"), "network-workgroup-symbolic");

    let enable = gtk::Switch::new();
    enable.set_active(cfg.borrow().enabled);
    enable.set_halign(gtk::Align::End);
    host_body.append(&ui::row(&tr("Allow Metis Remote connections"), &enable));

    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.add_css_class("metis-settings-value");
    host_body.append(&readout_row(&tr("Status"), &status));

    let port = gtk::SpinButton::with_range(1024.0, 65535.0, 1.0);
    port.set_digits(0);
    port.set_value(f64::from(cfg.borrow().port));
    port.set_halign(gtk::Align::End);
    port.set_width_chars(6);
    host_body.append(&ui::row(&tr("UDP port"), &port));

    let lan = gtk::Switch::new();
    lan.set_active(cfg.borrow().lan_only);
    lan.set_halign(gtk::Align::End);
    lan.set_tooltip_text(Some(&tr(
        "When on, Metis applies nftables/ufw rules so only LAN/link-local can reach the UDP port. \
         The host will not listen until those rules apply successfully.",
    )));
    host_body.append(&ui::row(&tr("LAN only (recommended)"), &lan));

    let unlock_on_auth = gtk::Switch::new();
    unlock_on_auth.set_active(cfg.borrow().unlock_session_on_auth);
    unlock_on_auth.set_halign(gtk::Align::End);
    unlock_on_auth.set_tooltip_text(Some(&tr(
        "Warning: when on, a successful Metis Remote login as your session account \
         unlocks the physical lock screen — anyone sitting at this machine can see \
         the desktop. Keep off unless you need that. Stream stays paused while locked \
         when this is off.",
    )));
    host_body.append(&ui::row(
        &tr("Unlock session when I connect (exposes desktop locally)"),
        &unlock_on_auth,
    ));

    let allow_mic = gtk::Switch::new();
    allow_mic.set_active(cfg.borrow().allow_mic_uplink);
    allow_mic.set_halign(gtk::Align::End);
    allow_mic.set_tooltip_text(Some(&tr(
        "When on, a Viewer can send microphone audio into this session (plays on \
         the default speakers). Off by default. Session lock always stops uplink.",
    )));
    host_body.append(&ui::row(&tr("Allow microphone from Viewer"), &allow_mic));

    let conn_addr = gtk::Label::new(None);
    conn_addr.set_xalign(0.0);
    conn_addr.set_selectable(true);
    conn_addr.add_css_class("metis-settings-value");
    host_body.append(&readout_row(&tr("Connection address"), &conn_addr));

    // Vertical block: a colon-hex fingerprint must not set the window min-width
    // the way a horizontal readout row would (GTK natural width = unwrapped text).
    let fingerprint = gtk::Label::new(None);
    fingerprint.set_xalign(0.0);
    fingerprint.set_selectable(true);
    fingerprint.set_wrap(true);
    fingerprint.set_wrap_mode(gtk::pango::WrapMode::Char);
    fingerprint.set_hexpand(true);
    fingerprint.set_width_chars(1);
    fingerprint.set_max_width_chars(48);
    fingerprint.add_css_class("metis-settings-value");
    host_body.append(&fingerprint_block(&tr("Host fingerprint"), &fingerprint));

    let copy_fp = gtk::Button::with_label(&tr("Copy fingerprint"));
    copy_fp.set_halign(gtk::Align::End);
    host_body.append(&copy_fp);

    let connect_viewer = gtk::Button::with_label(&tr("Connect with Metis Viewer…"));
    connect_viewer.set_halign(gtk::Align::End);
    host_body.append(&connect_viewer);

    let fw_status = gtk::Label::new(None);
    fw_status.set_xalign(0.0);
    fw_status.set_wrap(true);
    fw_status.add_css_class("metis-settings-hint");
    host_body.append(&fw_status);

    let retry_fw = gtk::Button::with_label(&tr("Retry firewall apply"));
    retry_fw.set_halign(gtk::Align::End);
    host_body.append(&retry_fw);
    content.append(&host_card);

    let tofu_hint = gtk::Label::new(Some(&tr(
        "Clients pin this fingerprint on first connect (TOFU). Authentication uses \
         local PAM passwords for allowed accounts. Use Metis Viewer (Metis Remote \
         protocol) or: metis-rudp-smoke HOST:PORT --user NAME",
    )));
    tofu_hint.set_xalign(0.0);
    tofu_hint.set_wrap(true);
    tofu_hint.add_css_class("metis-settings-hint");
    content.append(&tofu_hint);

    let (enc_card, enc_body) =
        ui::section_with_icon(&tr("Hardware encode"), "video-display-symbolic");
    let enc_hint = gtk::Label::new(Some(&tr(
        "Auto picks the best GPU from a one-time capability probe: your preferred \
         codec first, then zero-copy on the GPU that draws the desktop, without \
         waking a sleeping discrete GPU on battery — and falls back between GPUs. \
         Default is H.264 (widely available). Encoding \
         runs in a separate sandboxed process and only while a client is connected — \
         a driver fault restarts the encoder, never the desktop. Requires system \
         FFmpeg with VAAPI and/or NVENC. Preferring AV1 on Auto tries GPU AV1, then \
         CPU AV1 (libsvtav1, CPU-heavy), then H.264/HEVC; Software forces CPU AV1 only.",
    )));
    enc_hint.set_xalign(0.0);
    enc_hint.set_wrap(true);
    enc_hint.add_css_class("metis-settings-hint");
    enc_body.append(&enc_hint);

    let quality_labels = [tr("Performance"), tr("High"), tr("Medium"), tr("Low")];
    let quality_refs: Vec<&str> = quality_labels.iter().map(|s| s.as_str()).collect();
    let quality_dd = gtk::DropDown::from_strings(&quality_refs);
    quality_dd.set_selected(stream_quality_index(cfg.borrow().stream_quality));
    quality_dd.set_halign(gtk::Align::End);
    quality_dd.set_tooltip_text(Some(&tr(
        "Performance: gaming, CAD, Blender, movies (highest bitrate, lowest latency). \
         High / Medium / Low: everyday remote desktop. Viewer can change this live \
         for the session without rewriting host defaults.",
    )));
    enc_body.append(&ui::row(&tr("Stream quality"), &quality_dd));
    let quality_blurb = gtk::Label::new(Some(&stream_quality_blurb(cfg.borrow().stream_quality)));
    quality_blurb.set_xalign(0.0);
    quality_blurb.set_wrap(true);
    quality_blurb.add_css_class("metis-settings-hint");
    enc_body.append(&quality_blurb);

    let encoder_labels = [
        tr("Auto"),
        tr("VAAPI (Intel/AMD)"),
        tr("NVENC (NVIDIA)"),
        tr("Software"),
    ];
    let encoder_refs: Vec<&str> = encoder_labels.iter().map(|s| s.as_str()).collect();
    let encoder_dd = gtk::DropDown::from_strings(&encoder_refs);
    encoder_dd.set_selected(encoder_backend_index(cfg.borrow().encoder));
    encoder_dd.set_halign(gtk::Align::End);
    encoder_dd.set_tooltip_text(Some(&tr(
        "Auto: every probed GPU, VAAPI on Intel/AMD and NVENC on NVIDIA, scored as \
         the Encode plan shows. VAAPI / NVENC force that backend. Software encodes \
         on the CPU (heavy).",
    )));
    enc_body.append(&ui::row(&tr("Encoder"), &encoder_dd));

    let codec_labels = [tr("H.264"), tr("HEVC (H.265)"), tr("AV1")];
    let codec_refs: Vec<&str> = codec_labels.iter().map(|s| s.as_str()).collect();
    let codec_dd = gtk::DropDown::from_strings(&codec_refs);
    codec_dd.set_selected(codec_index(cfg.borrow().codec));
    codec_dd.set_halign(gtk::Align::End);
    codec_dd.set_tooltip_text(Some(&tr(
        "Preferred codec — VAAPI still probes H.264 before HEVC. AV1 needs \
         FFmpeg av1_vaapi/av1_nvenc and a capable GPU; on Auto the host then tries \
         CPU AV1 (libsvtav1, CPU-heavy) before falling back to H.264/HEVC.",
    )));
    enc_body.append(&ui::row(&tr("Preferred codec"), &codec_dd));

    let gpu_model = gtk::StringList::new(&[]);
    let gpu_dd = gtk::DropDown::new(Some(gpu_model.clone()), None::<gtk::Expression>);
    gpu_dd.set_halign(gtk::Align::End);
    gpu_dd.set_tooltip_text(Some(&tr(
        "Which GPU encodes the stream. Auto scores every probed GPU: the preferred \
         codec first, then zero-copy on the GPU that draws the desktop, and it avoids \
         waking a sleeping discrete GPU on battery.",
    )));
    let gpu_choices: Rc<RefCell<Vec<EncodeGpuPreference>>> = Rc::new(RefCell::new(Vec::new()));
    let gpu_filling = Rc::new(Cell::new(false));
    fill_gpu_choices(
        &gpu_dd,
        &gpu_model,
        &gpu_choices,
        &gpu_filling,
        &cfg.borrow().encode_gpu,
        metis_config::load_encode_gpu_cache().as_ref(),
    );
    enc_body.append(&ui::row(&tr("Encode GPU"), &gpu_dd));

    let probe_btn = gtk::Button::with_label(&tr("Probe GPUs"));
    probe_btn.set_halign(gtk::Align::End);
    probe_btn.set_tooltip_text(Some(&tr(
        "Re-check which codecs each GPU can encode. Runs in a sandboxed helper and \
         briefly wakes a sleeping discrete GPU. The host also probes by itself after \
         a driver or FFmpeg update.",
    )));
    enc_body.append(&ui::row(&tr("GPU capabilities"), &probe_btn));
    let probe_status = gtk::Label::new(None);
    probe_status.set_xalign(0.0);
    probe_status.set_wrap(true);
    probe_status.add_css_class("metis-settings-hint");
    probe_status.set_visible(false);
    enc_body.append(&probe_status);

    let bitrate = gtk::SpinButton::with_range(500.0, 200_000.0, 500.0);
    bitrate.set_digits(0);
    bitrate.set_value(f64::from(cfg.borrow().bitrate_kbps));
    bitrate.set_halign(gtk::Align::End);
    bitrate.set_width_chars(8);
    bitrate.set_tooltip_text(Some(&tr("Target bitrate in kilobits per second.")));
    enc_body.append(&ui::row(&tr("Bitrate (kbps)"), &bitrate));

    let encode_hint = gtk::Label::new(None);
    enc_body.append(&wrapped_readout(&tr("Encode plan"), &encode_hint));
    content.append(&enc_card);

    let (acct_card, acct_body) =
        ui::section_with_icon(&tr("Allowed accounts"), "system-users-symbolic");
    let acct_hint = gtk::Label::new(Some(&tr(
        "Only listed local users may authenticate once PAM sign-in ships. \
         Turning Metis Remote on seeds your current account when the list is empty.",
    )));
    acct_hint.set_xalign(0.0);
    acct_hint.set_wrap(true);
    acct_hint.add_css_class("metis-settings-hint");
    acct_body.append(&acct_hint);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("metis-settings-list");
    acct_body.append(&list);
    content.append(&acct_card);

    let refresh_status = {
        let status = status.clone();
        let encode_hint = encode_hint.clone();
        let fingerprint = fingerprint.clone();
        let conn_addr = conn_addr.clone();
        let fw_status = fw_status.clone();
        let retry_fw = retry_fw.clone();
        let guard_banner = guard_banner.clone();
        let guard_text = guard_text.clone();
        let cfg = cfg.clone();
        Rc::new(move || {
            let c = cfg.borrow();
            match c.auto_disabled_reason.as_deref().filter(|_| !c.enabled) {
                Some(reason) => {
                    guard_text.set_text(&tr(reason));
                    guard_banner.set_visible(true);
                }
                None => guard_banner.set_visible(false),
            }
            if c.enabled && c.lan_only && !c.firewall_applied {
                status.set_text(&tr(
                    "On, but not listening — LAN firewall rules are missing. Use Retry firewall apply.",
                ));
            } else if c.enabled {
                status.set_text(&format!(
                    "{} (UDP {})",
                    tr("Enabled — compositor listens when Metis is on DRM"),
                    c.port
                ));
            } else {
                status.set_text(&tr("Stopped"));
            }
            encode_hint.set_text(&encode_plan_text(
                &c,
                metis_config::load_encode_gpu_cache().as_ref(),
            ));
            conn_addr.set_text(&rudp_connection_address(c.port));
            match metis_config::read_rudp_host_fingerprint() {
                Some(fp) => fingerprint.set_text(&fp),
                None => fingerprint.set_text(&tr(
                    "Not created yet — appears when the Metis Remote host starts on DRM",
                )),
            }
            let (fw_text, show_retry) = rudp_firewall_status_text(&c);
            fw_status.set_text(&fw_text);
            retry_fw.set_visible(show_retry);
        })
    };
    refresh_status();

    let persist: Rc<dyn Fn()> = {
        let cfg = cfg.clone();
        let refresh_status = refresh_status.clone();
        Rc::new(move || {
            let snapshot = cfg.borrow().clone();
            if let Err(err) = metis_config::save_rudp_config(&snapshot) {
                tracing::warn!(%err, "failed to save rudp.json");
                return;
            }
            sync_rudp_firewall(&snapshot);
            // Reload cfg firewall fields after sync.
            *cfg.borrow_mut() = metis_config::load_rudp_config();
            refresh_status();
            runtime::reload_rudp_async();
        })
    };

    // Bitrate spin fires on every step — debounce so we don't thrash reload /
    // encoder reopen while adjusting remotely.
    let persist_encode_debounced: Rc<dyn Fn()> = {
        let persist = persist.clone();
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        Rc::new(move || {
            if let Some(id) = pending.borrow_mut().take() {
                id.remove();
            }
            let persist = persist.clone();
            let pending_for_timeout = pending.clone();
            let pending_store = pending.clone();
            let id = glib::timeout_add_local(std::time::Duration::from_millis(600), move || {
                *pending_for_timeout.borrow_mut() = None;
                persist();
                glib::ControlFlow::Break
            });
            *pending_store.borrow_mut() = Some(id);
        })
    };

    {
        let cfg = cfg.clone();
        let persist = persist.clone();
        guard_dismiss.connect_clicked(move |_| {
            cfg.borrow_mut().auto_disabled_reason = None;
            persist();
        });
    }
    {
        let fingerprint = fingerprint.clone();
        copy_fp.connect_clicked(move |_| {
            let text = fingerprint.text();
            if text.is_empty() || text.contains("Not created") {
                return;
            }
            if let Some(display) = gtk::gdk::Display::default() {
                display.clipboard().set_text(&text);
            }
        });
    }
    {
        let cfg = cfg.clone();
        let status = status.clone();
        connect_viewer.connect_clicked(move |_| {
            let port = cfg.borrow().port;
            let hint = rudp_connection_address(port);
            let (host, port) = crate::remote::parse_connection_hint(&hint);
            let user = std::env::var("USER").ok();
            match crate::remote::open_viewer_rudp(Some(&host), Some(port), user.as_deref()) {
                Ok(()) => status.set_text(&tr("Opening Metis Viewer (Metis Remote)…")),
                Err(err) => {
                    tracing::warn!(%err, "failed to open Metis Viewer for RUDP");
                    status.set_text(&err);
                }
            }
        });
    }
    {
        let cfg = cfg.clone();
        let refresh_status = refresh_status.clone();
        retry_fw.connect_clicked(move |_| {
            let c = cfg.borrow().clone();
            if !c.lan_only {
                return;
            }
            match metis_remote::firewall_rudp_apply() {
                Ok(snap) if snap.applied => {
                    *cfg.borrow_mut() = metis_config::load_rudp_config();
                    // If the user already toggled the host on, ensure we persist
                    // applied state and nudge the compositor to bind.
                    if cfg.borrow().enabled {
                        let _ = metis_config::save_rudp_config(&cfg.borrow());
                        runtime::reload_rudp_async();
                    }
                    refresh_status();
                }
                Ok(_) => {
                    *cfg.borrow_mut() = metis_config::load_rudp_config();
                    refresh_status();
                }
                Err(err) => {
                    tracing::warn!(%err, "rudp firewall apply failed");
                    *cfg.borrow_mut() = metis_config::load_rudp_config();
                    refresh_status();
                }
            }
        });
    }

    {
        let cfg = cfg.clone();
        let persist = persist.clone();
        let toggling = toggling.clone();
        let list = list.clone();
        let enable_sw = enable.clone();
        enable.connect_active_notify(move |sw| {
            if toggling.get() {
                return;
            }
            let on = sw.is_active();
            if on {
                {
                    let mut c = cfg.borrow_mut();
                    let user = std::env::var("USER").unwrap_or_default();
                    c.seed_current_user_if_needed(&user);
                    // Persist allowlist/port before firewall apply; keep host off
                    // until LAN rules succeed when lan_only is on.
                    c.enabled = false;
                }
                if let Err(err) = metis_config::save_rudp_config(&cfg.borrow()) {
                    tracing::warn!(%err, "failed to save rudp.json before enable");
                }
                let lan_only = cfg.borrow().lan_only;
                if lan_only {
                    match metis_remote::firewall_rudp_apply() {
                        Ok(snap) if snap.applied => {
                            *cfg.borrow_mut() = metis_config::load_rudp_config();
                            cfg.borrow_mut().enabled = true;
                            cfg.borrow_mut().firewall_applied = true;
                            if !snap.backend.is_empty() {
                                cfg.borrow_mut().firewall_backend = snap.backend;
                            }
                            cfg.borrow_mut().firewall_last_error = None;
                            let user = std::env::var("USER").unwrap_or_default();
                            cfg.borrow_mut().seed_current_user_if_needed(&user);
                            rebuild_accounts(&list, &cfg, &persist, &toggling);
                            persist();
                        }
                        Ok(snap) => {
                            let err = snap.detail.unwrap_or_else(|| {
                                "firewall apply did not activate LAN rules".into()
                            });
                            tracing::warn!(%err, "rudp firewall apply incomplete — host stays off");
                            *cfg.borrow_mut() = metis_config::load_rudp_config();
                            cfg.borrow_mut().enabled = false;
                            toggling.set(true);
                            enable_sw.set_active(false);
                            toggling.set(false);
                            rebuild_accounts(&list, &cfg, &persist, &toggling);
                            persist();
                        }
                        Err(err) => {
                            tracing::warn!(%err, "rudp firewall apply failed — host stays off");
                            *cfg.borrow_mut() = metis_config::load_rudp_config();
                            cfg.borrow_mut().enabled = false;
                            toggling.set(true);
                            enable_sw.set_active(false);
                            toggling.set(false);
                            rebuild_accounts(&list, &cfg, &persist, &toggling);
                            persist();
                        }
                    }
                    return;
                }
                cfg.borrow_mut().enabled = true;
            } else {
                cfg.borrow_mut().enabled = false;
            }
            rebuild_accounts(&list, &cfg, &persist, &toggling);
            persist();
        });
    }
    {
        let cfg = cfg.clone();
        let persist = persist.clone();
        port.connect_value_changed(move |sp| {
            let v = sp.value().round() as u16;
            cfg.borrow_mut().port = v;
            persist();
        });
    }
    {
        let cfg = cfg.clone();
        let persist = persist.clone();
        let toggling = toggling.clone();
        lan.connect_active_notify(move |sw| {
            if toggling.get() {
                return;
            }
            cfg.borrow_mut().lan_only = sw.is_active();
            persist();
        });
    }
    {
        let cfg = cfg.clone();
        let persist = persist.clone();
        let toggling = toggling.clone();
        unlock_on_auth.connect_active_notify(move |sw| {
            if toggling.get() {
                return;
            }
            cfg.borrow_mut().unlock_session_on_auth = sw.is_active();
            persist();
        });
    }
    {
        let cfg = cfg.clone();
        let persist = persist.clone();
        let toggling = toggling.clone();
        allow_mic.connect_active_notify(move |sw| {
            if toggling.get() {
                return;
            }
            cfg.borrow_mut().allow_mic_uplink = sw.is_active();
            persist();
        });
    }
    {
        let cfg = cfg.clone();
        let persist_encode = persist_encode_debounced.clone();
        let bitrate = bitrate.clone();
        let quality_blurb = quality_blurb.clone();
        quality_dd.connect_selected_notify(move |dd| {
            let q = stream_quality_from_index(dd.selected());
            cfg.borrow_mut().apply_stream_quality(q);
            bitrate.set_value(f64::from(q.bitrate_kbps()));
            quality_blurb.set_text(&stream_quality_blurb(q));
            persist_encode();
        });
    }
    {
        let cfg = cfg.clone();
        let persist_encode = persist_encode_debounced.clone();
        encoder_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().encoder = encoder_backend_from_index(dd.selected());
            persist_encode();
        });
    }
    {
        let cfg = cfg.clone();
        let persist_encode = persist_encode_debounced.clone();
        codec_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().codec = codec_from_index(dd.selected());
            persist_encode();
        });
    }
    {
        let cfg = cfg.clone();
        let persist_encode = persist_encode_debounced.clone();
        let gpu_choices = gpu_choices.clone();
        let gpu_filling = gpu_filling.clone();
        gpu_dd.connect_selected_notify(move |dd| {
            if gpu_filling.get() {
                return;
            }
            let Some(pref) = usize::try_from(dd.selected())
                .ok()
                .and_then(|i| gpu_choices.borrow().get(i).cloned())
            else {
                return;
            };
            if cfg.borrow().encode_gpu != pref {
                cfg.borrow_mut().encode_gpu = pref;
                persist_encode();
            }
        });
    }
    {
        let cfg = cfg.clone();
        let refresh_status = refresh_status.clone();
        let gpu_dd = gpu_dd.clone();
        probe_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            show_probe_status(&probe_status, &tr("Probing GPUs…"), false);
            let btn = btn.clone();
            let cfg = cfg.clone();
            let refresh_status = refresh_status.clone();
            let gpu_dd = gpu_dd.clone();
            let gpu_model = gpu_model.clone();
            let gpu_choices = gpu_choices.clone();
            let gpu_filling = gpu_filling.clone();
            let probe_status = probe_status.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(run_gpu_probe)
                    .await
                    .unwrap_or_else(|_| Err(tr("GPU probe stopped unexpectedly.")));
                let cache = metis_config::load_encode_gpu_cache();
                match (&result, &cache) {
                    (Err(err), _) => show_probe_status(&probe_status, err, true),
                    (Ok(()), Some(cache)) => {
                        let encoders = cache.gpus.iter().filter(|g| g.can_encode()).count();
                        let text = tr("Found {n} GPU(s) that can encode.")
                            .replace("{n}", &encoders.to_string());
                        show_probe_status(&probe_status, &text, false);
                    }
                    (Ok(()), None) => show_probe_status(
                        &probe_status,
                        &tr("The probe finished but wrote no results."),
                        true,
                    ),
                }
                fill_gpu_choices(
                    &gpu_dd,
                    &gpu_model,
                    &gpu_choices,
                    &gpu_filling,
                    &cfg.borrow().encode_gpu,
                    cache.as_ref(),
                );
                refresh_status();
                btn.set_sensitive(true);
            });
        });
    }
    {
        let cfg = cfg.clone();
        let persist_encode = persist_encode_debounced.clone();
        bitrate.connect_value_changed(move |sp| {
            let v = sp.value().round() as u32;
            cfg.borrow_mut().bitrate_kbps = v;
            persist_encode();
        });
    }

    rebuild_accounts(&list, &cfg, &persist, &toggling);

    scroller.upcast()
}

fn stream_quality_index(q: RudpStreamQuality) -> u32 {
    match q {
        RudpStreamQuality::Performance => 0,
        RudpStreamQuality::High => 1,
        RudpStreamQuality::Medium => 2,
        RudpStreamQuality::Low => 3,
    }
}

fn stream_quality_from_index(idx: u32) -> RudpStreamQuality {
    match idx {
        0 => RudpStreamQuality::Performance,
        1 => RudpStreamQuality::High,
        3 => RudpStreamQuality::Low,
        _ => RudpStreamQuality::Medium,
    }
}

fn stream_quality_blurb(q: RudpStreamQuality) -> String {
    match q {
        RudpStreamQuality::Performance => tr(
            "Best for games, CAD, Blender, and fullscreen video — highest bitrate, short keyframe interval.",
        ),
        RudpStreamQuality::High => tr("Sharp everyday desktop and light creative work (~50 Mbps)."),
        RudpStreamQuality::Medium => tr("Balanced day-to-day remote (~25 Mbps). Default."),
        RudpStreamQuality::Low => tr("Weak uplink, battery, or slow iGPU (~8 Mbps)."),
    }
}

fn encoder_backend_index(backend: RudpEncoderBackend) -> u32 {
    match backend {
        RudpEncoderBackend::Auto => 0,
        RudpEncoderBackend::Vaapi => 1,
        RudpEncoderBackend::Nvenc => 2,
        RudpEncoderBackend::Soft => 3,
    }
}

fn encoder_backend_from_index(idx: u32) -> RudpEncoderBackend {
    match idx {
        1 => RudpEncoderBackend::Vaapi,
        2 => RudpEncoderBackend::Nvenc,
        3 => RudpEncoderBackend::Soft,
        _ => RudpEncoderBackend::Auto,
    }
}

fn codec_index(codec: RudpVideoCodec) -> u32 {
    match codec {
        RudpVideoCodec::H264 => 0,
        RudpVideoCodec::Hevc => 1,
        RudpVideoCodec::Av1 => 2,
    }
}

fn codec_from_index(idx: u32) -> RudpVideoCodec {
    match idx {
        1 => RudpVideoCodec::Hevc,
        2 => RudpVideoCodec::Av1,
        _ => RudpVideoCodec::H264,
    }
}

/// Rebuild the Encode GPU choices (Auto / Integrated / Discrete, then every
/// probed GPU that encodes) and select `current`.
fn fill_gpu_choices(
    dd: &gtk::DropDown,
    model: &gtk::StringList,
    choices: &RefCell<Vec<EncodeGpuPreference>>,
    filling: &Cell<bool>,
    current: &EncodeGpuPreference,
    cache: Option<&EncodeGpuCache>,
) {
    let mut list: Vec<(EncodeGpuPreference, String)> = vec![
        (EncodeGpuPreference::Auto, tr("Auto (recommended)")),
        (EncodeGpuPreference::Integrated, tr("Integrated GPU")),
        (EncodeGpuPreference::Discrete, tr("Discrete GPU")),
    ];
    for gpu in cache
        .iter()
        .flat_map(|c| c.gpus.iter())
        .filter(|g| g.can_encode())
    {
        let node = std::path::Path::new(&gpu.node)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| gpu.node.clone());
        list.push((
            EncodeGpuPreference::Node(gpu.node.clone()),
            format!("{} ({node})", gpu.name),
        ));
    }
    if let EncodeGpuPreference::Node(node) = current
        && !list.iter().any(|(p, _)| p == current)
    {
        list.push((current.clone(), format!("{node} ({})", tr("not probed"))));
    }
    let selected = list.iter().position(|(p, _)| p == current).unwrap_or(0);
    let labels: Vec<&str> = list.iter().map(|(_, l)| l.as_str()).collect();
    filling.set(true);
    model.splice(0, model.n_items(), &labels);
    dd.set_selected(u32::try_from(selected).unwrap_or(0));
    *choices.borrow_mut() = list.into_iter().map(|(p, _)| p).collect();
    filling.set(false);
}

fn show_probe_status(label: &gtk::Label, text: &str, error: bool) {
    label.set_text(text);
    if error {
        label.remove_css_class("metis-settings-hint");
        label.add_css_class("metis-settings-error");
    } else {
        label.remove_css_class("metis-settings-error");
        label.add_css_class("metis-settings-hint");
    }
    label.set_visible(true);
}

/// `metis-encode-probe gpus --force` (installed next to Settings, else PATH).
fn run_gpu_probe() -> Result<(), String> {
    let bin = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("metis-encode-probe")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("metis-encode-probe"));
    let output = std::process::Command::new(&bin)
        .args(["gpus", "--force"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|e| {
            tr("Could not run {bin}: {err}")
                .replace("{bin}", &bin.display().to_string())
                .replace("{err}", &e.to_string())
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let last = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    Err(format!("{} {last}", tr("GPU probe failed."))
        .trim()
        .to_string())
}

fn codec_label(codec: RudpVideoCodec) -> String {
    match codec {
        RudpVideoCodec::H264 => tr("H.264"),
        RudpVideoCodec::Hevc => tr("HEVC"),
        RudpVideoCodec::Av1 => tr("AV1"),
    }
}

fn reason_text(reason: EncodeReason) -> String {
    match reason {
        EncodeReason::PreferredCodec => tr("your preferred codec"),
        EncodeReason::H264Fallback => tr("preferred codec unavailable, H.264 instead"),
        EncodeReason::OtherCodec => tr("best codec available"),
        EncodeReason::ZeroCopy => tr("frames go straight to the encoder"),
        EncodeReason::RenderGpu => tr("same GPU that draws the desktop"),
        EncodeReason::SuspendedOnBattery => tr("discrete GPU asleep on battery"),
    }
}

/// "Using <GPU> · <codec> · <zero-copy|one copy> — <why>" from the host's
/// probe cache and the same scoring the host runs; vendor-only text before
/// the first probe.
fn encode_plan_text(cfg: &RudpConfig, cache: Option<&EncodeGpuCache>) -> String {
    let bitrate = format!("{} kbps", cfg.bitrate_kbps);
    if cfg.encoder == RudpEncoderBackend::Soft {
        return format!("{}; {bitrate}", tr("Software encode on the CPU"));
    }
    let Some(cache) = cache else {
        return format!(
            "{}; {bitrate}. {}",
            vendor_plan_text(cfg),
            tr("GPU details appear after the host's first probe, or press Probe GPUs.")
        );
    };
    let suspended: Vec<String> = cache
        .gpus
        .iter()
        .filter(|g| metis_config::gpu_runtime_suspended(&g.node))
        .map(|g| g.node.clone())
        .collect();
    let render_node = cache.render_node.clone().or_else(|| {
        cache
            .gpus
            .iter()
            .find(|g| g.boot_vga)
            .map(|g| g.node.clone())
    });
    let ranking = metis_config::rank_encode_candidates(
        &cache.gpus,
        &EncodeScoreInput {
            backend: cfg.encoder,
            codec: cfg.codec,
            preference: &cfg.encode_gpu,
            render_node: render_node.as_deref(),
            on_battery: metis_config::on_battery_power(),
            suspended: &suspended,
        },
    );
    let Some(best) = ranking.best() else {
        return format!(
            "{}; {bitrate}",
            tr("No GPU encoder found — the host falls back to software H.264")
        );
    };
    let path = match best.path {
        EncodeCopyPath::ZeroCopy => tr("zero-copy"),
        EncodeCopyPath::Upload => tr("one copy"),
    };
    let why: Vec<String> = best.reasons.iter().map(|r| reason_text(*r)).collect();
    let mut text = format!(
        "{} {} · {} · {path} — {}; {bitrate}",
        tr("Using"),
        best.gpu_name,
        codec_label(best.codec),
        why.join(", ")
    );
    if ranking.preference_unmet {
        text = format!(
            "{} {text}",
            tr("The selected GPU can't encode here, so the best available one is used.")
        );
    }
    text
}

fn vendor_plan_text(cfg: &RudpConfig) -> String {
    let backend = match cfg.encoder {
        RudpEncoderBackend::Auto => match metis_config::detect_auto_encoder_backend() {
            RudpEncoderBackend::Nvenc => {
                tr("Auto → NVENC on this machine (NVIDIA render node found)")
            }
            _ => tr("Auto → VAAPI on this machine (no NVIDIA GPU)"),
        },
        RudpEncoderBackend::Vaapi => tr("VAAPI"),
        RudpEncoderBackend::Nvenc => tr("NVENC"),
        RudpEncoderBackend::Soft => tr("Software AV1 (CPU)"),
    };
    let codec = match cfg.codec {
        RudpVideoCodec::H264 => tr("prefer H.264 (VAAPI probes H.264 before HEVC)"),
        RudpVideoCodec::Hevc => tr("prefer HEVC (VAAPI still probes H.264 first)"),
        RudpVideoCodec::Av1 => tr("prefer AV1 (GPU AV1, then CPU AV1, then H.264/HEVC)"),
    };
    format!("{backend}; {codec}")
}

/// Label over a wrapped value (long text that a one-line readout would cut).
fn wrapped_readout(label: &str, value: &gtk::Label) -> gtk::Box {
    let block = gtk::Box::new(gtk::Orientation::Vertical, 4);
    block.add_css_class("metis-settings-row");
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    name.add_css_class("metis-settings-label");
    block.append(&name);
    value.set_xalign(0.0);
    value.set_wrap(true);
    value.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    value.add_css_class("metis-settings-value");
    block.append(value);
    block
}

fn rudp_firewall_status_text(cfg: &RudpConfig) -> (String, bool) {
    if !cfg.lan_only {
        return (tr("LAN only is off — no Metis UDP firewall rules."), false);
    }
    if cfg.firewall_applied {
        let backend = if cfg.firewall_backend.is_empty() {
            "firewall".to_string()
        } else {
            cfg.firewall_backend.clone()
        };
        return (
            format!("{} ({backend})", tr("LAN-only UDP firewall applied")),
            false,
        );
    }
    let detail = cfg.firewall_last_error.clone().unwrap_or_else(|| {
        if cfg.enabled {
            tr("LAN firewall missing — the host will not listen until rules apply.")
        } else {
            tr("Enable Metis Remote to apply LAN-only UDP firewall rules.")
        }
    });
    // Retry when rules are missing (whether or not the host toggle is on).
    (detail, true)
}

fn sync_rudp_firewall(cfg: &RudpConfig) {
    if cfg.enabled && cfg.lan_only {
        if let Err(err) = metis_remote::firewall_rudp_apply() {
            tracing::warn!(%err, "rudp firewall apply failed");
        }
    } else if let Err(err) = metis_remote::firewall_rudp_clear() {
        tracing::warn!(%err, "rudp firewall clear failed");
    }
}

fn readout_row(label: &str, value: &gtk::Label) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("metis-settings-row");
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    name.add_css_class("metis-settings-label");
    row.append(&name);
    // Cap natural width so long status/address text cannot widen the window.
    value.set_ellipsize(gtk::pango::EllipsizeMode::End);
    value.set_hexpand(false);
    value.set_halign(gtk::Align::End);
    value.set_max_width_chars(36);
    row.append(value);
    row
}

fn fingerprint_block(label: &str, value: &gtk::Label) -> gtk::Box {
    let block = gtk::Box::new(gtk::Orientation::Vertical, 4);
    block.add_css_class("metis-settings-row");
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    name.add_css_class("metis-settings-label");
    block.append(&name);
    block.append(value);
    block
}

fn rebuild_accounts(
    list: &gtk::Box,
    cfg: &Rc<RefCell<RudpConfig>>,
    persist: &Rc<dyn Fn()>,
    toggling: &Rc<Cell<bool>>,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }

    let accounts = match metis_remote::list_accounts() {
        Ok(a) => a,
        Err(err) => {
            let err_lbl = gtk::Label::new(Some(&format!(
                "{} ({err})",
                tr("Could not list local users.")
            )));
            err_lbl.set_xalign(0.0);
            err_lbl.add_css_class("metis-settings-hint");
            list.append(&err_lbl);
            return;
        }
    };

    if accounts.is_empty() {
        let empty = gtk::Label::new(Some(&tr("No local users found.")));
        empty.set_xalign(0.0);
        empty.add_css_class("metis-settings-hint");
        list.append(&empty);
        return;
    }

    for acct in accounts {
        list.append(&account_row(acct, cfg, persist, toggling));
    }
}

fn account_row(
    acct: AccountInfo,
    cfg: &Rc<RefCell<RudpConfig>>,
    persist: &Rc<dyn Fn()>,
    toggling: &Rc<Cell<bool>>,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("metis-settings-row");

    let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let title = if acct.display_name.trim().is_empty() || acct.display_name == acct.username {
        acct.username.clone()
    } else {
        format!("{} ({})", acct.display_name, acct.username)
    };
    let name = gtk::Label::new(Some(&title));
    name.set_xalign(0.0);
    name.add_css_class("metis-settings-label");
    col.append(&name);
    if acct.is_current {
        let tag = gtk::Label::new(Some(&tr("Current session")));
        tag.set_xalign(0.0);
        tag.add_css_class("metis-settings-hint");
        col.append(&tag);
    }
    row.append(&col);

    let sw = gtk::Switch::new();
    sw.set_halign(gtk::Align::End);
    sw.set_valign(gtk::Align::Center);
    {
        let allowed = cfg
            .borrow()
            .allowed_users
            .iter()
            .any(|u| u == &acct.username);
        toggling.set(true);
        sw.set_active(allowed);
        toggling.set(false);
    }

    let username = acct.username.clone();
    let cfg = cfg.clone();
    let persist = persist.clone();
    let toggling = toggling.clone();
    sw.connect_active_notify(move |sw| {
        if toggling.get() {
            return;
        }
        let on = sw.is_active();
        {
            let mut c = cfg.borrow_mut();
            if on {
                if !c.allowed_users.iter().any(|u| u == &username) {
                    c.allowed_users.push(username.clone());
                }
            } else {
                // Keep at least one allowed user while the host is enabled.
                if c.enabled
                    && c.allowed_users.len() <= 1
                    && c.allowed_users.iter().any(|u| u == &username)
                {
                    toggling.set(true);
                    sw.set_active(true);
                    toggling.set(false);
                    return;
                }
                c.allowed_users.retain(|u| u != &username);
            }
        }
        persist();
    });
    row.append(&sw);
    row
}

/// Prefer a LAN IPv4 from the RDP remote snapshot helpers, else hostname.
fn rudp_connection_address(port: u16) -> String {
    let snap = crate::remote::load_snapshot();
    let host = snap
        .addresses
        .iter()
        .find(|a| {
            let a = a.as_str();
            !a.starts_with("127.") && !a.contains(':') && !a.is_empty()
        })
        .cloned()
        .unwrap_or_else(|| snap.hostname.clone());
    format!("{host}:{port}")
}
