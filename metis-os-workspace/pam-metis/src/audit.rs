//! Audit trail. In the module every record goes to syslog (`authpriv`) via
//! `pam_syslog`; tests collect them in memory.
//!
//! Records carry usernames and reason codes only: never tokens, device
//! codes, user codes or e-mail addresses.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
}

pub trait Audit {
    fn log(&self, level: Level, message: &str);
}

/// Keep log lines single-line and bounded (a typed username is attacker
/// controlled).
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(128)
        .collect()
}

/// What to log for a typed login name: a local name as is, an e-mail
/// address only as a placeholder.
pub fn log_name(typed: &str) -> String {
    if typed.contains('@') {
        "<idp-account>".to_string()
    } else {
        sanitize(typed)
    }
}

#[cfg(test)]
pub(crate) mod memory {
    use std::cell::RefCell;

    use super::{Audit, Level};

    #[derive(Default)]
    pub struct MemoryAudit {
        pub records: RefCell<Vec<(Level, String)>>,
    }

    impl Audit for MemoryAudit {
        fn log(&self, level: Level, message: &str) {
            self.records.borrow_mut().push((level, message.to_string()));
        }
    }

    impl MemoryAudit {
        pub fn text(&self) -> String {
            self.records
                .borrow()
                .iter()
                .map(|(_, m)| m.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitises_names() {
        assert_eq!(sanitize("a\nb\u{1b}c"), "a?b?c");
        assert_eq!(sanitize(&"x".repeat(500)).len(), 128);
        assert_eq!(log_name("dr@acme.com"), "<idp-account>");
        assert_eq!(log_name("drose"), "drose");
    }
}
