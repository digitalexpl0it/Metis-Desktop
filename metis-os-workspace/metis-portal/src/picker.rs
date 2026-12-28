//! Screen-share source picker: choose a monitor or an application window.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use metis_protocol::{OutputInfo, WindowInfo};

use crate::compositor_ipc;
use crate::consent::{DialogReply, dialog_label, dialog_window, run_dialog};

const THUMB_W: i32 = 200;
const THUMB_H: i32 = 120;
/// Matches the compositor's thumbnail queue limit.
const MAX_THUMBS: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceId {
    /// Output connector; `None` is the compositor's default output.
    Monitor(Option<String>),
    Window(u32),
}

#[derive(Debug, Clone)]
pub struct SourceChoice {
    pub id: SourceId,
    pub title: String,
    pub detail: String,
}

impl SourceChoice {
    fn is_window(&self) -> bool {
        matches!(self.id, SourceId::Window(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    pub monitors: bool,
    pub windows: bool,
}

pub fn monitor_choices(outputs: &[OutputInfo]) -> Vec<SourceChoice> {
    let choices: Vec<SourceChoice> = outputs
        .iter()
        .filter(|o| o.enabled && !o.mirrored && o.rect.width > 0 && o.rect.height > 0)
        .map(|o| {
            let model = o.model.trim();
            let title = if model.is_empty() || model.eq_ignore_ascii_case("unknown") {
                o.name.clone()
            } else {
                model.to_string()
            };
            let mut detail = format!("{} · {}×{}", o.name, o.rect.width, o.rect.height);
            if o.primary {
                detail.push_str(" · Primary");
            }
            SourceChoice {
                id: SourceId::Monitor(Some(o.name.clone())),
                title,
                detail,
            }
        })
        .collect();
    if choices.is_empty() {
        return vec![SourceChoice {
            id: SourceId::Monitor(None),
            title: "Entire screen".into(),
            detail: "Default display".into(),
        }];
    }
    choices
}

pub fn window_choices(windows: &[WindowInfo]) -> Vec<SourceChoice> {
    windows
        .iter()
        .filter(|w| w.rect.width > 0 && w.rect.height > 0)
        .map(|w| {
            let app = w
                .app_id
                .as_deref()
                .map(app_display_name)
                .filter(|a| !a.is_empty());
            let title = w.title.trim();
            let title = if title.is_empty() {
                app.clone().unwrap_or_else(|| "Untitled window".into())
            } else {
                title.to_string()
            };
            let mut detail = app.unwrap_or_default();
            if w.minimized {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str("Minimized");
            }
            SourceChoice {
                id: SourceId::Window(w.id),
                title,
                detail,
            }
        })
        .collect()
}

/// `org.mozilla.firefox` → `Firefox`.
fn app_display_name(app_id: &str) -> String {
    let name = app_id
        .trim()
        .trim_end_matches(".desktop")
        .rsplit('.')
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Choice used when automation skips the picker.
pub fn default_choice(choices: &[SourceChoice]) -> Option<SourceId> {
    choices.first().map(|c| c.id.clone())
}

/// Toggle `id` in `selected`. Single selection replaces the previous choice.
fn toggle_selection(selected: &mut Vec<SourceId>, id: &SourceId, on: bool, multiple: bool) {
    selected.retain(|s| s != id);
    if on {
        if !multiple {
            selected.clear();
        }
        selected.push(id.clone());
    }
}

/// Let the user pick what to share. `None` means they cancelled.
pub async fn pick_sources(
    app_label: String,
    allowed: Allowed,
    choices: Vec<SourceChoice>,
    multiple: bool,
) -> Option<Vec<SourceId>> {
    let picked = run_dialog(move |tx| present(&app_label, allowed, choices, multiple, tx)).await?;
    (!picked.is_empty()).then_some(picked)
}

struct Thumb {
    path: PathBuf,
    holder: gtk::Overlay,
    loaded: Option<SystemTime>,
}

impl Thumb {
    fn refresh(&mut self) {
        let Ok(modified) = std::fs::metadata(&self.path).and_then(|m| m.modified()) else {
            return;
        };
        if self.loaded == Some(modified) {
            return;
        }
        let Ok(texture) = gtk::gdk::Texture::from_filename(&self.path) else {
            return;
        };
        let picture = gtk::Picture::for_paintable(&texture);
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        // An overlay child never grows the card to the picture's natural size.
        if let Some(old) = self.holder.child() {
            old.set_opacity(0.0);
        }
        if let Some(previous) = self.holder.last_child()
            && Some(&previous) != self.holder.child().as_ref()
        {
            self.holder.remove_overlay(&previous);
        }
        self.holder.add_overlay(&picture);
        self.loaded = Some(modified);
    }
}

type Cards = Rc<RefCell<Vec<(SourceId, glib::WeakRef<gtk::ToggleButton>)>>>;

fn present(
    app_label: &str,
    allowed: Allowed,
    choices: Vec<SourceChoice>,
    multiple: bool,
    tx: tokio::sync::oneshot::Sender<Vec<SourceId>>,
) {
    let title = "Choose what to share";
    let (window, root) = dialog_window(title, 720);
    root.append(&dialog_label(title, "metis-portal-consent-title"));
    let what = match (allowed.monitors, allowed.windows) {
        (true, true) => "a screen or an application window",
        (false, true) => "an application window",
        _ => "a screen",
    };
    root.append(&dialog_label(
        &format!("{app_label} wants to share {what}."),
        "metis-portal-consent-body",
    ));

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_vhomogeneous(false);

    let selected: Rc<RefCell<Vec<SourceId>>> = Rc::default();
    let buttons = Cards::default();
    let mut thumbs = Vec::new();

    let share = gtk::Button::with_label("Share");
    share.add_css_class("metis-portal-consent-allow");
    share.set_sensitive(false);
    let cancel = gtk::Button::with_label("Cancel");
    cancel.add_css_class("metis-portal-consent-deny");
    let reply = DialogReply::new(&window, tx);

    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let mut first_tab: Option<gtk::ToggleButton> = None;
    for (name, label, wanted, windows) in [
        ("screens", "Screens", allowed.monitors, false),
        ("windows", "Applications", allowed.windows, true),
    ] {
        if !wanted {
            continue;
        }
        let group: Vec<&SourceChoice> = choices
            .iter()
            .filter(|c| c.is_window() == windows)
            .collect();
        let page: gtk::Widget = if group.is_empty() {
            let empty = dialog_label(
                "No application windows are open.",
                "metis-portal-consent-body",
            );
            empty.set_margin_top(24);
            empty.set_margin_bottom(24);
            empty.upcast()
        } else {
            let grid = gtk::FlowBox::new();
            grid.add_css_class("metis-portal-grid");
            grid.set_selection_mode(gtk::SelectionMode::None);
            grid.set_homogeneous(true);
            grid.set_min_children_per_line(3);
            grid.set_max_children_per_line(3);
            grid.set_column_spacing(10);
            grid.set_row_spacing(10);
            grid.set_valign(gtk::Align::Start);
            for choice in group {
                let (button, holder) = source_card(choice);
                if let SourceId::Window(id) = choice.id {
                    let mut thumb = Thumb {
                        path: compositor_ipc::window_thumb_path(id),
                        holder,
                        loaded: None,
                    };
                    thumb.refresh();
                    thumbs.push(thumb);
                }
                {
                    let id = choice.id.clone();
                    let selected = Rc::clone(&selected);
                    let buttons = Rc::clone(&buttons);
                    let share = share.clone();
                    button.connect_toggled(move |b| {
                        let on = b.is_active();
                        toggle_selection(&mut selected.borrow_mut(), &id, on, multiple);
                        if on && !multiple {
                            let others: Vec<gtk::ToggleButton> = buttons
                                .borrow()
                                .iter()
                                .filter(|(other, _)| *other != id)
                                .filter_map(|(_, b)| b.upgrade())
                                .collect();
                            for other in others {
                                other.set_active(false);
                            }
                        }
                        share.set_sensitive(!selected.borrow().is_empty());
                    });
                }
                if !multiple {
                    let click = gtk::GestureClick::new();
                    click.set_propagation_phase(gtk::PropagationPhase::Capture);
                    let reply = Rc::clone(&reply);
                    let id = choice.id.clone();
                    click.connect_pressed(move |_, presses, _, _| {
                        if presses == 2 {
                            reply.finish(Some(vec![id.clone()]));
                        }
                    });
                    button.add_controller(click);
                }
                buttons
                    .borrow_mut()
                    .push((choice.id.clone(), button.downgrade()));
                grid.append(&button);
            }
            let scroller = gtk::ScrolledWindow::new();
            scroller.add_css_class("metis-portal-sources");
            scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
            scroller.set_propagate_natural_height(true);
            scroller.set_max_content_height(420);
            scroller.set_child(Some(&grid));
            scroller.upcast()
        };
        stack.add_named(&page, Some(name));

        let tab = gtk::ToggleButton::with_label(label);
        tab.add_css_class("metis-portal-tab");
        match &first_tab {
            Some(first) => tab.set_group(Some(first)),
            None => {
                tab.set_active(true);
                first_tab = Some(tab.clone());
            }
        }
        let stack = stack.clone();
        tab.connect_toggled(move |t| {
            if t.is_active() {
                stack.set_visible_child_name(name);
            }
        });
        tabs.append(&tab);
    }
    if allowed.monitors && allowed.windows {
        root.append(&tabs);
    }
    root.append(&stack);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.append(&cancel);
    actions.append(&share);
    root.append(&actions);

    {
        let reply = Rc::clone(&reply);
        cancel.connect_clicked(move |_| reply.finish(None));
    }
    share.connect_clicked(move |_| reply.finish(Some(selected.borrow().clone())));

    if !thumbs.is_empty() {
        // Fresh thumbnails land a few frames after the request.
        let weak = window.downgrade();
        let mut ticks = 0;
        glib::timeout_add_local(Duration::from_millis(150), move || {
            ticks += 1;
            if weak.upgrade().is_none() || ticks > 12 {
                return glib::ControlFlow::Break;
            }
            thumbs.iter_mut().for_each(Thumb::refresh);
            glib::ControlFlow::Continue
        });
    }

    window.present();
}

fn source_card(choice: &SourceChoice) -> (gtk::ToggleButton, gtk::Overlay) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);

    let holder = gtk::Overlay::new();
    holder.add_css_class("metis-portal-thumb");
    holder.set_size_request(THUMB_W, THUMB_H);
    holder.set_overflow(gtk::Overflow::Hidden);
    let icon = gtk::Image::from_icon_name(if choice.is_window() {
        "window-symbolic"
    } else {
        "video-display-symbolic"
    });
    icon.set_pixel_size(40);
    icon.set_vexpand(true);
    icon.set_hexpand(true);
    holder.set_child(Some(&icon));
    card.append(&holder);

    let title = gtk::Label::new(Some(&choice.title));
    title.add_css_class("metis-portal-source-title");
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_max_width_chars(24);
    card.append(&title);

    let detail = gtk::Label::new(Some(&choice.detail));
    detail.add_css_class("metis-portal-source-detail");
    detail.set_xalign(0.0);
    detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
    detail.set_max_width_chars(28);
    card.append(&detail);

    let button = gtk::ToggleButton::new();
    button.add_css_class("metis-portal-source");
    button.set_child(Some(&card));
    button.set_tooltip_text(Some(&choice.title));
    (button, holder)
}

/// Gather the sources the caller may share. `Err` when the session is locked.
pub fn collect_choices(
    allowed: Allowed,
) -> Result<(Vec<SourceChoice>, HashMap<String, OutputInfo>), String> {
    let outputs = compositor_ipc::list_outputs();
    let mut choices = Vec::new();
    if allowed.monitors {
        choices.extend(monitor_choices(&outputs));
    }
    let windows = if allowed.windows {
        window_choices(&compositor_ipc::list_windows())
    } else {
        Vec::new()
    };
    let ids = windows
        .iter()
        .filter_map(|c| match c.id {
            SourceId::Window(id) => Some(id),
            SourceId::Monitor(_) => None,
        })
        .take(MAX_THUMBS)
        .collect();
    compositor_ipc::request_window_thumbs(ids)?;
    choices.extend(windows);
    let by_name = outputs.into_iter().map(|o| (o.name.clone(), o)).collect();
    Ok((choices, by_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u32, title: &str, app: Option<&str>) -> WindowInfo {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "title": title,
            "app_id": app,
            "rect": { "x": 0, "y": 0, "width": 800, "height": 600 },
            "fullscreen": false,
        }))
        .unwrap()
    }

    #[test]
    fn windows_get_readable_labels() {
        let mut min = window(2, "", Some("org.mozilla.firefox"));
        min.minimized = true;
        let choices = window_choices(&[window(1, "Inbox", Some("thunderbird")), min]);
        assert_eq!(choices[0].id, SourceId::Window(1));
        assert_eq!(choices[0].title, "Inbox");
        assert_eq!(choices[0].detail, "Thunderbird");
        assert_eq!(choices[1].title, "Firefox");
        assert_eq!(choices[1].detail, "Firefox · Minimized");
    }

    #[test]
    fn missing_outputs_fall_back_to_default_screen() {
        let choices = monitor_choices(&[]);
        assert_eq!(default_choice(&choices), Some(SourceId::Monitor(None)));
    }

    #[test]
    fn selection_respects_multiple() {
        let mut sel = Vec::new();
        toggle_selection(&mut sel, &SourceId::Window(1), true, false);
        toggle_selection(&mut sel, &SourceId::Window(2), true, false);
        assert_eq!(sel, vec![SourceId::Window(2)]);
        toggle_selection(&mut sel, &SourceId::Window(3), true, true);
        assert_eq!(sel, vec![SourceId::Window(2), SourceId::Window(3)]);
        toggle_selection(&mut sel, &SourceId::Window(2), false, true);
        assert_eq!(sel, vec![SourceId::Window(3)]);
    }
}
