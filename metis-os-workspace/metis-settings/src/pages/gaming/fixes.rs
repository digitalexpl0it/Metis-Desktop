//! Game fixes: per-game Steam fix presets delivered by the `metis-game-run`
//! launch option (and Metis-spawned Steam launches).

use std::collections::HashMap;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use metis_config::{
    InstalledGame, LaunchOptionStatus, STEAM_FIX_PRESETS, SteamFlavor, SteamLaunchPreset,
    load_gaming_config, save_gaming_config, suggested_steam_fix_preset,
};
use metis_i18n::tr;

use crate::ui;

/// Everything the card shows that needs file IO (read off the GTK thread).
struct Snapshot {
    games: Vec<InstalledGame>,
    statuses: HashMap<u32, LaunchOptionStatus>,
    steam_running: bool,
    launch_options: Vec<(SteamFlavor, Option<String>)>,
}

fn load_snapshot(app_ids: Vec<u32>) -> Snapshot {
    let games = metis_config::installed_games();
    let mut ids = app_ids;
    ids.extend(
        games
            .iter()
            .filter(|g| suggested_steam_fix_preset(g.app_id).is_some())
            .map(|g| g.app_id),
    );
    ids.sort_unstable();
    ids.dedup();
    let statuses = ids
        .into_iter()
        .map(|id| (id, metis_config::launch_option_status(id)))
        .collect();
    let launch_options = metis_config::target_flavors()
        .into_iter()
        .map(|f| (f, metis_config::wrapper_launch_option(f)))
        .collect();
    Snapshot {
        games,
        statuses,
        steam_running: metis_config::steam_running(),
        launch_options,
    }
}

pub(crate) struct FixesCard {
    launch_box: gtk::Box,
    steam_banner: gtk::Label,
    list: gtk::Box,
    status: gtk::Label,
    games: std::cell::RefCell<Vec<InstalledGame>>,
}

/// Build the "Game fixes" card. Loads its data in the background.
pub(crate) fn build_fixes_card() -> gtk::Box {
    let (card, body) = ui::section_with_icon(&tr("Game fixes"), "applications-games-symbolic");
    let hint = gtk::Label::new(Some(&tr(
        "Packaged fixes for specific games. Add the Metis launch option to a game once \
         (copy it into Steam → Properties → Launch Options, or use Apply to Steam while \
         Steam is closed). After that, changes here apply at the next launch, whether you \
         start the game from Steam or from Metis.",
    )));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("metis-settings-hint");
    body.append(&hint);

    let launch_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    launch_box.set_margin_start(16);
    launch_box.set_margin_end(16);
    launch_box.set_margin_bottom(8);
    body.append(&launch_box);

    let steam_banner = gtk::Label::new(Some(&tr(
        "Steam is running. Quit Steam to use Apply to Steam or Remove from Steam.",
    )));
    steam_banner.set_wrap(true);
    steam_banner.set_xalign(0.0);
    steam_banner.add_css_class("metis-settings-hint");
    steam_banner.set_visible(false);
    body.append(&steam_banner);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list.add_css_class("metis-settings-list");
    body.append(&list);

    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    status.set_margin_start(16);
    status.set_margin_end(16);
    status.set_visible(false);
    body.append(&status);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_margin_top(8);
    actions.set_margin_start(16);
    actions.set_margin_bottom(12);
    let add_btn = gtk::Button::with_label(&tr("Add game…"));
    add_btn.add_css_class("metis-settings-secondary");
    let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some(&tr("Rescan Steam games")));
    refresh_btn.add_css_class("flat");
    actions.append(&add_btn);
    actions.append(&refresh_btn);
    body.append(&actions);

    let state = Rc::new(FixesCard {
        launch_box,
        steam_banner,
        list,
        status,
        games: std::cell::RefCell::new(Vec::new()),
    });

    let placeholder = gtk::Label::new(Some(&tr("Looking for Steam games…")));
    placeholder.set_xalign(0.0);
    placeholder.add_css_class("metis-settings-hint");
    state.list.append(&placeholder);

    {
        let state = state.clone();
        add_btn.connect_clicked(move |btn| {
            let Some(parent) = btn.root().and_then(|r| r.downcast::<gtk::Window>().ok()) else {
                return;
            };
            show_add_game_dialog(&parent, state.clone());
        });
    }
    {
        let state = state.clone();
        refresh_btn.connect_clicked(move |_| refresh(&state));
    }
    {
        let state = state.clone();
        card.connect_map(move |_| refresh(&state));
    }
    card
}

/// Reload Steam state in the background, then rebuild the card.
fn refresh(state: &Rc<FixesCard>) {
    let ids: Vec<u32> = load_gaming_config()
        .steam_launch_presets
        .iter()
        .map(|p| p.steam_app_id)
        .collect();
    let state = state.clone();
    glib::spawn_future_local(async move {
        match gio::spawn_blocking(move || load_snapshot(ids)).await {
            Ok(snapshot) => rebuild(&state, snapshot),
            Err(_) => show_status(&state, &tr("Could not read Steam data."), true),
        }
    });
}

fn show_status(state: &FixesCard, text: &str, error: bool) {
    state.status.set_text(text);
    if error {
        state.status.remove_css_class("metis-settings-hint");
        state.status.add_css_class("metis-settings-error");
    } else {
        state.status.remove_css_class("metis-settings-error");
        state.status.add_css_class("metis-settings-hint");
    }
    state.status.set_visible(!text.is_empty());
}

fn game_name(games: &[InstalledGame], app_id: u32) -> String {
    games
        .iter()
        .find(|g| g.app_id == app_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| tr("Steam app {id}").replace("{id}", &app_id.to_string()))
}

fn rebuild(state: &Rc<FixesCard>, snap: Snapshot) {
    // Launch option(s) to copy.
    while let Some(child) = state.launch_box.first_child() {
        state.launch_box.remove(&child);
    }
    let multiple = snap.launch_options.len() > 1;
    for (flavor, option) in &snap.launch_options {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        if multiple {
            let which = gtk::Label::new(Some(&match flavor {
                SteamFlavor::Native => tr("Steam"),
                SteamFlavor::Flatpak => tr("Flatpak Steam"),
            }));
            which.add_css_class("metis-settings-hint");
            row.append(&which);
        }
        let Some(option) = option.clone() else {
            let err = gtk::Label::new(Some(&tr(
                "The wrapper path contains characters Steam cannot handle.",
            )));
            err.add_css_class("metis-settings-error");
            row.append(&err);
            state.launch_box.append(&row);
            continue;
        };
        let code = gtk::Label::new(Some(&option));
        code.add_css_class("metis-settings-code");
        code.set_selectable(true);
        code.set_hexpand(true);
        code.set_xalign(0.0);
        code.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        code.set_tooltip_text(Some(&option));
        row.append(&code);
        let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
        copy.set_tooltip_text(Some(&tr("Copy launch option")));
        copy.set_valign(gtk::Align::Center);
        {
            let state = state.clone();
            copy.connect_clicked(move |btn| {
                btn.clipboard().set_text(&option);
                show_status(&state, &tr("Launch option copied."), false);
            });
        }
        row.append(&copy);
        state.launch_box.append(&row);
    }

    state.steam_banner.set_visible(snap.steam_running);
    state.games.replace(snap.games.clone());

    while let Some(child) = state.list.first_child() {
        state.list.remove(&child);
    }
    let cfg = load_gaming_config();
    for preset in &cfg.steam_launch_presets {
        let status = snap
            .statuses
            .get(&preset.steam_app_id)
            .copied()
            .unwrap_or(LaunchOptionStatus::Unknown);
        let row = configured_row(state, &snap.games, preset, status, snap.steam_running);
        state.list.append(&row);
    }
    let suggestions: Vec<&InstalledGame> = snap
        .games
        .iter()
        .filter(|g| suggested_steam_fix_preset(g.app_id).is_some())
        .filter(|g| {
            !cfg.steam_launch_presets
                .iter()
                .any(|p| p.steam_app_id == g.app_id)
        })
        .collect();
    for game in suggestions {
        state.list.append(&suggestion_row(state, game));
    }
    if state.list.first_child().is_none() {
        let empty = gtk::Label::new(Some(&tr(
            "No game fixes yet. Installed games with a packaged fix are suggested here.",
        )));
        empty.set_wrap(true);
        empty.set_xalign(0.0);
        empty.add_css_class("metis-settings-hint");
        state.list.append(&empty);
    }
}

fn status_badge(status: LaunchOptionStatus) -> Option<gtk::Label> {
    let (text, class, tip) = match status {
        LaunchOptionStatus::Active => (
            tr("Launch option set"),
            "success",
            tr("Steam launches this game through metis-game-run."),
        ),
        LaunchOptionStatus::NotSet => (
            tr("Launch option missing"),
            "muted",
            tr("Only launches from Metis get the fix until the launch option is added."),
        ),
        LaunchOptionStatus::Unknown => return None,
    };
    let badge = gtk::Label::new(Some(&text));
    badge.add_css_class("metis-settings-badge");
    badge.add_css_class(class);
    badge.set_tooltip_text(Some(&tip));
    badge.set_valign(gtk::Align::Center);
    Some(badge)
}

fn preset_dropdown(selected_id: &str) -> gtk::DropDown {
    let labels: Vec<String> = STEAM_FIX_PRESETS.iter().map(|p| tr(p.label)).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let dd = gtk::DropDown::from_strings(&refs);
    let idx = STEAM_FIX_PRESETS
        .iter()
        .position(|p| p.id == selected_id)
        .unwrap_or(0);
    dd.set_selected(u32::try_from(idx).unwrap_or(0));
    dd.set_valign(gtk::Align::Center);
    dd
}

fn preset_id_at(index: u32) -> Option<&'static str> {
    STEAM_FIX_PRESETS.get(index as usize).map(|p| p.id)
}

/// Load, change and save the preset list; reloads gaming config and the
/// wrapper presets on success.
fn save_presets(state: &FixesCard, mutate: impl FnOnce(&mut Vec<SteamLaunchPreset>)) -> bool {
    let mut cfg = load_gaming_config();
    mutate(&mut cfg.steam_launch_presets);
    match save_gaming_config(&cfg) {
        Ok(()) => {
            crate::runtime::reload_gaming_async();
            true
        }
        Err(err) => {
            show_status(
                state,
                &tr("Could not save gaming.json: {err}").replace("{err}", &err.to_string()),
                true,
            );
            false
        }
    }
}

fn configured_row(
    state: &Rc<FixesCard>,
    games: &[InstalledGame],
    preset: &SteamLaunchPreset,
    status: LaunchOptionStatus,
    steam_running: bool,
) -> gtk::Box {
    let app_id = preset.steam_app_id;
    let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
    row.add_css_class("metis-settings-row");

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    let title = gtk::Label::new(Some(&game_name(games, app_id)));
    title.set_xalign(0.0);
    title.add_css_class("heading");
    let detail = metis_config::steam_fix_preset(&preset.preset)
        .map(|p| tr(p.description))
        .unwrap_or_default();
    let sub = gtk::Label::new(Some(&detail));
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    sub.add_css_class("metis-settings-hint");
    text.append(&title);
    text.append(&sub);
    top.append(&text);
    if let Some(badge) = status_badge(status) {
        top.append(&badge);
    }
    let enable = gtk::Switch::new();
    enable.set_active(preset.enabled);
    enable.set_valign(gtk::Align::Center);
    enable.set_tooltip_text(Some(&tr("Apply this fix")));
    top.append(&enable);
    row.append(&top);

    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let dd = preset_dropdown(&preset.preset);
    controls.append(&dd);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    controls.append(&spacer);

    let apply = gtk::Button::with_label(&tr("Apply to Steam"));
    apply.add_css_class("suggested-action");
    apply.set_visible(status != LaunchOptionStatus::Active);
    let remove_steam = gtk::Button::with_label(&tr("Remove from Steam"));
    remove_steam.add_css_class("metis-settings-secondary");
    remove_steam.set_visible(status == LaunchOptionStatus::Active);
    for btn in [&apply, &remove_steam] {
        btn.set_sensitive(!steam_running);
        if steam_running {
            btn.set_tooltip_text(Some(&tr(
                "Quit Steam first; it overwrites launch options on exit.",
            )));
        }
    }
    let delete = gtk::Button::from_icon_name("user-trash-symbolic");
    delete.set_tooltip_text(Some(&tr("Remove fix")));
    delete.add_css_class("flat");
    controls.append(&apply);
    controls.append(&remove_steam);
    controls.append(&delete);
    row.append(&controls);

    {
        let state = state.clone();
        enable.connect_active_notify(move |sw| {
            let on = sw.is_active();
            save_presets(&state, |list| {
                if let Some(p) = list.iter_mut().find(|p| p.steam_app_id == app_id) {
                    p.enabled = on;
                }
            });
        });
    }
    {
        let state = state.clone();
        dd.connect_selected_notify(move |dd| {
            let Some(id) = preset_id_at(dd.selected()) else {
                return;
            };
            if save_presets(&state, |list| {
                if let Some(p) = list.iter_mut().find(|p| p.steam_app_id == app_id) {
                    p.preset = id.to_string();
                }
            }) {
                refresh(&state);
            }
        });
    }
    {
        let state = state.clone();
        delete.connect_clicked(move |_| {
            if save_presets(&state, |list| list.retain(|p| p.steam_app_id != app_id)) {
                show_status(
                    &state,
                    &tr("Fix removed. The Steam launch option stays until you remove it from Steam."),
                    false,
                );
                refresh(&state);
            }
        });
    }
    {
        let state = state.clone();
        apply.connect_clicked(move |btn| run_steam_edit(&state, btn, app_id, true));
    }
    {
        let state = state.clone();
        remove_steam.connect_clicked(move |btn| run_steam_edit(&state, btn, app_id, false));
    }
    row
}

fn suggestion_row(state: &Rc<FixesCard>, game: &InstalledGame) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.add_css_class("metis-settings-row");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    let title = gtk::Label::new(Some(&game.name));
    title.set_xalign(0.0);
    title.add_css_class("heading");
    let preset = suggested_steam_fix_preset(game.app_id);
    let sub = gtk::Label::new(Some(
        &tr("Suggested: {fix}").replace("{fix}", &preset.map(|p| tr(p.label)).unwrap_or_default()),
    ));
    sub.set_xalign(0.0);
    sub.add_css_class("metis-settings-hint");
    text.append(&title);
    text.append(&sub);
    row.append(&text);
    let add = gtk::Button::with_label(&tr("Use fix"));
    add.add_css_class("metis-settings-secondary");
    add.set_valign(gtk::Align::Center);
    let app_id = game.app_id;
    let preset_id = preset.map(|p| p.id).unwrap_or_default();
    {
        let state = state.clone();
        add.connect_clicked(move |_| {
            if save_presets(&state, |list| {
                list.retain(|p| p.steam_app_id != app_id);
                list.push(SteamLaunchPreset {
                    steam_app_id: app_id,
                    enabled: true,
                    preset: preset_id.to_string(),
                });
            }) {
                refresh(&state);
            }
        });
    }
    row.append(&add);
    row
}

/// Add or remove the wrapper in Steam's launch options off the GTK thread.
fn run_steam_edit(state: &Rc<FixesCard>, btn: &gtk::Button, app_id: u32, add: bool) {
    btn.set_sensitive(false);
    let state = state.clone();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || {
            if add {
                // Make sure the wrapper and this game's preset exist first.
                let cfg = load_gaming_config();
                if let Err(e) = metis_config::render_steam_wrappers(&cfg) {
                    return Err(format!("could not install the wrapper: {e}"));
                }
                metis_config::apply_wrapper_launch_option(app_id).map_err(|e| e.to_string())
            } else {
                metis_config::remove_wrapper_launch_option(app_id).map_err(|e| e.to_string())
            }
        })
        .await;
        match result {
            Ok(Ok(_)) if add => show_status(
                &state,
                &tr("Launch option added. Start the game from Steam or Metis to use the fix."),
                false,
            ),
            Ok(Ok(_)) => show_status(&state, &tr("Launch option removed from Steam."), false),
            Ok(Err(err)) => show_status(&state, &err, true),
            Err(_) => show_status(&state, &tr("Steam edit failed unexpectedly."), true),
        }
        refresh(&state);
    });
}

fn show_add_game_dialog(parent: &gtk::Window, state: Rc<FixesCard>) {
    let dialog = gtk::Window::builder()
        .title(tr("Add game fix"))
        .modal(true)
        .transient_for(parent)
        .resizable(false)
        .default_width(460)
        .build();
    dialog.add_css_class("metis-settings-window");

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(24)
        .margin_end(24)
        .build();
    let heading = gtk::Label::new(Some(&tr("Add game fix")));
    heading.set_xalign(0.0);
    heading.add_css_class("metis-settings-section-title");
    root.append(&heading);

    let games = state.games.borrow().clone();
    let mut labels: Vec<String> = games
        .iter()
        .map(|g| format!("{} ({})", g.name, g.app_id))
        .collect();
    labels.push(tr("Other (enter app id)…"));
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let game_dd = gtk::DropDown::from_strings(&label_refs);
    game_dd.set_hexpand(true);
    root.append(&ui::row(&tr("Game"), &game_dd));

    let id_entry = gtk::Entry::new();
    id_entry.set_placeholder_text(Some("1091500"));
    id_entry.set_input_purpose(gtk::InputPurpose::Digits);
    let id_row = ui::row(&tr("Steam app id"), &id_entry);
    id_row.set_visible(games.is_empty());
    root.append(&id_row);

    let first_suggested = games
        .first()
        .and_then(|g| suggested_steam_fix_preset(g.app_id))
        .map(|p| p.id)
        .unwrap_or("dgpu-offload");
    let preset_dd = preset_dropdown(first_suggested);
    root.append(&ui::row(&tr("Fix"), &preset_dd));

    let error = gtk::Label::new(None);
    error.set_xalign(0.0);
    error.set_wrap(true);
    error.add_css_class("metis-settings-error");
    error.set_visible(false);
    root.append(&error);

    let btn_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::End)
        .build();
    let cancel = gtk::Button::with_label(&tr("Cancel"));
    cancel.add_css_class("metis-settings-secondary");
    let save = gtk::Button::with_label(&tr("Add"));
    save.add_css_class("suggested-action");
    btn_row.append(&cancel);
    btn_row.append(&save);
    root.append(&btn_row);
    dialog.set_child(Some(&ui::dialog_sheet(&root)));

    let games = Rc::new(games);
    {
        let games = games.clone();
        let id_row = id_row.clone();
        let preset_dd = preset_dd.clone();
        game_dd.connect_selected_notify(move |dd| {
            let game = games.get(dd.selected() as usize);
            id_row.set_visible(game.is_none());
            if let Some(preset) = game.and_then(|g| suggested_steam_fix_preset(g.app_id))
                && let Some(idx) = STEAM_FIX_PRESETS.iter().position(|p| p.id == preset.id)
            {
                preset_dd.set_selected(u32::try_from(idx).unwrap_or(0));
            }
        });
    }
    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| dialog.close());
    }
    {
        let dialog = dialog.clone();
        save.connect_clicked(move |_| {
            let app_id = match games.get(game_dd.selected() as usize) {
                Some(g) => g.app_id,
                None => match id_entry.text().trim().parse::<u32>() {
                    Ok(id) if id > 0 => id,
                    _ => {
                        error.set_text(&tr("Enter a valid Steam app id (positive number)."));
                        error.set_visible(true);
                        return;
                    }
                },
            };
            let Some(preset_id) = preset_id_at(preset_dd.selected()) else {
                return;
            };
            if save_presets(&state, |list| {
                list.retain(|p| p.steam_app_id != app_id);
                list.push(SteamLaunchPreset {
                    steam_app_id: app_id,
                    enabled: true,
                    preset: preset_id.to_string(),
                });
            }) {
                refresh(&state);
                dialog.close();
            } else {
                error.set_text(&tr(
                    "Could not save the fix. See the message on the Gaming page.",
                ));
                error.set_visible(true);
            }
        });
    }
    dialog.present();
}
