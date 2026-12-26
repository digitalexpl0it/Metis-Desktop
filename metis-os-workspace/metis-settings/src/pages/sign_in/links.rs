//! Linked accounts: which IdP identity (`sub`) signs in as which local
//! account. The table is root-only (`/var/lib/metis/auth/users.json`), so
//! listing and editing both go through `pkexec metis-authctl`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use metis_authctl::client;
use metis_authctl::links::LinkEntry;
use metis_i18n::tr;
use metis_oidc::mapping::{Link, LinkTable};

use crate::{bg, dialog, ui};

pub struct LinksSection {
    list: gtk::Box,
    load: gtk::Button,
    add: gtk::Button,
    message: gtk::Label,
    idp_source: RefCell<Option<Rc<dyn Fn() -> String>>>,
    /// Last list shown on this page, so Test sign-in can map a linked
    /// account and link/unlink do not ask for a second administrator password.
    entries: RefCell<Option<Vec<LinkEntry>>>,
}

impl LinksSection {
    pub fn new() -> Rc<Self> {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("metis-settings-list");
        list.set_visible(false);
        let load = gtk::Button::with_label(&tr("Show linked accounts"));
        let add = gtk::Button::with_label(&tr("Link account…"));
        let message = ui::hint(&tr(
            "Linking ties one person at the identity provider to one local account, \
             without a username pattern. Viewing links needs administrator approval.",
        ));
        Rc::new(Self {
            list,
            load,
            add,
            message,
            idp_source: RefCell::new(None),
            entries: RefCell::new(None),
        })
    }

    /// Links already loaded on this page, if any. `None` means Settings has
    /// not listed them yet (that needs administrator approval).
    pub fn known_links(&self) -> Option<LinkTable> {
        self.entries.borrow().as_ref().map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    (
                        entry.user.clone(),
                        Link {
                            idp: entry.idp.clone(),
                            sub: entry.sub.clone(),
                            email: None,
                        },
                    )
                })
                .collect()
        })
    }

    fn remember_link(self: &Rc<Self>, user: String, idp: String, sub: String) {
        let mut entries = self.entries.borrow().clone().unwrap_or_default();
        entries.retain(|entry| entry.user != user);
        entries.push(LinkEntry {
            user,
            idp,
            sub,
            account_exists: true,
        });
        entries.sort_by(|a, b| a.user.cmp(&b.user));
        self.load.set_label(&tr("Refresh"));
        self.show(&entries);
    }

    fn forget_link(self: &Rc<Self>, user: &str) {
        let Some(mut entries) = self.entries.borrow().clone() else {
            return;
        };
        entries.retain(|entry| entry.user != user);
        self.show(&entries);
    }

    pub fn set_idp_source(&self, source: Rc<dyn Fn() -> String>) {
        *self.idp_source.borrow_mut() = Some(source);
    }

    fn current_idp(&self) -> String {
        self.idp_source
            .borrow()
            .as_ref()
            .map_or_else(|| "okta".into(), |f| f())
    }

    pub fn widget(self: &Rc<Self>) -> gtk::Box {
        let (card, body) = ui::section_with_icon(&tr("Linked accounts"), "system-users-symbolic");
        body.append(&self.message);
        body.append(&self.list);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("metis-settings-actions");
        actions.set_halign(gtk::Align::End);
        actions.append(&self.load);
        actions.append(&self.add);
        body.append(&actions);
        {
            let weak = Rc::downgrade(self);
            self.load.connect_clicked(move |_| {
                if let Some(section) = weak.upgrade() {
                    section.reload();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.add.connect_clicked(move |_| {
                if let Some(section) = weak.upgrade() {
                    section.open_link_sheet(None, None, None);
                }
            });
        }
        card
    }

    fn set_busy(&self, busy: bool) {
        self.load.set_sensitive(!busy);
        self.add.set_sensitive(!busy);
    }

    pub fn reload(self: &Rc<Self>) {
        self.set_busy(true);
        self.message
            .set_text(&tr("Waiting for administrator approval…"));
        let weak = Rc::downgrade(self);
        bg::run_bg(
            || {
                metis_remote::ensure_polkit_agent();
                client::list_links()
            },
            move |result| {
                let Some(section) = weak.upgrade() else {
                    return;
                };
                section.set_busy(false);
                match result {
                    Ok(entries) => {
                        section.load.set_label(&tr("Refresh"));
                        section.show(&entries);
                    }
                    Err(err) if err.is_cancelled() => {
                        section
                            .message
                            .set_text(&tr("Authorisation was cancelled."));
                    }
                    Err(err) if err.code == client::HELPER_MISSING => {
                        section.message.set_text(&super::error_text(&err));
                    }
                    Err(err) => {
                        tracing::warn!(code = %err.code, %err.message, "list links failed");
                        section.message.set_text(
                            &tr("Could not read linked accounts: %1").replace("%1", &err.message),
                        );
                    }
                }
            },
        );
    }

    fn show(self: &Rc<Self>, entries: &[LinkEntry]) {
        *self.entries.borrow_mut() = Some(entries.to_vec());
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.list.set_visible(!entries.is_empty());
        self.message.set_text(&if entries.is_empty() {
            tr("No accounts are linked yet.")
        } else {
            tr("%1 linked account(s).").replace("%1", &entries.len().to_string())
        });
        for (i, entry) in entries.iter().enumerate() {
            if i > 0 {
                self.list
                    .append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            self.list.append(&self.row(entry));
        }
    }

    fn row(self: &Rc<Self>, entry: &LinkEntry) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("metis-settings-row");
        let icon = gtk::Image::from_icon_name("avatar-default-symbolic");
        icon.set_pixel_size(24);
        row.append(&icon);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let user = gtk::Label::new(Some(&entry.user));
        user.set_xalign(0.0);
        user.add_css_class("metis-settings-row-title");
        text.append(&user);
        let detail = format!("{} · {}", entry.idp, entry.sub);
        let sub = gtk::Label::new(Some(&detail));
        sub.set_xalign(0.0);
        sub.set_selectable(true);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        sub.add_css_class("metis-settings-hint");
        text.append(&sub);
        if !entry.account_exists {
            let missing = gtk::Label::new(Some(&tr("No local account with this name")));
            missing.set_xalign(0.0);
            missing.add_css_class("metis-settings-error");
            text.append(&missing);
        }
        row.append(&text);
        let remove = gtk::Button::with_label(&tr("Unlink"));
        remove.add_css_class("flat");
        remove.add_css_class("destructive-action");
        remove.set_valign(gtk::Align::Center);
        let user = entry.user.clone();
        let weak = Rc::downgrade(self);
        remove.connect_clicked(move |_| {
            let Some(section) = weak.upgrade() else {
                return;
            };
            section.confirm_unlink(user.clone());
        });
        row.append(&remove);
        row
    }

    fn confirm_unlink(self: &Rc<Self>, user: String) {
        let weak = Rc::downgrade(self);
        let body = tr("%1 will no longer be able to sign in with the identity provider unless a username pattern maps them.")
            .replace("%1", &user);
        dialog::confirm(
            &tr("Unlink account?"),
            &body,
            dialog::ConfirmButtons {
                cancel: tr("Cancel"),
                accept: tr("Unlink"),
                accept_destructive: true,
            },
            Rc::new(move || {
                let Some(section) = weak.upgrade() else {
                    return;
                };
                section.set_busy(true);
                let user = user.clone();
                let unlinked = user.clone();
                let weak = Rc::downgrade(&section);
                bg::run_bg(
                    move || {
                        metis_remote::ensure_polkit_agent();
                        client::unlink(&user)
                    },
                    move |result| {
                        let Some(section) = weak.upgrade() else {
                            return;
                        };
                        section.set_busy(false);
                        match result {
                            Ok(_) => section.forget_link(&unlinked),
                            Err(err) if err.is_cancelled() => {}
                            Err(err) if err.code == client::HELPER_MISSING => {
                                section.message.set_text(&super::error_text(&err));
                            }
                            Err(err) => section
                                .message
                                .set_text(&tr("Could not unlink: %1").replace("%1", &err.message)),
                        }
                    },
                );
            }),
            Rc::new(|| {}),
        );
    }

    /// Sheet to link `sub` at `idp` to a local account (prefilled from a
    /// Test sign-in when known).
    pub fn open_link_sheet(
        self: &Rc<Self>,
        user: Option<String>,
        idp: Option<String>,
        sub: Option<String>,
    ) {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&ui::hint(&tr(
            "The subject is the identity provider's permanent ID for the person (Okta: the user ID \
             starting with 00u). Test sign-in shows it.",
        )));
        let user_entry = gtk::Entry::builder()
            .placeholder_text(tr("Local username"))
            .hexpand(true)
            .build();
        ui::swallow_empty_backspace(&user_entry);
        let sub_entry = gtk::Entry::builder()
            .placeholder_text(tr("Subject (sub)"))
            .hexpand(true)
            .build();
        ui::swallow_empty_backspace(&sub_entry);
        let idp_entry = gtk::Entry::builder().hexpand(true).build();
        ui::swallow_empty_backspace(&idp_entry);
        user_entry.set_text(user.as_deref().unwrap_or_default());
        sub_entry.set_text(sub.as_deref().unwrap_or_default());
        idp_entry.set_text(&idp.unwrap_or_else(|| self.current_idp()));
        body.append(&ui::row(&tr("Local account"), &user_entry));
        body.append(&ui::row(&tr("Subject"), &sub_entry));
        body.append(&ui::row(&tr("Identity provider"), &idp_entry));
        let error = gtk::Label::new(None);
        error.add_css_class("metis-settings-error");
        error.set_wrap(true);
        error.set_xalign(0.0);
        error.set_visible(false);
        body.append(&error);
        let save = gtk::Button::with_label(&tr("Link"));
        save.add_css_class("suggested-action");
        save.set_halign(gtk::Align::End);
        body.append(&save);

        let weak = Rc::downgrade(self);
        save.connect_clicked(move |button| {
            let user = user_entry.text().trim().to_string();
            let sub = sub_entry.text().trim().to_string();
            let idp = idp_entry.text().trim().to_string();
            if user.is_empty() || sub.is_empty() || idp.is_empty() {
                error.set_text(&tr("Fill in the account, subject and identity provider."));
                error.set_visible(true);
                return;
            }
            button.set_sensitive(false);
            error.set_text(&tr("Waiting for administrator approval…"));
            error.set_visible(true);
            let button = button.clone();
            let error = error.clone();
            let weak = weak.clone();
            let linked_user = user.clone();
            let linked_idp = idp.clone();
            let linked_sub = sub.clone();
            bg::run_bg(
                move || {
                    metis_remote::ensure_polkit_agent();
                    client::link(&user, &idp, &sub)
                },
                move |result| {
                    button.set_sensitive(true);
                    match result {
                        Ok(_) => {
                            dialog::dismiss(false);
                            if let Some(section) = weak.upgrade() {
                                section.remember_link(
                                    linked_user.clone(),
                                    linked_idp.clone(),
                                    linked_sub.clone(),
                                );
                            }
                        }
                        Err(err) if err.is_cancelled() => {
                            error.set_text(&tr("Authorisation was cancelled."));
                        }
                        Err(err) if err.code == client::HELPER_MISSING => {
                            error.set_text(&super::error_text(&err));
                        }
                        Err(err) => error.set_text(&err.message),
                    }
                },
            );
        });
        let _ = dialog::present(&tr("Link account"), &body, Rc::new(|| {}));
    }
}
