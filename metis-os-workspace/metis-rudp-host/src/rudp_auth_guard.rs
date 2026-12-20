//! Auth rate limiting for the Metis Remote (RUDP) host.
//!
//! Pure logic — no Quinn/PAM. Caps concurrent unauthenticated handshakes (global
//! and per peer) and authenticated sessions, and throttles password guessing on
//! three axes so rotating source addresses does not reset the budget:
//!
//! - **per peer** — exact IPv4, or the IPv6 `/64` (one customer allocation);
//! - **per username** — only allowlisted names are tracked, so the map stays
//!   bounded by the allowlist;
//! - **global** — total failures per window across every peer.
//!
//! Lockouts emit [`metis_protocol::RudpRejectReason::RateLimited`].

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

/// Failed PAM/auth attempts per peer inside [`FAIL_WINDOW`] before lockout.
pub const MAX_FAILS_PER_WINDOW: usize = 5;
/// Sliding window for counting per-peer and global failures.
pub const FAIL_WINDOW: Duration = Duration::from_secs(60);
/// How long a peer stays locked out after tripping the failure budget.
pub const LOCKOUT: Duration = Duration::from_secs(60);
/// Failures for one allowlisted username inside [`USER_FAIL_WINDOW`] before lockout.
pub const MAX_USER_FAILS_PER_WINDOW: usize = 10;
/// Sliding window for per-username failures.
pub const USER_FAIL_WINDOW: Duration = Duration::from_secs(10 * 60);
/// How long a username stays locked out (from every peer).
pub const USER_LOCKOUT: Duration = Duration::from_secs(5 * 60);
/// Failures across all peers inside [`FAIL_WINDOW`] before new handshakes are refused.
pub const MAX_GLOBAL_FAILS_PER_WINDOW: usize = 30;
/// Concurrent TLS connections mid-auth (Hello → SessionOk).
pub const MAX_IN_FLIGHT_AUTH: usize = 8;
/// Concurrent mid-auth handshakes from one peer, so a single host cannot hold
/// every [`MAX_IN_FLIGHT_AUTH`] slot.
pub const MAX_IN_FLIGHT_PER_PEER: usize = 2;
/// Concurrent authenticated sessions.
pub const MAX_AUTHENTICATED_SESSIONS: usize = 4;
/// Wall-clock budget for a whole handshake (control stream → SessionOk). Stalled
/// handshakes count as failures.
pub const AUTH_DEADLINE: Duration = Duration::from_secs(20);
/// Base delay after a failed auth; doubles per failure in the window (capped).
pub const BASE_BACKOFF: Duration = Duration::from_millis(400);
const MAX_BACKOFF_EXP: u32 = 4; // 400ms * 2^4 = 6.4s

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthAdmitDeny {
    /// Peer, or the host as a whole, is in lockout — send `rate_limited`.
    RateLimited,
    /// Too many handshakes or sessions — close without PAM.
    CapExceeded,
}

/// Rate-limit bucket for a peer address: IPv4 (incl. IPv4-mapped IPv6) as-is,
/// native IPv6 truncated to its `/64`.
pub fn peer_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let prefix = u128::from(v6) & !((1u128 << 64) - 1);
                IpAddr::V6(Ipv6Addr::from(prefix))
            }
        },
    }
}

#[derive(Debug, Default)]
struct FailState {
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

impl FailState {
    fn evict(&mut self, now: Instant, window: Duration) {
        while let Some(&front) = self.failures.front() {
            if now.saturating_duration_since(front) >= window {
                self.failures.pop_front();
            } else {
                break;
            }
        }
        if self.locked_until.is_some_and(|u| u <= now) {
            self.locked_until = None;
        }
    }

    fn is_locked(&self, now: Instant) -> bool {
        self.locked_until.is_some_and(|until| until > now)
    }

    /// Push a failure; trips the lockout at `max`. Returns failures in window.
    fn record(&mut self, now: Instant, window: Duration, max: usize, lockout: Duration) -> usize {
        self.failures.push_back(now);
        self.evict(now, window);
        let n = self.failures.len();
        if n >= max {
            self.locked_until = Some(now + lockout);
            self.failures.clear();
        }
        n
    }

    fn clear(&mut self) {
        self.failures.clear();
        self.locked_until = None;
    }

    fn is_idle(&self) -> bool {
        self.failures.is_empty() && self.locked_until.is_none()
    }
}

#[derive(Debug, Default)]
struct PeerState {
    fails: FailState,
    in_flight: usize,
}

/// Shared host-side auth admission state.
#[derive(Debug, Default)]
pub struct AuthGuard {
    peers: HashMap<IpAddr, PeerState>,
    users: HashMap<String, FailState>,
    global_failures: VecDeque<Instant>,
    in_flight: usize,
    sessions: usize,
}

impl AuthGuard {
    /// Admit a new auth handshake for `ip`. Takes a global and a per-peer
    /// in-flight slot on success; release with [`Self::end_auth_attempt`].
    pub fn try_begin_auth(&mut self, ip: IpAddr, now: Instant) -> Result<(), AuthAdmitDeny> {
        self.evict_stale(now);
        let key = peer_key(ip);
        if self.is_locked_out(ip, now) || self.global_failures.len() >= MAX_GLOBAL_FAILS_PER_WINDOW
        {
            return Err(AuthAdmitDeny::RateLimited);
        }
        if self.sessions >= MAX_AUTHENTICATED_SESSIONS || self.in_flight >= MAX_IN_FLIGHT_AUTH {
            return Err(AuthAdmitDeny::CapExceeded);
        }
        let peer = self.peers.entry(key).or_default();
        if peer.in_flight >= MAX_IN_FLIGHT_PER_PEER {
            return Err(AuthAdmitDeny::CapExceeded);
        }
        peer.in_flight += 1;
        self.in_flight += 1;
        Ok(())
    }

    /// Release the in-flight slots taken by [`Self::try_begin_auth`] for `ip`.
    pub fn end_auth_attempt(&mut self, ip: IpAddr) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if let Some(peer) = self.peers.get_mut(&peer_key(ip)) {
            peer.in_flight = peer.in_flight.saturating_sub(1);
        }
    }

    /// Record a failed auth for `ip` and, when known to be allowlisted,
    /// `username`. Returns how long the caller should sleep before replying.
    pub fn record_failure(&mut self, ip: IpAddr, username: Option<&str>, now: Instant) -> Duration {
        self.global_failures.push_back(now);
        self.evict_global(now);
        while self.global_failures.len() > MAX_GLOBAL_FAILS_PER_WINDOW {
            self.global_failures.pop_front();
        }
        if let Some(user) = username {
            self.users.entry(user.to_owned()).or_default().record(
                now,
                USER_FAIL_WINDOW,
                MAX_USER_FAILS_PER_WINDOW,
                USER_LOCKOUT,
            );
        }
        let n = self.peers.entry(peer_key(ip)).or_default().fails.record(
            now,
            FAIL_WINDOW,
            MAX_FAILS_PER_WINDOW,
            LOCKOUT,
        );
        backoff_for_failures(n)
    }

    /// Clear failure streaks after a successful PAM auth.
    pub fn record_success(&mut self, ip: IpAddr, username: &str) {
        if let Some(peer) = self.peers.get_mut(&peer_key(ip)) {
            peer.fails.clear();
        }
        self.users.remove(username);
    }

    /// Reserve an authenticated session slot. Call after successful PAM, before
    /// exposing the session. Returns false if the session cap is full.
    pub fn try_begin_session(&mut self) -> bool {
        if self.sessions >= MAX_AUTHENTICATED_SESSIONS {
            return false;
        }
        self.sessions += 1;
        true
    }

    pub fn end_session(&mut self) {
        self.sessions = self.sessions.saturating_sub(1);
    }

    pub fn is_locked_out(&self, ip: IpAddr, now: Instant) -> bool {
        self.peers
            .get(&peer_key(ip))
            .is_some_and(|p| p.fails.is_locked(now))
    }

    /// `true` while `username` is locked out after too many failures (any peer).
    pub fn is_user_locked_out(&self, username: &str, now: Instant) -> bool {
        self.users.get(username).is_some_and(|u| u.is_locked(now))
    }

    #[cfg(test)]
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    #[cfg(test)]
    pub fn session_count(&self) -> usize {
        self.sessions
    }

    fn evict_global(&mut self, now: Instant) {
        while let Some(&front) = self.global_failures.front() {
            if now.saturating_duration_since(front) >= FAIL_WINDOW {
                self.global_failures.pop_front();
            } else {
                break;
            }
        }
    }

    fn evict_stale(&mut self, now: Instant) {
        self.evict_global(now);
        self.peers.retain(|_, peer| {
            peer.fails.evict(now, FAIL_WINDOW);
            !peer.fails.is_idle() || peer.in_flight > 0
        });
        self.users.retain(|_, user| {
            user.evict(now, USER_FAIL_WINDOW);
            !user.is_idle()
        });
    }
}

/// Backoff after `failure_count` failures in the window (1-based after record).
pub fn backoff_for_failures(failure_count: usize) -> Duration {
    if failure_count == 0 {
        return BASE_BACKOFF;
    }
    let exp = (failure_count.saturating_sub(1) as u32).min(MAX_BACKOFF_EXP);
    BASE_BACKOFF * 2u32.pow(exp)
}

/// RAII: releases the in-flight slots on drop.
pub struct InFlightAuthGuard {
    guard: std::sync::Arc<std::sync::Mutex<AuthGuard>>,
    ip: IpAddr,
    active: bool,
}

impl InFlightAuthGuard {
    pub fn new(guard: std::sync::Arc<std::sync::Mutex<AuthGuard>>, ip: IpAddr) -> Self {
        Self {
            guard,
            ip,
            active: true,
        }
    }

    /// Release the slots now (e.g. once an authenticated session slot is held).
    pub fn release(mut self) {
        self.end();
    }

    fn end(&mut self) {
        if std::mem::take(&mut self.active)
            && let Ok(mut g) = self.guard.lock()
        {
            g.end_auth_attempt(self.ip);
        }
    }
}

impl Drop for InFlightAuthGuard {
    fn drop(&mut self) {
        self.end();
    }
}

/// RAII: decrements authenticated session count on drop.
pub struct AuthSessionSlot {
    guard: std::sync::Arc<std::sync::Mutex<AuthGuard>>,
}

impl AuthSessionSlot {
    pub fn new(guard: std::sync::Arc<std::sync::Mutex<AuthGuard>>) -> Self {
        Self { guard }
    }
}

impl Drop for AuthSessionSlot {
    fn drop(&mut self) {
        if let Ok(mut g) = self.guard.lock() {
            g.end_session();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn ip() -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50))
    }

    fn v4(last: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, last))
    }

    #[test]
    fn lockout_after_max_fails() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for _ in 0..MAX_FAILS_PER_WINDOW {
            assert!(g.try_begin_auth(ip(), t0).is_ok());
            let backoff = g.record_failure(ip(), None, t0);
            assert!(backoff >= BASE_BACKOFF);
            g.end_auth_attempt(ip());
        }
        assert!(g.is_locked_out(ip(), t0 + Duration::from_millis(10)));
        assert_eq!(
            g.try_begin_auth(ip(), t0 + Duration::from_millis(10)),
            Err(AuthAdmitDeny::RateLimited)
        );
        assert!(
            g.try_begin_auth(ip(), t0 + LOCKOUT + Duration::from_millis(1))
                .is_ok()
        );
        g.end_auth_attempt(ip());
    }

    #[test]
    fn helpers_report_counts() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        assert_eq!(g.in_flight(), 0);
        assert_eq!(g.session_count(), 0);
        assert!(g.try_begin_auth(ip(), t0).is_ok());
        assert_eq!(g.in_flight(), 1);
        assert!(g.try_begin_session());
        assert_eq!(g.session_count(), 1);
        g.end_auth_attempt(ip());
        g.end_session();
    }

    #[test]
    fn success_clears_streak() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(g.try_begin_auth(ip(), t0).is_ok());
            let _ = g.record_failure(ip(), Some("alice"), t0);
            g.end_auth_attempt(ip());
        }
        assert!(g.try_begin_auth(ip(), t0).is_ok());
        g.record_success(ip(), "alice");
        g.end_auth_attempt(ip());
        // Four more failures needed for lockout (streak reset).
        for _ in 0..4 {
            assert!(g.try_begin_auth(ip(), t0).is_ok());
            let _ = g.record_failure(ip(), Some("alice"), t0);
            g.end_auth_attempt(ip());
        }
        assert!(!g.is_locked_out(ip(), t0));
        assert!(!g.is_user_locked_out("alice", t0));
    }

    #[test]
    fn in_flight_cap() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for i in 0..MAX_IN_FLIGHT_AUTH {
            assert!(g.try_begin_auth(v4(i as u8 + 1), t0).is_ok());
        }
        assert_eq!(
            g.try_begin_auth(v4(200), t0),
            Err(AuthAdmitDeny::CapExceeded)
        );
        g.end_auth_attempt(v4(1));
        assert!(g.try_begin_auth(v4(200), t0).is_ok());
    }

    #[test]
    fn per_peer_in_flight_cap() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for _ in 0..MAX_IN_FLIGHT_PER_PEER {
            assert!(g.try_begin_auth(ip(), t0).is_ok());
        }
        assert_eq!(g.try_begin_auth(ip(), t0), Err(AuthAdmitDeny::CapExceeded));
        // Another peer still gets in.
        assert!(g.try_begin_auth(v4(9), t0).is_ok());
        g.end_auth_attempt(ip());
        assert!(g.try_begin_auth(ip(), t0).is_ok());
    }

    #[test]
    fn in_flight_peer_state_survives_eviction() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        assert!(g.try_begin_auth(ip(), t0).is_ok());
        assert!(g.try_begin_auth(ip(), t0).is_ok());
        // A later admission sweeps stale state; held slots must not be forgotten.
        let later = t0 + FAIL_WINDOW + LOCKOUT;
        assert_eq!(
            g.try_begin_auth(ip(), later),
            Err(AuthAdmitDeny::CapExceeded)
        );
    }

    #[test]
    fn ipv6_slash64_shares_budget() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        let addr = |host: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, host));
        for host in 0..MAX_FAILS_PER_WINDOW as u16 {
            assert!(g.try_begin_auth(addr(host + 1), t0).is_ok());
            let _ = g.record_failure(addr(host + 1), None, t0);
            g.end_auth_attempt(addr(host + 1));
        }
        assert_eq!(
            g.try_begin_auth(addr(0xbeef), t0),
            Err(AuthAdmitDeny::RateLimited)
        );
        let other_prefix = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 3, 0, 0, 0, 1));
        assert!(g.try_begin_auth(other_prefix, t0).is_ok());
    }

    #[test]
    fn ipv4_mapped_v6_matches_v4() {
        let mapped = IpAddr::V6(Ipv4Addr::new(192, 168, 1, 50).to_ipv6_mapped());
        assert_eq!(peer_key(mapped), ip());
    }

    #[test]
    fn username_lockout_spans_peers() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for i in 0..MAX_USER_FAILS_PER_WINDOW {
            let peer = v4(i as u8 + 1);
            assert!(g.try_begin_auth(peer, t0).is_ok());
            let _ = g.record_failure(peer, Some("alice"), t0);
            g.end_auth_attempt(peer);
        }
        assert!(g.is_user_locked_out("alice", t0));
        assert!(!g.is_user_locked_out("bob", t0));
        assert!(!g.is_user_locked_out("alice", t0 + USER_LOCKOUT + Duration::from_secs(1)));
    }

    #[test]
    fn global_budget_trips_rate_limit() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for i in 0..MAX_GLOBAL_FAILS_PER_WINDOW {
            let peer = IpAddr::V4(Ipv4Addr::new(172, 16, (i / 250) as u8, (i % 250) as u8 + 1));
            let _ = g.record_failure(peer, None, t0);
        }
        assert_eq!(
            g.try_begin_auth(v4(77), t0),
            Err(AuthAdmitDeny::RateLimited)
        );
        assert!(
            g.try_begin_auth(v4(77), t0 + FAIL_WINDOW + Duration::from_millis(1))
                .is_ok()
        );
    }

    #[test]
    fn session_cap_blocks_before_pam() {
        let mut g = AuthGuard::default();
        let t0 = Instant::now();
        for _ in 0..MAX_AUTHENTICATED_SESSIONS {
            assert!(g.try_begin_session());
        }
        assert_eq!(g.try_begin_auth(ip(), t0), Err(AuthAdmitDeny::CapExceeded));
        g.end_session();
        assert!(g.try_begin_auth(ip(), t0).is_ok());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(backoff_for_failures(1), Duration::from_millis(400));
        assert_eq!(backoff_for_failures(2), Duration::from_millis(800));
        assert_eq!(backoff_for_failures(5), Duration::from_millis(6400));
        assert_eq!(backoff_for_failures(99), Duration::from_millis(6400));
    }
}
