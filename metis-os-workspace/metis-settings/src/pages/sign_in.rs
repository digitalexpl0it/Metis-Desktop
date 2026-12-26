//! Settings → System → Sign-in & Identity: how people sign in on the Metis
//! login screen (local passwords, local + Okta / OIDC, or IdP only), the
//! identity-provider details, a Test sign-in, and IdP account links.
//!
//! Settings never writes `/etc` itself: every change goes through
//! `pkexec metis-authctl` (one polkit action per verb), which plans, backs up
//! and writes `auth.json`, the `metis-greeter` PAM stack and, on request, the
//! greetd `service` line. Reading the current state needs no privileges.

mod links;
mod login_card;
mod test_sheet;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use metis_authctl::status::Status;
use metis_authctl::{AuthChange, AuthMode, FieldError, Flavor, Paths, client, render};
use metis_i18n::tr;
use metis_oidc::config::IdpConfig;

use crate::{bg, dialog, ui};

const DEFAULT_IDP: &str = "okta";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModeKind {
    Local,
    LocalIdp,
    Idp,
}

impl ModeKind {
    fn of(mode: &AuthMode) -> Self {
        match mode {
            AuthMode::Local => Self::Local,
            AuthMode::LocalIdp(_) => Self::LocalIdp,
            AuthMode::Idp(_) => Self::Idp,
        }
    }

    fn with_idp(self, idp: &str) -> AuthMode {
        match self {
            Self::Local => AuthMode::Local,
            Self::LocalIdp => AuthMode::LocalIdp(idp.to_string()),
            Self::Idp => AuthMode::Idp(idp.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    Okta,
    Generic,
}

impl Preset {
    fn of(idp: Option<&IdpConfig>) -> Self {
        match idp {
            Some(idp) if !idp.issuer.is_empty() && !idp.issuer.contains(".okta") => Self::Generic,
            _ => Self::Okta,
        }
    }

    fn issuer_placeholder(self) -> &'static str {
        match self {
            Self::Okta => "https://your-org.okta.com",
            Self::Generic => "https://login.example.com",
        }
    }

    fn default_label(self) -> String {
        match self {
            Self::Okta => "Okta".into(),
            Self::Generic => tr("Single sign-on"),
        }
    }
}

/// Removable "chip" list for domains and groups.
struct ChipList {
    flow: gtk::FlowBox,
    entry: gtk::Entry,
    items: RefCell<Vec<String>>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ChipList {
    fn new(placeholder: &str, lowercase: bool) -> Rc<Self> {
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_max_children_per_line(6);
        flow.set_row_spacing(6);
        flow.set_column_spacing(6);
        flow.add_css_class("metis-settings-signin-chips");
        let entry = gtk::Entry::builder()
            .placeholder_text(placeholder)
            .hexpand(true)
            .build();
        ui::swallow_empty_backspace(&entry);
        let list = Rc::new(Self {
            flow,
            entry,
            items: RefCell::new(Vec::new()),
            on_change: RefCell::new(None),
        });
        {
            let weak = Rc::downgrade(&list);
            list.entry.connect_activate(move |entry| {
                let Some(list) = weak.upgrade() else { return };
                let mut text = entry.text().trim().to_string();
                if lowercase {
                    text = text.to_lowercase();
                }
                for item in text.split([',', ' ']).filter(|s| !s.is_empty()) {
                    list.push(item.to_string());
                }
                entry.set_text("");
                list.changed();
            });
        }
        list
    }

    fn widget(&self) -> gtk::Box {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.append(&self.entry);
        column.append(&self.flow);
        column
    }

    fn push(self: &Rc<Self>, item: String) {
        if self.items.borrow().contains(&item) {
            return;
        }
        self.items.borrow_mut().push(item.clone());
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        chip.add_css_class("metis-settings-signin-chip");
        let label = gtk::Label::new(Some(&item));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(28);
        let remove = gtk::Button::from_icon_name("window-close-symbolic");
        remove.add_css_class("flat");
        remove.add_css_class("circular");
        remove.set_tooltip_text(Some(&tr("Remove")));
        remove.update_property(&[gtk::accessible::Property::Label(
            &tr("Remove %1").replace("%1", &item),
        )]);
        chip.append(&label);
        chip.append(&remove);
        self.flow.append(&chip);
        let weak = Rc::downgrade(self);
        remove.connect_clicked(move |button| {
            let Some(list) = weak.upgrade() else { return };
            list.items.borrow_mut().retain(|i| *i != item);
            if let Some(child) = button
                .ancestor(gtk::FlowBoxChild::static_type())
                .and_downcast::<gtk::FlowBoxChild>()
            {
                list.flow.remove(&child);
            }
            list.changed();
        });
    }

    fn set(self: &Rc<Self>, items: &[String]) {
        self.items.borrow_mut().clear();
        self.flow.remove_all();
        for item in items {
            self.push(item.clone());
        }
    }

    /// Chips plus whatever is still typed in the entry.
    fn values(&self) -> Vec<String> {
        let mut values = self.items.borrow().clone();
        let pending = self.entry.text().trim().to_string();
        if !pending.is_empty() && !values.contains(&pending) {
            values.push(pending);
        }
        values
    }

    fn changed(&self) {
        let cb = self.on_change.borrow().clone();
        if let Some(cb) = cb {
            cb();
        }
    }
}

/// The IdP form.
struct IdpForm {
    preset: gtk::DropDown,
    label: gtk::Entry,
    icon: gtk::Entry,
    issuer: gtk::Entry,
    client_id: gtk::Entry,
    domains: Rc<ChipList>,
    groups: Rc<ChipList>,
    require_mfa: gtk::Switch,
    name: gtk::Entry,
    claim_field: gtk::Entry,
    claim_regex: gtk::Entry,
    errors: gtk::Label,
    /// Stored section, so fields the form does not show survive.
    base: RefCell<IdpConfig>,
}

impl IdpForm {
    fn preset(&self) -> Preset {
        if self.preset.selected() == 1 {
            Preset::Generic
        } else {
            Preset::Okta
        }
    }

    fn name(&self) -> String {
        let name = self.name.text().trim().to_string();
        if name.is_empty() {
            DEFAULT_IDP.into()
        } else {
            name
        }
    }

    fn is_blank(&self) -> bool {
        self.issuer.text().trim().is_empty() && self.client_id.text().trim().is_empty()
    }

    fn config(&self) -> IdpConfig {
        let mut idp = self.base.borrow().clone();
        let label = self.label.text().trim().to_string();
        idp.label = Some(if label.is_empty() {
            self.preset().default_label()
        } else {
            label
        });
        let icon = self.icon.text().trim().to_string();
        idp.icon = (!icon.is_empty()).then_some(icon);
        idp.issuer = self.issuer.text().trim().trim_end_matches('/').to_string();
        idp.client_id = self.client_id.text().trim().to_string();
        idp.allowed_domains = self.domains.values();
        idp.allowed_groups = self.groups.values();
        idp.require_mfa = self.require_mfa.is_active();
        let field = self.claim_field.text().trim().to_string();
        idp.claim_field = if field.is_empty() {
            "email".into()
        } else {
            field
        };
        let regex = self.claim_regex.text().trim().to_string();
        idp.claim_regex = (!regex.is_empty()).then_some(regex);
        idp
    }

    fn load(&self, name: Option<&str>, idp: Option<&IdpConfig>) {
        let idp = idp.cloned().unwrap_or_default();
        self.preset.set_selected(match Preset::of(Some(&idp)) {
            Preset::Okta => 0,
            Preset::Generic => 1,
        });
        self.name.set_text(name.unwrap_or(DEFAULT_IDP));
        self.label
            .set_text(idp.label.as_deref().unwrap_or_default());
        self.icon.set_text(idp.icon.as_deref().unwrap_or_default());
        self.issuer.set_text(&idp.issuer);
        self.client_id.set_text(&idp.client_id);
        self.domains.set(&idp.allowed_domains);
        self.groups.set(&idp.allowed_groups);
        self.require_mfa.set_active(idp.require_mfa);
        self.claim_field.set_text(&idp.claim_field);
        self.claim_regex
            .set_text(idp.claim_regex.as_deref().unwrap_or_default());
        *self.base.borrow_mut() = idp;
    }

    /// Field errors (empty when valid), also shown under the form.
    fn validate(&self, required: bool) -> Vec<FieldError> {
        let mut errors = Vec::new();
        if required || !self.is_blank() {
            errors = metis_authctl::model::validate_idp(&self.config());
        }
        if let Err(e) = metis_authctl::model::validate_idp_name(&self.name()) {
            errors.push(FieldError {
                field: "name".into(),
                message: e.to_string(),
            });
        }
        let fields: Vec<&str> = errors.iter().map(|e| e.field.as_str()).collect();
        for (entry, field) in [
            (&self.issuer, "issuer"),
            (&self.client_id, "client_id"),
            (&self.label, "label"),
            (&self.icon, "icon"),
            (&self.claim_field, "claim_field"),
            (&self.claim_regex, "claim_regex"),
            (&self.name, "name"),
            (&self.domains.entry, "allowed_domains"),
            (&self.groups.entry, "allowed_groups"),
        ] {
            if fields.contains(&field) {
                entry.add_css_class("error");
            } else {
                entry.remove_css_class("error");
            }
        }
        let text = errors
            .iter()
            .map(|e| format!("• {}: {}", field_title(&e.field), tr(&e.message)))
            .collect::<Vec<_>>()
            .join("\n");
        self.errors.set_text(&text);
        self.errors.set_visible(!text.is_empty());
        errors
    }

    fn set_sensitive(&self, sensitive: bool) {
        for w in [
            self.preset.upcast_ref::<gtk::Widget>(),
            self.label.upcast_ref(),
            self.icon.upcast_ref(),
            self.issuer.upcast_ref(),
            self.client_id.upcast_ref(),
            self.domains.entry.upcast_ref(),
            self.groups.entry.upcast_ref(),
            self.domains.flow.upcast_ref(),
            self.groups.flow.upcast_ref(),
            self.require_mfa.upcast_ref(),
            self.name.upcast_ref(),
            self.claim_field.upcast_ref(),
            self.claim_regex.upcast_ref(),
        ] {
            w.set_sensitive(sensitive);
        }
    }
}

fn field_title(field: &str) -> String {
    match field {
        "issuer" => tr("Issuer URL"),
        "client_id" => tr("Client ID"),
        "label" => tr("Button label"),
        "icon" => tr("Icon"),
        "allowed_domains" => tr("Allowed email domains"),
        "allowed_groups" => tr("Allowed groups"),
        "claim_field" => tr("Username claim"),
        "claim_regex" => tr("Username pattern"),
        "name" => tr("Internal name"),
        other => other.to_string(),
    }
}

/// What Apply would write: the mode and, unless the form is blank, the IdP.
type Snapshot = (AuthMode, Option<(String, IdpConfig)>);

/// The whole page.
struct Page {
    status: RefCell<Option<Status>>,
    /// Form state right after the last status load; edits are compared to it.
    saved: RefCell<Option<Snapshot>>,
    banner: gtk::Box,
    banner_icon: gtk::Image,
    banner_title: gtk::Label,
    banner_detail: gtk::Label,
    problems: gtk::Label,
    nix_box: gtk::Box,
    nix_text: gtk::Label,
    mode_buttons: [gtk::ToggleButton; 3],
    no_local_warning: gtk::Box,
    no_local_ack: gtk::CheckButton,
    form: IdpForm,
    test_button: gtk::Button,
    /// Pinned under the scroller; shown for unsaved changes, progress,
    /// errors and the post-apply Undo.
    apply_bar: gtk::Revealer,
    pending_row: gtk::Box,
    pending_title: gtk::Label,
    apply_button: gtk::Button,
    discard_button: gtk::Button,
    apply_summary: gtk::Label,
    apply_error: gtk::Label,
    undo_bar: gtk::Revealer,
    undo_text: gtk::Label,
    undo_button: gtk::Button,
    dismiss_button: gtk::Button,
    undo_stamp: RefCell<Option<String>>,
    busy: Cell<bool>,
    links: Rc<links::LinksSection>,
    login: Rc<login_card::LoginCard>,
}

pub fn build() -> gtk::Widget {
    let (scroller, content) = ui::page_for("sign_in");
    let page = Rc::new(build_page());

    content.append(&page.banner_section());
    content.append(&page.mode_section());
    content.append(&page.idp_section());
    content.append(&page.links.widget());

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scroller.set_vexpand(true);
    root.append(&scroller);
    root.append(&page.apply_bar);

    page.wire();
    page.refresh();
    // Signal handlers only hold weak references, so the page state lives
    // exactly as long as its widget.
    let keep = RefCell::new(Some(page));
    root.connect_destroy(move |_| {
        keep.borrow_mut().take();
    });
    root.upcast()
}

fn build_page() -> Page {
    let banner_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
    banner_icon.set_pixel_size(20);
    banner_icon.add_css_class("metis-settings-signin-banner-icon");
    banner_icon.set_valign(gtk::Align::Start);
    let banner_title = gtk::Label::new(Some(&tr("Checking sign-in setup…")));
    banner_title.add_css_class("metis-settings-signin-banner-title");
    banner_title.set_xalign(0.0);
    banner_title.set_wrap(true);
    let banner_detail = ui::hint("");
    banner_detail.set_visible(false);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text.set_hexpand(true);
    text.append(&banner_title);
    text.append(&banner_detail);
    let banner = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    banner.add_css_class("metis-settings-signin-banner");
    banner.append(&banner_icon);
    banner.append(&text);

    let problems = ui::hint("");
    problems.add_css_class("metis-settings-signin-problems");
    problems.set_visible(false);

    let nix_text = gtk::Label::new(None);
    nix_text.add_css_class("metis-settings-signin-code");
    nix_text.set_selectable(true);
    nix_text.set_xalign(0.0);
    nix_text.set_wrap(true);
    nix_text.set_wrap_mode(gtk::pango::WrapMode::Char);
    let nix_copy = gtk::Button::with_label(&tr("Copy"));
    nix_copy.add_css_class("flat");
    nix_copy.set_valign(gtk::Align::Start);
    {
        let nix_text = nix_text.clone();
        nix_copy.connect_clicked(move |b| b.clipboard().set_text(&nix_text.text()));
    }
    let nix_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    nix_text.set_hexpand(true);
    nix_row.append(&nix_text);
    nix_row.append(&nix_copy);
    let nix_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    nix_box.append(&ui::hint(&tr(
        "On NixOS the login PAM stack comes from your system configuration. \
         Settings saves the identity provider details; add these lines to \
         configuration.nix and run nixos-rebuild switch to change the mode.",
    )));
    nix_box.append(&nix_row);
    nix_box.set_visible(false);

    let mode_buttons = [
        mode_card(
            "dialog-password-symbolic",
            &tr("Local passwords"),
            &tr(
                "Accounts on this computer sign in with their password. Nothing changes for existing users.",
            ),
        ),
        mode_card(
            "system-users-symbolic",
            &tr("Local password or organisation account"),
            &tr(
                "The login screen offers both. Use this while you roll out single sign-on; local passwords keep working.",
            ),
        ),
        mode_card(
            "network-server-symbolic",
            &tr("Organisation account only"),
            &tr(
                "Everyone signs in with the identity provider. Local passwords no longer work on the login screen.",
            ),
        ),
    ];
    mode_buttons[1].set_group(Some(&mode_buttons[0]));
    mode_buttons[2].set_group(Some(&mode_buttons[0]));
    mode_buttons[0].set_active(true);

    let no_local_ack = gtk::CheckButton::with_label(&tr(
        "I have another way in if the identity provider is unreachable (a local administrator over SSH or the console, or a linked break-glass account)",
    ));
    no_local_ack.add_css_class("metis-settings-signin-ack");
    if let Some(label) = no_local_ack.last_child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
    }
    let warn_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    warn_icon.add_css_class("metis-settings-signin-warn-icon");
    warn_icon.set_valign(gtk::Align::Start);
    let warn_text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    warn_text.set_hexpand(true);
    let warn_label = gtk::Label::new(Some(&tr(
        "If the identity provider or the network is down, nobody can sign in on the login screen. \
         Metis refuses this mode until at least one account can sign in (a username pattern or a linked account).",
    )));
    warn_label.set_wrap(true);
    warn_label.set_xalign(0.0);
    warn_text.append(&warn_label);
    warn_text.append(&no_local_ack);
    let no_local_warning = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    no_local_warning.add_css_class("metis-settings-signin-warning");
    no_local_warning.append(&warn_icon);
    no_local_warning.append(&warn_text);
    no_local_warning.set_visible(false);

    let form = build_form();
    let test_button = gtk::Button::with_label(&tr("Test sign-in…"));
    test_button.set_tooltip_text(Some(&tr(
        "Sign in with the details above in your browser or phone. Nothing is saved.",
    )));
    let apply_button = gtk::Button::with_label(&tr("Apply…"));
    apply_button.add_css_class("suggested-action");
    apply_button.set_valign(gtk::Align::Center);
    let discard_button = gtk::Button::with_label(&tr("Discard"));
    discard_button.add_css_class("flat");
    discard_button.set_valign(gtk::Align::Center);
    discard_button.set_tooltip_text(Some(&tr("Go back to the saved settings")));
    let apply_summary = ui::hint("");
    apply_summary.set_wrap(true);
    apply_summary.set_xalign(0.0);
    let pending_title = gtk::Label::new(Some(&tr("Unsaved changes")));
    pending_title.add_css_class("metis-settings-signin-pending-title");
    pending_title.set_xalign(0.0);
    let pending_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    pending_text.set_hexpand(true);
    pending_text.append(&pending_title);
    pending_text.append(&apply_summary);
    let pending_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    pending_row.append(&pending_text);
    pending_row.append(&discard_button);
    pending_row.append(&apply_button);

    let apply_error = gtk::Label::new(None);
    apply_error.add_css_class("metis-settings-error");
    apply_error.set_wrap(true);
    apply_error.set_xalign(0.0);
    apply_error.set_visible(false);

    let undo_text = gtk::Label::new(None);
    undo_text.set_wrap(true);
    undo_text.set_xalign(0.0);
    undo_text.set_hexpand(true);
    let undo_button = gtk::Button::with_label(&tr("Undo"));
    undo_button.add_css_class("flat");
    undo_button.set_valign(gtk::Align::Center);
    let dismiss_button = gtk::Button::from_icon_name("window-close-symbolic");
    dismiss_button.add_css_class("flat");
    dismiss_button.set_valign(gtk::Align::Center);
    dismiss_button.set_tooltip_text(Some(&tr("Dismiss")));
    let undo_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    undo_row.add_css_class("metis-settings-signin-undo");
    let ok_icon = gtk::Image::from_icon_name("emblem-ok-symbolic");
    ok_icon.add_css_class("metis-settings-signin-ok-icon");
    undo_row.append(&ok_icon);
    undo_row.append(&undo_text);
    undo_row.append(&undo_button);
    let undo_bar = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideUp)
        .transition_duration(crate::motion::ms(200))
        .reveal_child(false)
        .child(&undo_row)
        .build();

    let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
    bar.add_css_class("metis-settings-signin-applybar");
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let notices = gtk::Box::new(gtk::Orientation::Vertical, 8);
    notices.set_hexpand(true);
    notices.append(&undo_bar);
    notices.append(&apply_error);
    top.append(&notices);
    top.append(&dismiss_button);
    bar.append(&top);
    bar.append(&pending_row);
    let apply_bar = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideUp)
        .transition_duration(crate::motion::ms(200))
        .reveal_child(false)
        .child(&bar)
        .build();

    Page {
        status: RefCell::new(None),
        saved: RefCell::new(None),
        banner,
        banner_icon,
        banner_title,
        banner_detail,
        problems,
        nix_box,
        nix_text,
        mode_buttons,
        no_local_warning,
        no_local_ack,
        form,
        test_button,
        apply_bar,
        pending_row,
        pending_title,
        apply_button,
        discard_button,
        apply_summary,
        apply_error,
        undo_bar,
        undo_text,
        undo_button,
        dismiss_button,
        undo_stamp: RefCell::new(None),
        busy: Cell::new(false),
        links: links::LinksSection::new(),
        login: login_card::LoginCard::new(),
    }
}

fn mode_card(icon: &str, title: &str, body: &str) -> gtk::ToggleButton {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(24);
    image.add_css_class("metis-settings-signin-mode-icon");
    image.set_valign(gtk::Align::Start);
    let title_label = gtk::Label::new(Some(title));
    title_label.add_css_class("metis-settings-signin-mode-title");
    title_label.set_xalign(0.0);
    title_label.set_wrap(true);
    let body_label = gtk::Label::new(Some(body));
    body_label.add_css_class("metis-settings-signin-mode-body");
    body_label.set_xalign(0.0);
    body_label.set_wrap(true);
    body_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    body_label.set_width_chars(20);
    body_label.set_max_width_chars(60);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.set_hexpand(true);
    text.append(&title_label);
    text.append(&body_label);
    let check = gtk::Image::from_icon_name("object-select-symbolic");
    check.add_css_class("metis-settings-signin-mode-check");
    check.set_valign(gtk::Align::Center);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    row.append(&image);
    row.append(&text);
    row.append(&check);
    let button = gtk::ToggleButton::builder().child(&row).build();
    button.add_css_class("metis-settings-signin-mode");
    button.update_property(&[
        gtk::accessible::Property::Label(title),
        gtk::accessible::Property::Description(body),
    ]);
    button
}

fn build_form() -> IdpForm {
    let preset = gtk::DropDown::from_strings(&[&tr("Okta"), &tr("Other OpenID Connect provider")]);
    let label = gtk::Entry::builder().hexpand(true).build();
    ui::swallow_empty_backspace(&label);
    let issuer = gtk::Entry::builder()
        .hexpand(true)
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    ui::swallow_empty_backspace(&issuer);
    let client_id = gtk::Entry::builder().hexpand(true).build();
    ui::swallow_empty_backspace(&client_id);
    let require_mfa = gtk::Switch::new();
    require_mfa.set_valign(gtk::Align::Center);
    let icon = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("/usr/share/icons/acme/okta.svg")
        .build();
    ui::swallow_empty_backspace(&icon);
    let name = gtk::Entry::builder().hexpand(true).build();
    ui::swallow_empty_backspace(&name);
    let claim_field = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("email")
        .build();
    ui::swallow_empty_backspace(&claim_field);
    let claim_regex = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("^([^@]+)@example\\.com$")
        .build();
    ui::swallow_empty_backspace(&claim_regex);
    let errors = gtk::Label::new(None);
    errors.add_css_class("metis-settings-error");
    errors.set_wrap(true);
    errors.set_xalign(0.0);
    errors.set_visible(false);
    IdpForm {
        preset,
        label,
        icon,
        issuer,
        client_id,
        domains: ChipList::new(&tr("example.com — press Enter to add"), true),
        groups: ChipList::new(&tr("Group name — press Enter to add"), false),
        require_mfa,
        name,
        claim_field,
        claim_regex,
        errors,
        base: RefCell::new(IdpConfig::default()),
    }
}

/// Labelled form field (label above the control, hint below).
fn field(title: &str, control: &impl IsA<gtk::Widget>, hint: Option<&str>) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.add_css_class("metis-settings-row");
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("metis-settings-signin-field-title");
    column.append(&label);
    column.append(control);
    if let Some(hint) = hint {
        column.append(&ui::hint(hint));
    }
    column
}

impl Page {
    fn banner_section(&self) -> gtk::Box {
        let (card, body) =
            ui::section_with_icon(&tr("Login screen"), "system-lock-screen-symbolic");
        body.append(self.login.widget());
        body.append(&self.banner);
        body.append(&self.problems);
        body.append(&self.nix_box);
        card
    }

    fn mode_section(&self) -> gtk::Box {
        let (card, body) =
            ui::section_with_icon(&tr("How people sign in"), "dialog-password-symbolic");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.add_css_class("metis-settings-signin-modes");
        for button in &self.mode_buttons {
            column.append(button);
        }
        body.append(&column);
        body.append(&self.no_local_warning);
        card
    }

    fn idp_section(&self) -> gtk::Box {
        let f = &self.form;
        let (card, body) =
            ui::section_with_icon(&tr("Identity provider"), "network-server-symbolic");
        body.append(&ui::row(&tr("Provider"), &f.preset));
        body.append(&field(
            &tr("Issuer URL"),
            &f.issuer,
            Some(&tr(
                "Your Okta org URL, or the issuer of a custom authorization server.",
            )),
        ));
        body.append(&field(
            &tr("Client ID"),
            &f.client_id,
            Some(&tr(
                "From a native app integration with the Device Authorization grant enabled. No client secret is needed.",
            )),
        ));
        body.append(&field(
            &tr("Button label"),
            &f.label,
            Some(&tr("Shown on the login screen, e.g. “Sign in with Okta”.")),
        ));
        body.append(&field(
            &tr("Allowed email domains"),
            &f.domains.widget(),
            Some(&tr(
                "Leave empty to accept any account the identity provider signs in.",
            )),
        ));
        body.append(&field(
            &tr("Allowed groups"),
            &f.groups.widget(),
            Some(&tr(
                "Only members of these groups may sign in. Leave empty for everyone.",
            )),
        ));
        body.append(&ui::row(
            &tr("Require multi-factor authentication"),
            &f.require_mfa,
        ));

        let advanced = gtk::Box::new(gtk::Orientation::Vertical, 0);
        advanced.append(&field(
            &tr("Icon"),
            &f.icon,
            Some(&tr(
                "Shown on the login screen's method switch: an icon name, or the full path \
                 of a .svg / .png logo that every user can read. Empty uses a generic icon.",
            )),
        ));
        advanced.append(&field(
            &tr("Username pattern"),
            &f.claim_regex,
            Some(&tr(
                "Maps the claim to a local account. The first group is the username, \
                 e.g. ^([^@]+)@example\\.com$ turns jane@example.com into jane. Without a \
                 pattern only linked accounts can sign in.",
            )),
        ));
        advanced.append(&field(&tr("Username claim"), &f.claim_field, None));
        advanced.append(&field(
            &tr("Internal name"),
            &f.name,
            Some(&tr("Key in /etc/metis/auth.json (lowercase).")),
        ));
        let expander = gtk::Expander::new(Some(&tr("Advanced")));
        expander.add_css_class("metis-settings-signin-advanced");
        expander.set_child(Some(&advanced));
        body.append(&expander);
        body.append(&f.errors);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("metis-settings-actions");
        actions.set_halign(gtk::Align::End);
        actions.append(&self.test_button);
        body.append(&actions);
        card
    }

    fn selected_kind(&self) -> ModeKind {
        if self.mode_buttons[2].is_active() {
            ModeKind::Idp
        } else if self.mode_buttons[1].is_active() {
            ModeKind::LocalIdp
        } else {
            ModeKind::Local
        }
    }

    fn selected_mode(&self) -> AuthMode {
        self.selected_kind().with_idp(&self.form.name())
    }

    fn snapshot(&self) -> Snapshot {
        let idp = (!self.form.is_blank()).then(|| (self.form.name(), self.form.config()));
        (self.selected_mode(), idp)
    }

    /// Edited since the last status load (false until the first load).
    fn is_dirty(&self) -> bool {
        self.saved
            .borrow()
            .as_ref()
            .is_some_and(|saved| *saved != self.snapshot())
    }

    /// Back to what is on disk.
    fn discard(&self) {
        let status = self.status.borrow().clone();
        if let Some(status) = status {
            self.show_status(status);
        }
    }

    fn update_bar(&self) {
        let notice = self.undo_bar.reveals_child() || self.apply_error.is_visible();
        self.dismiss_button.set_visible(notice);
        self.apply_bar
            .set_reveal_child(notice || self.pending_row.is_visible());
    }

    fn dismiss_notices(&self) {
        self.undo_bar.set_reveal_child(false);
        self.apply_error.set_visible(false);
        self.update_bar();
    }

    fn managed(&self) -> bool {
        self.status.borrow().as_ref().is_some_and(|s| s.managed)
    }

    fn flavor(&self) -> Flavor {
        self.status
            .borrow()
            .as_ref()
            .map_or(Flavor::Unknown, |s| s.flavor)
    }

    fn wire(self: &Rc<Self>) {
        let revalidate: Rc<dyn Fn()> = {
            let weak = Rc::downgrade(self);
            Rc::new(move || {
                if let Some(page) = weak.upgrade() {
                    page.update_controls();
                }
            })
        };
        for button in &self.mode_buttons {
            let revalidate = revalidate.clone();
            button.connect_toggled(move |b| {
                if b.is_active() {
                    revalidate();
                }
            });
        }
        {
            let revalidate = revalidate.clone();
            self.no_local_ack.connect_toggled(move |_| revalidate());
        }
        for entry in [
            &self.form.label,
            &self.form.icon,
            &self.form.issuer,
            &self.form.client_id,
            &self.form.name,
            &self.form.claim_field,
            &self.form.claim_regex,
        ] {
            let revalidate = revalidate.clone();
            entry.connect_changed(move |_| revalidate());
        }
        *self.form.domains.on_change.borrow_mut() = Some(revalidate.clone());
        *self.form.groups.on_change.borrow_mut() = Some(revalidate.clone());
        {
            let revalidate = revalidate.clone();
            self.form
                .require_mfa
                .connect_active_notify(move |_| revalidate());
        }
        {
            let weak = Rc::downgrade(self);
            self.form.preset.connect_selected_notify(move |_| {
                let Some(page) = weak.upgrade() else { return };
                let preset = page.form.preset();
                page.form
                    .issuer
                    .set_placeholder_text(Some(preset.issuer_placeholder()));
                page.form
                    .label
                    .set_placeholder_text(Some(&preset.default_label()));
                page.update_controls();
            });
        }
        let preset = self.form.preset();
        self.form
            .issuer
            .set_placeholder_text(Some(preset.issuer_placeholder()));
        self.form
            .label
            .set_placeholder_text(Some(&preset.default_label()));

        {
            let weak = Rc::downgrade(self);
            self.apply_button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.confirm_apply();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.test_button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.start_test();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.login.set_on_changed(Rc::new(move || {
                if let Some(page) = weak.upgrade() {
                    page.refresh();
                }
            }));
        }
        {
            let weak = Rc::downgrade(self);
            self.undo_button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.undo();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.discard_button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.discard();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.dismiss_button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.dismiss_notices();
                }
            });
        }
        self.links.set_idp_source({
            let weak = Rc::downgrade(self);
            Rc::new(move || {
                weak.upgrade()
                    .map(|page| page.form.name())
                    .unwrap_or_else(|| DEFAULT_IDP.into())
            })
        });
    }

    /// Re-read the state (no privileges needed) and fill the page.
    fn refresh(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        bg::run_bg(
            || metis_authctl::status::collect(&Paths::system()),
            move |status| {
                if let Some(page) = weak.upgrade() {
                    page.show_status(status);
                }
            },
        );
    }

    fn show_status(&self, status: Status) {
        tracing::debug!(mode = ?status.mode, problems = status.problems.len(), "sign-in status loaded");
        let kind = ModeKind::of(&status.mode);
        let index = match kind {
            ModeKind::Local => 0,
            ModeKind::LocalIdp => 1,
            ModeKind::Idp => 2,
        };
        self.mode_buttons[index].set_active(true);
        self.no_local_ack.set_active(kind == ModeKind::Idp);
        self.form
            .load(status.idp_name.as_deref(), status.idp.as_ref());
        self.login.show(&status.login);
        let banner = self.show_banner(&status);
        let problems = status
            .problems
            .iter()
            .map(|p| format!("• {p}"))
            .collect::<Vec<_>>()
            .join("\n");
        self.problems.set_text(&problems);
        self.problems.set_visible(banner && !problems.is_empty());
        *self.status.borrow_mut() = Some(status);
        *self.saved.borrow_mut() = Some(self.snapshot());
        self.update_controls();
    }

    fn set_banner(&self, tone: &str, icon: &str, title: &str, detail: &str) {
        for class in ["ok", "warn", "info"] {
            self.banner
                .remove_css_class(&format!("metis-settings-signin-banner-{class}"));
        }
        self.banner
            .add_css_class(&format!("metis-settings-signin-banner-{tone}"));
        self.banner_icon.set_icon_name(Some(icon));
        self.banner_title.set_text(title);
        self.banner_detail.set_text(detail);
        self.banner_detail.set_visible(!detail.is_empty());
    }

    /// Sign-in mode status under the login screen card. Hidden (returns
    /// false) until greetd starts the Metis greeter: the card covers that.
    fn show_banner(&self, status: &Status) -> bool {
        let current = tr(&render::describe(&status.mode));
        let shown = status.managed || status.flavor == Flavor::Nixos || status.login.configured;
        self.banner.set_visible(shown);
        if !shown {
            return false;
        }
        if status.managed {
            self.set_banner(
                "info",
                "emblem-readonly-symbolic",
                &tr("Sign-in is managed by your organisation"),
                &tr("These settings are read only. Current mode: %1.").replace("%1", &current),
            );
        } else if status.flavor == Flavor::Nixos {
            self.set_banner(
                "info",
                "dialog-information-symbolic",
                &tr("Sign-in mode comes from your NixOS configuration"),
                &tr("auth.json says: %1.").replace("%1", &current),
            );
        } else if status.login_screen_follows() {
            self.set_banner(
                "ok",
                "emblem-ok-symbolic",
                &tr("The login screen uses: %1").replace("%1", &current),
                "",
            );
        } else if status.stack.present && !status.stack.managed {
            self.set_banner(
                "warn",
                "dialog-warning-symbolic",
                &tr("/etc/pam.d/metis-greeter was edited by hand"),
                &tr(
                    "Applying replaces it (a backup is kept). Run metis-authctl status in a terminal for details.",
                ),
            );
        } else {
            self.set_banner(
                "warn",
                "dialog-warning-symbolic",
                &tr("The login screen does not match the saved settings"),
                &tr("Apply again to bring them back in line."),
            );
        }
        true
    }

    /// Validation, warnings and button states after any edit.
    fn update_controls(&self) {
        let kind = self.selected_kind();
        let needs_idp = kind != ModeKind::Local;
        let errors = self.form.validate(needs_idp);
        let managed = self.managed();
        let flavor = self.flavor();

        self.no_local_warning.set_visible(kind == ModeKind::Idp);
        let mode = self.selected_mode();
        self.nix_box.set_visible(flavor == Flavor::Nixos);
        self.nix_text
            .set_text(render::nix_snippet(&mode).trim_end());

        for button in &self.mode_buttons {
            button.set_sensitive(!managed && !self.busy.get());
        }
        self.form.set_sensitive(!managed && !self.busy.get());
        let test_blocker = if self.form.is_blank() {
            Some(tr("Fill in the issuer URL and client ID first."))
        } else if !errors.is_empty() {
            Some(tr("Fix the identity provider details first."))
        } else {
            None
        };
        self.test_button
            .set_sensitive(!self.busy.get() && test_blocker.is_none());
        self.test_button
            .set_tooltip_text(Some(&test_blocker.unwrap_or_else(|| {
                tr("Sign in with the details above in your browser or phone. Nothing is saved.")
            })));

        let blocked = if managed {
            Some(tr("Managed by your organisation."))
        } else if !errors.is_empty() {
            Some(if needs_idp {
                tr("Fix the identity provider details first.")
            } else {
                tr("Fix or clear the identity provider details first.")
            })
        } else if kind == ModeKind::Idp && !self.no_local_ack.is_active() {
            Some(tr(
                "Confirm you have another way in before switching to organisation accounts only.",
            ))
        } else {
            None
        };
        let summary = match &blocked {
            Some(reason) => reason.clone(),
            None if flavor == Flavor::Nixos => tr(
                "Saves the identity provider details to /etc/metis/auth.json. The mode itself is set in configuration.nix.",
            ),
            None => tr("Login screen after applying: %1. A backup of the current files is kept.")
                .replace("%1", &tr(&render::describe(&mode))),
        };
        self.apply_summary.set_text(&summary);
        let busy = self.busy.get();
        let dirty = self.is_dirty();
        self.apply_button.set_sensitive(blocked.is_none() && !busy);
        self.discard_button.set_sensitive(dirty && !busy);
        self.pending_row.set_visible(dirty || busy);
        self.pending_title.set_text(&tr("Unsaved changes"));
        self.update_bar();
    }

    fn change(&self, greetd_service: bool) -> AuthChange {
        let mode = self.selected_mode();
        let mut change = AuthChange::mode_only(mode);
        if !self.form.is_blank() {
            change.idp_name = Some(self.form.name());
            change.idp = Some(self.form.config());
        }
        change.greetd_service = greetd_service;
        change
    }

    fn confirm_apply(self: &Rc<Self>) {
        let change = self.change(false);
        let kind = self.selected_kind();
        let mut body = tr("The login screen will offer: %1.")
            .replace("%1", &tr(&render::describe(&change.mode)));
        body.push_str("\n\n");
        body.push_str(&tr(
            "Metis keeps a backup of the current files; you can undo right after applying, \
             or later with “sudo metis-authctl rollback”. Signed-in sessions are not affected.",
        ));
        if kind == ModeKind::Idp {
            body.push_str("\n\n");
            body.push_str(&tr(
                "Local passwords will stop working on the login screen.",
            ));
        }
        let weak = Rc::downgrade(self);
        let shown = dialog::confirm(
            &tr("Apply sign-in settings?"),
            &body,
            dialog::ConfirmButtons {
                cancel: tr("Cancel"),
                accept: tr("Apply"),
                accept_destructive: kind == ModeKind::Idp,
            },
            Rc::new(move || {
                if let Some(page) = weak.upgrade() {
                    page.apply(change.clone());
                }
            }),
            Rc::new(|| {}),
        );
        if !shown {
            self.apply(self.change(false));
        }
    }

    fn set_busy(&self, busy: bool, text: Option<&str>) {
        self.busy.set(busy);
        if let Some(text) = text {
            self.apply_summary.set_text(text);
        }
        if !busy {
            self.update_controls();
        } else {
            self.apply_button.set_sensitive(false);
            self.discard_button.set_sensitive(false);
            self.test_button.set_sensitive(false);
            self.pending_row.set_visible(true);
            self.pending_title.set_text(&tr("Applying…"));
            self.update_bar();
        }
    }

    /// The helper's lockout guard stays on (`confirm_no_local = false`): an
    /// IdP-only mode nobody could use is refused with `no_way_in`.
    fn apply(self: &Rc<Self>, change: AuthChange) {
        self.apply_error.set_visible(false);
        self.undo_bar.set_reveal_child(false);
        self.set_busy(true, Some(&tr("Waiting for administrator approval…")));
        let weak = Rc::downgrade(self);
        bg::run_bg(
            move || {
                metis_remote::ensure_polkit_agent();
                client::apply(&change, false)
            },
            move |result| {
                let Some(page) = weak.upgrade() else { return };
                page.set_busy(false, None);
                match result {
                    Ok(applied) if applied.changed.is_empty() => {
                        page.show_done(
                            &tr(
                                "Nothing to change — the login screen already uses these settings.",
                            ),
                            None,
                        );
                    }
                    Ok(applied) => {
                        page.show_done(
                            &tr("Saved. The login screen uses the new settings from the next sign-in."),
                            applied.backup,
                        );
                    }
                    Err(err) if err.is_cancelled() => {
                        page.show_error(&tr("Authorisation was cancelled; nothing changed."));
                    }
                    Err(err) => {
                        tracing::warn!(code = %err.code, %err.message, "sign-in apply failed");
                        page.show_error(&error_text(&err));
                    }
                }
                page.refresh();
            },
        );
    }

    fn show_done(&self, text: &str, backup: Option<String>) {
        self.undo_text.set_text(text);
        self.undo_button.set_visible(backup.is_some());
        *self.undo_stamp.borrow_mut() = backup;
        self.undo_bar.set_reveal_child(true);
        self.update_bar();
    }

    fn show_error(&self, text: &str) {
        self.apply_error.set_text(text);
        self.apply_error.set_visible(true);
        self.update_bar();
    }

    fn undo(self: &Rc<Self>) {
        let Some(stamp) = self.undo_stamp.borrow_mut().take() else {
            return;
        };
        self.undo_bar.set_reveal_child(false);
        self.set_busy(true, Some(&tr("Waiting for administrator approval…")));
        let weak = Rc::downgrade(self);
        bg::run_bg(
            move || {
                metis_remote::ensure_polkit_agent();
                client::rollback(&stamp).map_err(|e| (stamp, e))
            },
            move |result| {
                let Some(page) = weak.upgrade() else { return };
                page.set_busy(false, None);
                match result {
                    Ok(_) => page.show_done(&tr("Restored the previous sign-in settings."), None),
                    Err((stamp, err)) => {
                        // Keep the stamp so Undo can be retried.
                        if err.is_cancelled() {
                            page.show_error(&tr("Authorisation was cancelled; nothing changed."));
                        } else {
                            page.show_error(&error_text(&err));
                        }
                        page.show_done(&tr("Undo did not complete."), Some(stamp));
                    }
                }
                page.refresh();
            },
        );
    }

    fn start_test(self: &Rc<Self>) {
        if dialog::is_open() {
            return;
        }
        let idp = self.form.config();
        let name = self.form.name();
        let require_mfa = self.status.borrow().as_ref().is_some_and(|s| s.require_mfa);
        let links = self.links.clone();
        test_sheet::open(
            name,
            idp,
            require_mfa,
            links.known_links(),
            Rc::new(move |user: String, idp: String, sub: String| {
                links.open_link_sheet(Some(user), Some(idp), Some(sub));
            }),
        );
    }
}

/// Plain-language text for a helper error.
fn error_text(err: &client::ErrorBody) -> String {
    match err.code.as_str() {
        "no_way_in" => tr(
            "Nobody could sign in with this setup. Add a username pattern under Advanced, \
             or link at least one account below, then apply again.",
        ),
        "pam_module_missing" => tr(
            "pam_metis.so is not installed. Reinstall the session with run-metis.sh --install-session, or install the Metis package that ships it, then apply again.",
        ),
        "hand_edited" => tr(
            "/etc/pam.d/metis-greeter was changed by hand. Run “sudo metis-authctl apply --force” \
             from a terminal to replace it (a backup is kept).",
        ),
        "managed" => tr("Sign-in is managed by your organisation."),
        client::HELPER_MISSING => tr(
            "The sign-in helper (metis-authctl) is not installed. Install the Metis package, \
             or reinstall the development session with run-metis.sh --install-session.",
        ),
        "rolled_back" => tr("Applying failed and the previous files were restored: %1")
            .replace("%1", &err.message),
        _ => tr("Could not apply the sign-in settings: %1").replace("%1", &err.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_kind_round_trips() {
        for mode in [
            AuthMode::Local,
            AuthMode::LocalIdp("okta".into()),
            AuthMode::Idp("okta".into()),
        ] {
            assert_eq!(ModeKind::of(&mode).with_idp("okta"), mode);
        }
    }

    fn find_all(root: &gtk::Widget, class: &str, out: &mut Vec<gtk::Widget>) {
        if root.has_css_class(class) {
            out.push(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            find_all(&widget, class, out);
            child = widget.next_sibling();
        }
    }

    fn find(root: &gtk::Widget, class: &str) -> gtk::Widget {
        let mut out = Vec::new();
        find_all(root, class, &mut out);
        out.into_iter().next().expect(class)
    }

    fn first_of<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Option<T> {
        if let Ok(found) = root.clone().downcast::<T>() {
            return Some(found);
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = first_of(&widget) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }

    fn spin_until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            gtk::glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The page state must outlive `build()` (handlers hold weak refs), and
    /// the apply bar follows unsaved edits. Needs a display, e.g.
    /// `gtk4-broadwayd :9 & GDK_BACKEND=broadway BROADWAY_DISPLAY=:9
    /// cargo test -p metis-settings -- --ignored page_wires_up`.
    #[test]
    #[ignore = "needs a display"]
    fn page_wires_up() {
        gtk::init().expect("gtk init");
        let root = build();
        let login = find(&root, "metis-settings-signin-login-subtitle")
            .downcast::<gtk::Label>()
            .expect("label");
        spin_until("status loads", || {
            let text = login.text();
            !text.is_empty() && text != tr("Checking…")
        });
        let status = metis_authctl::status::collect(&Paths::system());
        let switch = first_of::<gtk::Switch>(&find(&root, "metis-settings-signin-login"))
            .expect("login screen switch");
        assert_eq!(switch.is_active(), status.login.enabled());
        assert_eq!(switch.is_active(), switch.state());

        let bar = root
            .last_child()
            .and_downcast::<gtk::Revealer>()
            .expect("apply bar");
        assert!(!bar.reveals_child(), "no edits yet");

        let mut modes = Vec::new();
        find_all(&root, "metis-settings-signin-mode", &mut modes);
        let modes: Vec<gtk::ToggleButton> = modes
            .into_iter()
            .map(|w| w.downcast().expect("toggle"))
            .collect();
        let other = modes
            .iter()
            .find(|b| !b.is_active())
            .expect("an unselected mode");
        other.emit_clicked();
        assert!(bar.reveals_child(), "edit shows the bar");

        let mut buttons = Vec::new();
        find_all(&bar.clone().upcast(), "flat", &mut buttons);
        let discard = buttons
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .find(|b| b.label().as_deref() == Some(tr("Discard").as_str()))
            .expect("discard");
        discard.emit_clicked();
        assert!(!other.is_active(), "discard restores the saved mode");
        assert!(!bar.reveals_child(), "nothing left to apply");
    }

    #[test]
    fn preset_from_issuer() {
        let mut idp = IdpConfig::default();
        assert_eq!(Preset::of(None), Preset::Okta);
        assert_eq!(Preset::of(Some(&idp)), Preset::Okta);
        idp.issuer = "https://acme.okta.com".into();
        assert_eq!(Preset::of(Some(&idp)), Preset::Okta);
        idp.issuer = "https://login.microsoftonline.com/x/v2.0".into();
        assert_eq!(Preset::of(Some(&idp)), Preset::Generic);
    }
}
