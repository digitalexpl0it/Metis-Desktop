//! Login-screen network and Bluetooth controls.
//!
//! GDM exposes these in the top-right menu. The Metis greeter talks to
//! NetworkManager and BlueZ with `nmcli` and `bluetoothctl` so a Bluetooth
//! mouse can be recovered and Wi-Fi or Ethernet can be joined before sign-in.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gtk::glib::{self, ControlFlow};
use gtk::prelude::*;
use metis_config::find_system_binary;
use metis_i18n::tr;

/// Top-right network and Bluetooth buttons, matching the power row style.
pub fn status_row() -> gtk::Box {
    recover_bluetooth_on_start();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_halign(gtk::Align::End);
    row.set_valign(gtk::Align::Start);
    row.set_margin_end(28);
    row.set_margin_top(28);
    row.append(&network_button());
    row.append(&bluetooth_button());
    row
}

fn icon_button(candidates: &'static [&'static str], tooltip: &str) -> gtk::MenuButton {
    let button = gtk::MenuButton::new();
    button.add_css_class("metis-greeter-power");
    button.set_always_show_arrow(false);
    button.set_icon_name(first_icon(candidates));
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button
}

fn first_icon(candidates: &'static [&'static str]) -> &'static str {
    let fallback = candidates.first().copied().unwrap_or("image-missing");
    let Some(display) = gtk::gdk::Display::default() else {
        return fallback;
    };
    let theme = gtk::IconTheme::for_display(&display);
    candidates
        .iter()
        .copied()
        .find(|name| theme.has_icon(name))
        .unwrap_or(fallback)
}

fn status_popover() -> gtk::Popover {
    let popover = gtk::Popover::new();
    popover.add_css_class("metis-greeter-status");
    popover.set_has_arrow(true);
    popover.set_autohide(true);
    popover
}

fn scrolled_list(list: &gtk::ListBox) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(168)
        .propagate_natural_height(true)
        .kinetic_scrolling(false)
        .overlay_scrolling(true)
        .child(list)
        .build()
}

fn device_list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_activate_on_single_click(true);
    list.add_css_class("metis-greeter-status-list");
    list
}

fn network_button() -> gtk::MenuButton {
    let button = icon_button(
        &[
            "network-wireless-symbolic",
            "network-wired-symbolic",
            "network-offline-symbolic",
        ],
        &tr("Network"),
    );
    let popover = status_popover();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_size_request(260, -1);
    let title = gtk::Label::new(Some(&tr("Network")));
    title.add_css_class("metis-greeter-device-title");
    title.set_xalign(0.0);
    let summary = gtk::Label::new(Some(&tr("Checking network…")));
    summary.add_css_class("metis-greeter-muted");
    summary.set_wrap(true);
    summary.set_xalign(0.0);
    let list = device_list();
    let password = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .placeholder_text(tr("Wi-Fi password"))
        .visible(false)
        .build();
    let message = gtk::Label::new(None);
    message.set_wrap(true);
    message.set_xalign(0.0);
    message.set_visible(false);
    let refresh = gtk::Button::with_label(&tr("Scan"));
    refresh.add_css_class("metis-greeter-secondary");
    body.append(&title);
    body.append(&summary);
    body.append(&scrolled_list(&list));
    body.append(&password);
    body.append(&message);
    body.append(&refresh);
    popover.set_child(Some(&body));
    button.set_popover(Some(&popover));

    let widgets = NetworkWidgets {
        button: button.clone(),
        summary: summary.clone(),
        list: list.clone(),
        password: password.clone(),
        message: message.clone(),
        pending_ssid: Rc::new(RefCell::new(None::<String>)),
        generation: Rc::new(Cell::new(0)),
    };
    {
        let widgets = widgets.clone();
        popover.connect_show(move |_| refresh_network(&widgets, true));
    }
    {
        let widgets = widgets.clone();
        refresh.connect_clicked(move |_| refresh_network(&widgets, true));
    }
    {
        let widgets = widgets.clone();
        password.connect_activate(move |_| {
            if let Some(ssid) = widgets.pending_ssid.borrow().clone() {
                connect_wifi(&widgets, &ssid);
            }
        });
    }
    {
        let widgets = widgets.clone();
        list.connect_row_activated(move |_, row| activate_network_row(&widgets, row));
    }
    glib::timeout_add_seconds_local(8, {
        let button = button.clone();
        move || {
            refresh_network_icon(&button);
            ControlFlow::Continue
        }
    });
    refresh_network_icon(&button);
    button
}

#[derive(Clone)]
struct NetworkWidgets {
    button: gtk::MenuButton,
    summary: gtk::Label,
    list: gtk::ListBox,
    password: gtk::PasswordEntry,
    message: gtk::Label,
    pending_ssid: Rc<RefCell<Option<String>>>,
    generation: Rc<Cell<u64>>,
}

fn bluetooth_button() -> gtk::MenuButton {
    let button = icon_button(
        &["bluetooth-active-symbolic", "bluetooth-symbolic"],
        &tr("Bluetooth"),
    );
    let popover = status_popover();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.set_size_request(260, -1);
    let title = gtk::Label::new(Some(&tr("Bluetooth")));
    title.add_css_class("metis-greeter-device-title");
    title.set_xalign(0.0);
    let summary = gtk::Label::new(Some(&tr("Checking Bluetooth…")));
    summary.add_css_class("metis-greeter-muted");
    summary.set_wrap(true);
    summary.set_xalign(0.0);
    let power = gtk::Switch::new();
    power.set_halign(gtk::Align::End);
    power.set_sensitive(false);
    let power_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let power_label = gtk::Label::new(Some(&tr("Bluetooth")));
    power_label.set_hexpand(true);
    power_label.set_xalign(0.0);
    power_row.append(&power_label);
    power_row.append(&power);
    let restart = gtk::Button::with_label(&tr("Restart Bluetooth"));
    restart.add_css_class("suggested-action");
    let hint = gtk::Label::new(Some(&tr(
        "If a Bluetooth mouse is missing, restart Bluetooth to reconnect it.",
    )));
    hint.add_css_class("metis-greeter-muted");
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    let list = device_list();
    let message = gtk::Label::new(None);
    message.set_wrap(true);
    message.set_xalign(0.0);
    message.set_visible(false);
    body.append(&title);
    body.append(&summary);
    body.append(&power_row);
    body.append(&restart);
    body.append(&hint);
    body.append(&scrolled_list(&list));
    body.append(&message);
    popover.set_child(Some(&body));
    button.set_popover(Some(&popover));

    let widgets = BluetoothWidgets {
        button: button.clone(),
        summary: summary.clone(),
        power: power.clone(),
        list: list.clone(),
        message: message.clone(),
        updating: Rc::new(Cell::new(false)),
    };
    {
        let widgets = widgets.clone();
        popover.connect_show(move |_| refresh_bluetooth(&widgets));
    }
    {
        let widgets = widgets.clone();
        power.connect_active_notify(move |switch| {
            if widgets.updating.get() || !switch.is_sensitive() {
                return;
            }
            set_bluetooth_powered(&widgets, switch.is_active());
        });
    }
    {
        let widgets = widgets.clone();
        restart.connect_clicked(move |_| restart_bluetooth(&widgets));
    }
    {
        let widgets = widgets.clone();
        list.connect_row_activated(move |_, row| {
            let mac = row.widget_name();
            if !mac.is_empty() {
                connect_bluetooth(&widgets, mac.as_str());
            }
        });
    }
    glib::timeout_add_seconds_local(8, {
        let button = button.clone();
        move || {
            refresh_bluetooth_icon(&button);
            ControlFlow::Continue
        }
    });
    refresh_bluetooth_icon(&button);
    button
}

#[derive(Clone)]
struct BluetoothWidgets {
    button: gtk::MenuButton,
    summary: gtk::Label,
    power: gtk::Switch,
    list: gtk::ListBox,
    message: gtk::Label,
    updating: Rc<Cell<bool>>,
}

fn recover_bluetooth_on_start() {
    spawn_job(
        || {
            if bluetooth_powered().unwrap_or(false) {
                reconnect_disconnected_devices();
            } else {
                let _ = unblock_bluetooth();
                let _ = bluetooth_power(true);
                thread::sleep(Duration::from_millis(800));
                reconnect_disconnected_devices();
            }
        },
        |_| {},
    );
}

fn refresh_network_icon(button: &gtk::MenuButton) {
    let button = button.clone();
    spawn_job(network_kind, move |kind| {
        let icon = match kind {
            NetworkKind::Wifi => "network-wireless-symbolic",
            NetworkKind::Wired => "network-wired-symbolic",
            NetworkKind::Offline => "network-offline-symbolic",
        };
        button.set_icon_name(icon);
    });
}

fn refresh_bluetooth_icon(button: &gtk::MenuButton) {
    let button = button.clone();
    spawn_job(
        || bluetooth_powered().unwrap_or(false),
        move |powered| {
            let icon = if powered {
                "bluetooth-active-symbolic"
            } else {
                "bluetooth-symbolic"
            };
            button.set_icon_name(icon);
        },
    );
}

fn refresh_network(widgets: &NetworkWidgets, scan: bool) {
    widgets.message.set_visible(false);
    if widgets.pending_ssid.borrow().is_none() {
        widgets.summary.set_text(&tr("Looking up networks…"));
    }
    let generation = widgets.generation.get().wrapping_add(1);
    widgets.generation.set(generation);
    let widgets = widgets.clone();
    spawn_job(
        move || network_snapshot(scan),
        move |snapshot| {
            if widgets.generation.get() != generation {
                return;
            }
            apply_network(&widgets, snapshot);
        },
    );
}

fn apply_network(widgets: &NetworkWidgets, snapshot: Result<NetworkSnapshot, String>) {
    if widgets.pending_ssid.borrow().is_some() && widgets.password.is_visible() {
        return;
    }
    clear_list(&widgets.list);
    match snapshot {
        Ok(snapshot) => {
            refresh_network_icon(&widgets.button);
            widgets.summary.set_text(&snapshot.summary);
            for wired in snapshot.wired {
                let row = status_row_widget(&wired.label, None, wired.connected);
                if !wired.connected {
                    row.set_widget_name(&format!("wired:{}", wired.device));
                    row.set_activatable(true);
                }
                widgets.list.append(&row);
            }
            for wifi in snapshot.wifi {
                let row = status_row_widget(&wifi.label, Some(&wifi.detail), wifi.in_use);
                if wifi.in_use {
                    row.add_css_class("metis-greeter-status-connected");
                } else {
                    row.set_widget_name(&format!(
                        "wifi:{}:{}",
                        if wifi.secure { "1" } else { "0" },
                        wifi.ssid
                    ));
                    row.set_activatable(true);
                }
                widgets.list.append(&row);
            }
        }
        Err(err) => {
            widgets
                .summary
                .set_text(&tr("Network controls are unavailable."));
            show_error(&widgets.message, &err);
        }
    }
}

fn activate_network_row(widgets: &NetworkWidgets, row: &gtk::ListBoxRow) {
    let name = row.widget_name();
    if let Some(device) = name.strip_prefix("wired:") {
        connect_wired(widgets, device);
        return;
    }
    let Some(rest) = name.strip_prefix("wifi:") else {
        return;
    };
    let Some((secure, ssid)) = rest.split_once(':') else {
        return;
    };
    if secure == "1" {
        widgets
            .generation
            .set(widgets.generation.get().wrapping_add(1));
        *widgets.pending_ssid.borrow_mut() = Some(ssid.to_string());
        widgets.password.set_visible(true);
        widgets.password.grab_focus();
        widgets.message.remove_css_class("metis-greeter-error");
        widgets
            .message
            .set_text(&tr("Password for %1").replace("%1", ssid));
        widgets.message.set_visible(true);
        return;
    }
    connect_wifi(widgets, ssid);
}

fn connect_wifi(widgets: &NetworkWidgets, ssid: &str) {
    widgets.message.set_visible(false);
    widgets
        .summary
        .set_text(&tr("Connecting to %1…").replace("%1", ssid));
    let password = widgets.password.text().to_string();
    widgets.password.set_text("");
    widgets.password.set_visible(false);
    *widgets.pending_ssid.borrow_mut() = None;
    let ssid = ssid.to_string();
    let widgets = widgets.clone();
    spawn_job(
        move || wifi_connect(&ssid, password.trim()),
        move |result| {
            if let Err(err) = result {
                show_error(&widgets.message, &err);
            }
            refresh_network(&widgets, false);
        },
    );
}

fn connect_wired(widgets: &NetworkWidgets, device: &str) {
    widgets
        .summary
        .set_text(&tr("Connecting to %1…").replace("%1", device));
    let device = device.to_string();
    let widgets = widgets.clone();
    spawn_job(
        move || run_nmcli(&["device", "connect", &device]).map(|_| ()),
        move |result| {
            if let Err(err) = result {
                show_error(&widgets.message, &err);
            }
            refresh_network(&widgets, false);
        },
    );
}

fn refresh_bluetooth(widgets: &BluetoothWidgets) {
    widgets.message.set_visible(false);
    let widgets = widgets.clone();
    spawn_job(bluetooth_snapshot, move |snapshot| {
        apply_bluetooth(&widgets, snapshot)
    });
}

fn apply_bluetooth(widgets: &BluetoothWidgets, snapshot: Result<BluetoothSnapshot, String>) {
    clear_list(&widgets.list);
    match snapshot {
        Ok(snapshot) => {
            refresh_bluetooth_icon(&widgets.button);
            widgets.updating.set(true);
            widgets.power.set_sensitive(true);
            widgets.power.set_active(snapshot.powered);
            widgets.updating.set(false);
            widgets.summary.set_text(&snapshot.summary);
            widgets.list.set_visible(!snapshot.devices.is_empty());
            for device in snapshot.devices {
                let row = status_row_widget(&device.label, None, device.connected);
                if device.connected {
                    row.add_css_class("metis-greeter-status-connected");
                } else {
                    row.set_widget_name(&device.mac);
                    row.set_activatable(true);
                }
                widgets.list.append(&row);
            }
        }
        Err(err) => {
            widgets.updating.set(true);
            widgets.power.set_sensitive(false);
            widgets.updating.set(false);
            widgets
                .summary
                .set_text(&tr("Bluetooth controls are unavailable."));
            show_error(&widgets.message, &err);
        }
    }
}

fn set_bluetooth_powered(widgets: &BluetoothWidgets, on: bool) {
    widgets.power.set_sensitive(false);
    let widgets = widgets.clone();
    spawn_job(
        move || -> Result<(), String> {
            if on {
                let _ = unblock_bluetooth();
            }
            bluetooth_power(on)?;
            if on {
                thread::sleep(Duration::from_millis(600));
                reconnect_disconnected_devices();
            }
            Ok(())
        },
        move |result| {
            if let Err(err) = result {
                show_error(&widgets.message, &err);
            }
            refresh_bluetooth(&widgets);
        },
    );
}

fn restart_bluetooth(widgets: &BluetoothWidgets) {
    widgets.summary.set_text(&tr("Restarting Bluetooth…"));
    widgets.power.set_sensitive(false);
    let widgets = widgets.clone();
    spawn_job(
        || -> Result<(), String> {
            bluetooth_power(false)?;
            thread::sleep(Duration::from_millis(600));
            let _ = unblock_bluetooth();
            bluetooth_power(true)?;
            thread::sleep(Duration::from_millis(800));
            reconnect_disconnected_devices();
            Ok(())
        },
        move |result| {
            if let Err(err) = result {
                show_error(&widgets.message, &err);
            }
            refresh_bluetooth(&widgets);
        },
    );
}

fn connect_bluetooth(widgets: &BluetoothWidgets, mac: &str) {
    let mac = mac.to_string();
    let widgets = widgets.clone();
    spawn_job(
        move || run_bluetoothctl_wait(&["connect", &mac]).map(|_| ()),
        move |result| {
            if let Err(err) = result {
                show_error(&widgets.message, &err);
            }
            refresh_bluetooth(&widgets);
        },
    );
}

fn status_row_widget(title: &str, detail: Option<&str>, connected: bool) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_activatable(!connected);
    row.set_selectable(false);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let text = gtk::Label::new(Some(title));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    line.append(&text);
    if let Some(detail) = detail {
        let meta = gtk::Label::new(Some(detail));
        meta.add_css_class("metis-greeter-muted");
        meta.set_xalign(1.0);
        line.append(&meta);
    }
    row.set_child(Some(&line));
    row
}

fn clear_list(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn show_error(label: &gtk::Label, err: &str) {
    label.set_text(err);
    label.add_css_class("metis-greeter-error");
    label.set_visible(true);
}

fn spawn_job<T, W, D>(work: W, done: D)
where
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
    D: FnOnce(T) + 'static,
{
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
    });
    let done = RefCell::new(Some(done));
    glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
        Ok(value) => {
            if let Some(done) = done.borrow_mut().take() {
                done(value);
            }
            ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => ControlFlow::Break,
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkKind {
    Wifi,
    Wired,
    Offline,
}

struct NetworkSnapshot {
    summary: String,
    wired: Vec<WiredRow>,
    wifi: Vec<WifiRow>,
}

struct WiredRow {
    device: String,
    label: String,
    connected: bool,
}

struct WifiRow {
    ssid: String,
    label: String,
    detail: String,
    secure: bool,
    in_use: bool,
}

struct BluetoothSnapshot {
    powered: bool,
    summary: String,
    devices: Vec<BluetoothRow>,
}

struct BluetoothRow {
    mac: String,
    label: String,
    connected: bool,
}

fn network_kind() -> NetworkKind {
    let Ok(text) = run_nmcli(&["-t", "-f", "TYPE,STATE", "device", "status"]) else {
        return NetworkKind::Offline;
    };
    let mut wired = false;
    for line in text.lines() {
        let cols = split_nmcli(line);
        if cols.len() < 2 || cols[1] != "connected" {
            continue;
        }
        if cols[0] == "wifi" {
            return NetworkKind::Wifi;
        }
        if cols[0] == "ethernet" {
            wired = true;
        }
    }
    if wired {
        NetworkKind::Wired
    } else {
        NetworkKind::Offline
    }
}

fn network_snapshot(scan: bool) -> Result<NetworkSnapshot, String> {
    if scan {
        let _ = run_nmcli(&["device", "wifi", "rescan"]);
    }
    let devices = run_nmcli(&[
        "-t",
        "-f",
        "DEVICE,TYPE,STATE,CONNECTION",
        "device",
        "status",
    ])?;
    let mut wired = Vec::new();
    let mut ethernet_connected = false;
    let mut wifi_connected = false;
    for line in devices.lines() {
        let cols = split_nmcli(line);
        if cols.len() < 4 {
            continue;
        }
        if cols[1] == "ethernet" && cols[2] != "unavailable" && cols[2] != "unmanaged" {
            let connected = cols[2] == "connected";
            ethernet_connected |= connected;
            wired.push(WiredRow {
                device: cols[0].clone(),
                label: if connected {
                    tr("%1 · Connected").replace("%1", &cols[0])
                } else {
                    tr("Connect %1").replace("%1", &cols[0])
                },
                connected,
            });
        }
        if cols[1] == "wifi" && cols[2] == "connected" {
            wifi_connected = true;
        }
    }
    let wifi = wifi_rows()?;
    let connected_ssid = wifi
        .iter()
        .find(|row| row.in_use)
        .map(|row| row.ssid.clone());
    let summary = if let Some(ssid) = connected_ssid {
        tr("Connected to %1").replace("%1", &ssid)
    } else if wifi_connected {
        tr("Wi-Fi connected")
    } else if ethernet_connected {
        tr("Ethernet connected")
    } else {
        tr("Offline")
    };
    Ok(NetworkSnapshot {
        summary,
        wired,
        wifi,
    })
}

fn wifi_rows() -> Result<Vec<WifiRow>, String> {
    let list = run_nmcli(&[
        "-t",
        "-f",
        "SSID,SIGNAL,SECURITY,IN-USE",
        "device",
        "wifi",
        "list",
    ])?;
    Ok(dedupe_wifi(&list))
}

fn dedupe_wifi(list: &str) -> Vec<WifiRow> {
    let mut best: HashMap<String, WifiRow> = HashMap::new();
    for line in list.lines() {
        let cols = split_nmcli(line);
        if cols.len() < 4 || cols[0].is_empty() {
            continue;
        }
        let signal = cols[1].parse::<u32>().unwrap_or(0);
        let in_use = cols[3].trim() == "*";
        let secure = !cols[2].is_empty() && cols[2] != "--";
        let row = WifiRow {
            ssid: cols[0].clone(),
            label: cols[0].clone(),
            detail: if in_use {
                tr("Connected")
            } else {
                format!("{signal}%")
            },
            secure,
            in_use,
        };
        match best.get(&row.ssid) {
            Some(existing) if existing.in_use || (!row.in_use && signal_of(existing) >= signal) => {
                if row.in_use && !existing.in_use {
                    best.insert(row.ssid.clone(), row);
                }
            }
            _ => {
                best.insert(row.ssid.clone(), row);
            }
        }
    }
    let mut rows: Vec<WifiRow> = best.into_values().collect();
    rows.sort_by(|a, b| {
        b.in_use
            .cmp(&a.in_use)
            .then_with(|| signal_of(b).cmp(&signal_of(a)))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    rows
}

fn signal_of(row: &WifiRow) -> u32 {
    row.detail.trim_end_matches('%').parse().unwrap_or(0)
}

fn wifi_connect(ssid: &str, password: &str) -> Result<(), String> {
    if password.is_empty() {
        run_nmcli(&["device", "wifi", "connect", ssid]).map(|_| ())
    } else {
        run_nmcli(&["device", "wifi", "connect", ssid, "password", password]).map(|_| ())
    }
}

fn bluetooth_powered() -> Result<bool, String> {
    Ok(parse_powered(&run_bluetoothctl(&["show"])?))
}

fn parse_powered(text: &str) -> bool {
    strip_ansi(text)
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("Powered: yes"))
}

fn bluetooth_power(on: bool) -> Result<(), String> {
    run_bluetoothctl(&["power", if on { "on" } else { "off" }]).map(|_| ())
}

fn unblock_bluetooth() -> Result<(), String> {
    run_tool("rfkill", &["unblock", "bluetooth"]).map(|_| ())
}

fn bluetooth_snapshot() -> Result<BluetoothSnapshot, String> {
    let powered = bluetooth_powered()?;
    let connected = device_set(&run_bluetoothctl(&["devices", "Connected"]).unwrap_or_default());
    let paired = parse_devices(&run_bluetoothctl(&["devices", "Paired"]).unwrap_or_default());
    let mut devices: Vec<BluetoothRow> = paired
        .into_iter()
        .map(|(mac, name)| {
            let connected = connected.iter().any(|item| item == &mac);
            BluetoothRow {
                label: if connected {
                    tr("%1 · Connected").replace("%1", &name)
                } else {
                    tr("Connect %1").replace("%1", &name)
                },
                mac,
                connected,
            }
        })
        .collect();
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| a.label.cmp(&b.label))
    });
    let summary = if powered {
        tr("Bluetooth is on")
    } else {
        tr("Bluetooth is off")
    };
    Ok(BluetoothSnapshot {
        powered,
        summary,
        devices,
    })
}

fn reconnect_disconnected_devices() {
    let connected = device_set(&run_bluetoothctl(&["devices", "Connected"]).unwrap_or_default());
    let paired = parse_devices(&run_bluetoothctl(&["devices", "Paired"]).unwrap_or_default());
    for (mac, _) in paired {
        if connected.iter().any(|item| item == &mac) {
            continue;
        }
        let _ = run_bluetoothctl_wait(&["connect", &mac]);
    }
}

fn parse_devices(text: &str) -> Vec<(String, String)> {
    strip_ansi(text)
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("Device ")?;
            let (mac, name) = rest.split_once(' ')?;
            Some((mac.to_string(), name.to_string()))
        })
        .collect()
}

fn device_set(text: &str) -> Vec<String> {
    parse_devices(text)
        .into_iter()
        .map(|(mac, _)| mac)
        .collect()
}

fn run_nmcli(args: &[&str]) -> Result<String, String> {
    let mut all = Vec::with_capacity(args.len() + 2);
    all.push("--wait");
    all.push("15");
    all.extend_from_slice(args);
    run_tool("nmcli", &all)
}

fn run_bluetoothctl(args: &[&str]) -> Result<String, String> {
    run_tool("bluetoothctl", args)
}

fn run_bluetoothctl_wait(args: &[&str]) -> Result<String, String> {
    let mut all = Vec::with_capacity(args.len() + 2);
    all.push("--timeout");
    all.push("12");
    all.extend_from_slice(args);
    run_tool("bluetoothctl", &all)
}

fn run_tool(name: &str, args: &[&str]) -> Result<String, String> {
    let Some(bin) = find_system_binary(name) else {
        return Err(format!("{name} is not installed"));
    };
    let output = Command::new(bin)
        .args(args)
        .output()
        .map_err(|err| format!("{name} failed: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let msg = err.trim();
        if !msg.is_empty() {
            Err(msg.to_string())
        } else if !stdout.trim().is_empty() {
            Err(stdout.trim().to_string())
        } else {
            Err(format!("{name} exited {}", output.status))
        }
    }
}

/// Split an `nmcli -t` line on unescaped colons.
fn split_nmcli(line: &str) -> Vec<String> {
    let mut cols = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if ch == ':' {
            cols.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    cols.push(current);
    cols
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nmcli_splits_escaped_colons() {
        assert_eq!(
            split_nmcli(r"Cafe\:Wifi:80:WPA2:*"),
            vec!["Cafe:Wifi", "80", "WPA2", "*"]
        );
    }

    #[test]
    fn bluetooth_device_lines_parse() {
        let rows = parse_devices("Device DB:AA:00:9C:FE:85 MX Anywhere 2S\n");
        assert_eq!(
            rows,
            vec![("DB:AA:00:9C:FE:85".into(), "MX Anywhere 2S".into())]
        );
    }

    #[test]
    fn powered_line_is_detected() {
        assert!(parse_powered("Controller x\n\tPowered: yes\n"));
        assert!(!parse_powered("Controller x\n\tPowered: no\n"));
    }

    #[test]
    fn wifi_list_keeps_connected_ssid_first() {
        let rows = dedupe_wifi("rose:72:WPA2:\nrose:75:WPA2:*\nCafe:40:WPA2:\n");
        assert_eq!(rows[0].ssid, "rose");
        assert!(rows[0].in_use);
        assert_eq!(rows[0].detail, "Connected");
        assert_eq!(rows.len(), 2);
    }
}
