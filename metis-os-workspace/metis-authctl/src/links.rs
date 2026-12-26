//! Account links (`/var/lib/metis/auth/users.json`, root 0600) through
//! `pam_metis::links`, which owns the format and its safety rules.

use serde::{Deserialize, Serialize};

use crate::AuthctlError;
use crate::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkEntry {
    pub user: String,
    pub idp: String,
    pub sub: String,
    /// The local account exists (NSS lookup).
    pub account_exists: bool,
}

pub fn list(paths: &Paths) -> Result<Vec<LinkEntry>, AuthctlError> {
    let table = pam_metis::links::load(&paths.links, paths.owner)?;
    Ok(table
        .into_iter()
        .map(|(user, link)| LinkEntry {
            account_exists: crate::accounts::account_uid(&user).is_some(),
            user,
            idp: link.idp,
            sub: link.sub,
        })
        .collect())
}

/// Number of links for one IdP (the work-account-only guard).
pub fn count_for(paths: &Paths, idp: &str) -> Result<usize, AuthctlError> {
    let table = pam_metis::links::load(&paths.links, paths.owner)?;
    Ok(table.values().filter(|l| l.idp == idp).count())
}

/// Link a local account. The account must exist; `pam_metis::links` refuses
/// to rebind a subject or replace an existing link.
pub fn link(paths: &Paths, user: &str, idp: &str, sub: &str) -> Result<(), AuthctlError> {
    link_with_email(paths, user, idp, sub, None)
}

pub fn link_with_email(
    paths: &Paths,
    user: &str,
    idp: &str,
    sub: &str,
    email: Option<&str>,
) -> Result<(), AuthctlError> {
    crate::model::validate_idp_name(idp)?;
    if crate::accounts::account_uid(user).is_none() {
        return Err(AuthctlError::Invalid(format!(
            "there is no local account named {user:?}"
        )));
    }
    pam_metis::links::link_account_with_email(&paths.links, paths.owner, user, idp, sub, email)?;
    Ok(())
}

/// The link for one local account, if any.
pub fn for_user(paths: &Paths, user: &str) -> Result<Option<LinkEntry>, AuthctlError> {
    let table = pam_metis::links::load(&paths.links, paths.owner)?;
    Ok(table.get(user).map(|link| LinkEntry {
        user: user.to_string(),
        idp: link.idp.clone(),
        sub: link.sub.clone(),
        account_exists: crate::accounts::account_uid(user).is_some(),
    }))
}

/// Returns whether a link was removed.
pub fn unlink(paths: &Paths, user: &str) -> Result<bool, AuthctlError> {
    Ok(pam_metis::links::unlink_account(
        &paths.links,
        paths.owner,
        user,
    )?)
}
