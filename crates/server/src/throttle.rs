//! Limits on guessing (DESIGN §12): failures per address, per account and address, and per account
//! over all addresses. In memory only: a restart forgets them.
//!
//! An attempt is counted as a failure when it starts and taken back when it succeeds, so sending
//! many at once, or hanging up before the answer, buys nothing. Every method takes the time, so
//! tests need not wait.

use ambar_core::{AmbarError, Code, Result, paths};
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PER_ADDRESS: usize = 10;
const ADDRESS_WINDOW: Duration = Duration::from_secs(60);
const PER_PAIR: usize = 10;
const PER_ACCOUNT: usize = 100;
const ACCOUNT_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Distance between the sign-ins of an account that is being attacked.
const PACE: Duration = Duration::from_secs(1);
/// Longest wait in that queue, well within the client's own timeout.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Keys each map holds. Beyond it those with the fewest failures go, and among them the ones quiet for
/// longest: pushing a counter out takes thousands of others that count as much.
const MAX_KEYS: usize = 10_000;

/// The name as typed, whether or not there is such an account. Hashed, so a key has a fixed size.
type Account = [u8; 32];

fn account(name: &str) -> Account {
    *blake3::hash(paths::key(name.trim()).as_bytes()).as_bytes()
}

/// Recent failures by key.
struct Window<K> {
    limit: usize,
    span: Duration,
    m: HashMap<K, VecDeque<Instant>>,
}

impl<K: Hash + Eq + Copy> Window<K> {
    fn new(limit: usize, span: Duration) -> Self {
        Self { limit, span, m: HashMap::new() }
    }

    fn full(&mut self, k: &K, now: Instant) -> bool {
        let Some(v) = self.m.get_mut(k) else { return false };
        while v.front().is_some_and(|t| now.saturating_duration_since(*t) >= self.span) {
            v.pop_front();
        }
        if v.is_empty() {
            self.m.remove(k);
            return false;
        }
        v.len() >= self.limit
    }

    fn add(&mut self, k: K, now: Instant) {
        if self.m.len() >= MAX_KEYS && !self.m.contains_key(&k) {
            let span = self.span;
            self.m.retain(|_, v| v.back().is_some_and(|t| now.saturating_duration_since(*t) < span));
            make_room(&mut self.m, |v| (v.len(), v.back().copied()));
        }
        let v = self.m.entry(k).or_default();
        v.push_back(now);
        // Slowed-down accounts go on collecting failures, at about one a second. All of them stay, so
        // that taking one back never makes a full window look less full than it is.
        if v.len() > self.limit + ACCOUNT_WINDOW.as_secs() as usize * 2 {
            v.pop_front();
        }
    }

    fn take_back(&mut self, k: &K, at: Instant) {
        if let Some(v) = self.m.get_mut(k) {
            if let Some(i) = v.iter().position(|t| *t == at) {
                v.remove(i);
            }
            if v.is_empty() {
                self.m.remove(k);
            }
        }
    }
}

/// Makes room in a full map: the tenth worth least goes, so a flood pays for the search rarely.
fn make_room<K: Hash + Eq + Copy, V, T: Ord + Copy>(m: &mut HashMap<K, V>, worth: impl Fn(&V) -> T) {
    if m.len() < MAX_KEYS {
        return;
    }
    let mut all: Vec<(T, K)> = m.iter().map(|(k, v)| (worth(v), *k)).collect();
    let n = MAX_KEYS / 10;
    all.select_nth_unstable_by_key(n, |(t, _)| *t);
    for (_, k) in &all[..=n] {
        m.remove(k);
    }
}

struct Inner {
    addresses: Window<IpAddr>,
    pairs: Window<(Account, IpAddr)>,
    accounts: Window<Account>,
    /// When the next sign-in of a slowed-down account may run.
    next: HashMap<Account, Instant>,
    /// Where an account signed in successfully: its owner's usual places skip the slow-down that
    /// strangers cause.
    known: HashMap<(Account, IpAddr), Instant>,
}

pub struct Throttle(Mutex<Inner>);

impl Default for Throttle {
    fn default() -> Self {
        Self(Mutex::new(Inner {
            addresses: Window::new(PER_ADDRESS, ADDRESS_WINDOW),
            pairs: Window::new(PER_PAIR, ACCOUNT_WINDOW),
            accounts: Window::new(PER_ACCOUNT, ACCOUNT_WINDOW),
            next: HashMap::new(),
            known: HashMap::new(),
        }))
    }
}

/// An attempt that counts as failed until [`Throttle::succeeded`] or [`Throttle::take_back`].
#[derive(Debug)]
pub struct Attempt {
    ip: IpAddr,
    at: Instant,
    account: Option<Account>,
    /// Counted at the moment. A failure has no identity but its time, so it is taken back only once.
    counted: AtomicBool,
}

impl Attempt {
    fn uncount(&self, g: &mut Inner) {
        if !self.counted.swap(false, Ordering::Relaxed) {
            return;
        }
        g.addresses.take_back(&self.ip, self.at);
        if let Some(key) = self.account {
            g.pairs.take_back(&(key, self.ip), self.at);
            g.accounts.take_back(&key, self.at);
        }
    }
}

fn too_many() -> AmbarError {
    AmbarError::new(Code::RateLimited, "Too many failed attempts from this address.").hint("Wait a minute, then try again.")
}

impl Throttle {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Refuses an address that has used up its failures, before anything is read from it.
    pub fn check(&self, ip: IpAddr, now: Instant) -> Result<()> {
        if self.lock().addresses.full(&ip, now) { Err(too_many()) } else { Ok(()) }
    }

    /// Starts an attempt.
    pub fn begin(&self, ip: IpAddr, now: Instant) -> Result<Attempt> {
        let mut g = self.lock();
        if g.addresses.full(&ip, now) {
            return Err(too_many());
        }
        g.addresses.add(ip, now);
        Ok(Attempt { ip, at: now, account: None, counted: AtomicBool::new(true) })
    }

    /// The attempt is about the password of `name`. Returns how long to wait before looking at it.
    pub fn account(&self, a: &mut Attempt, name: &str, now: Instant) -> Result<Duration> {
        let key = account(name);
        let mut g = self.lock();
        let g = &mut *g;
        let refuse = |g: &mut Inner, message: &str, hint: &str| {
            // Not a guess: it is not looked at.
            a.uncount(g);
            Err(AmbarError::new(Code::RateLimited, message).hint(hint))
        };
        if g.pairs.full(&(key, a.ip), now) {
            return refuse(g, "Too many wrong passwords for this account from this address.", "Wait 15 minutes, then try again.");
        }
        let mut wait = Duration::ZERO;
        // A queue is honoured until it has run dry, whatever became of the counter that started it.
        let queue = g.next.get(&key).copied().filter(|t| *t > now);
        if (queue.is_some() || g.accounts.full(&key, now)) && !g.known.contains_key(&(key, a.ip)) {
            let slot = queue.unwrap_or(now);
            wait = slot - now;
            if wait > MAX_WAIT {
                return refuse(g, "Many computers are guessing this account's password right now.", "Try again in a minute.");
            }
            if g.next.len() >= MAX_KEYS {
                g.next.retain(|_, t| *t > now);
                make_room(&mut g.next, |t| *t);
            }
            g.next.insert(key, slot + PACE);
        }
        g.pairs.add((key, a.ip), a.at);
        g.accounts.add(key, a.at);
        a.account = Some(key);
        Ok(wait)
    }

    /// It was not a failure, for example because the request was refused for another reason.
    pub fn take_back(&self, a: &Attempt) {
        a.uncount(&mut self.lock());
    }

    /// The password was right.
    pub fn succeeded(&self, a: &Attempt, now: Instant) {
        self.take_back(a);
        if let Some(key) = a.account {
            let mut g = self.lock();
            if g.known.len() >= MAX_KEYS {
                make_room(&mut g.known, |t| *t);
            }
            g.known.insert((key, a.ip), now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u32) -> IpAddr {
        IpAddr::V4(n.into())
    }
    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }
    /// One wrong password; the wait it was given.
    fn fail(t: &Throttle, from: IpAddr, name: &str, now: Instant) -> Result<Duration> {
        let mut a = t.begin(from, now)?;
        t.account(&mut a, name, now)
    }

    #[test]
    fn ten_failures_a_minute_per_address() {
        let (t, now) = (Throttle::default(), Instant::now());
        for i in 0..10 {
            t.begin(ip(1), now + secs(i)).unwrap();
        }
        assert_eq!(t.check(ip(1), now + secs(10)).unwrap_err().code, Code::RateLimited);
        assert_eq!(t.begin(ip(1), now + secs(59)).unwrap_err().code, Code::RateLimited);
        t.check(ip(2), now + secs(10)).unwrap();
        // Refusals do not count, and failures leave one by one.
        t.begin(ip(1), now + secs(60)).unwrap();
        assert!(t.begin(ip(1), now + secs(60)).is_err());
        // Successes cost nothing.
        for _ in 0..50 {
            let a = t.begin(ip(3), now).unwrap();
            t.succeeded(&a, now);
        }
        assert!(!t.lock().addresses.m.contains_key(&ip(3)));
    }

    #[test]
    fn ten_failures_in_fifteen_minutes_per_account_and_address() {
        let (t, now) = (Throttle::default(), Instant::now());
        // Slowly enough for the per-address limit.
        for i in 0..10 {
            fail(&t, ip(1), "Ayşe", now + secs(i * 10)).unwrap();
        }
        let later = now + secs(300);
        let e = fail(&t, ip(1), " AYŞE", later).unwrap_err();
        assert_eq!(e.code, Code::RateLimited, "the same account however it is typed");
        assert!(t.lock().addresses.m.get(&ip(1)).is_none_or(|v| !v.contains(&later)), "a refused attempt is not a guess");
        // Other people behind the same address, and Ayşe elsewhere, are not affected.
        fail(&t, ip(1), "Ali", later).unwrap();
        assert_eq!(fail(&t, ip(2), "Ayşe", later).unwrap(), Duration::ZERO);
        fail(&t, ip(1), "Ayşe", now + secs(15 * 60)).unwrap();
    }

    #[test]
    fn a_flood_slows_an_account_down_but_never_locks_its_owner_out() {
        let (t, now) = (Throttle::default(), Instant::now());
        let home = ip(1);
        let mut a = t.begin(home, now).unwrap();
        t.account(&mut a, "ayse", now).unwrap();
        t.succeeded(&a, now);
        for n in 0..100 {
            assert_eq!(fail(&t, ip(100 + n), "ayse", now).unwrap(), Duration::ZERO, "{n}");
        }
        // From now on one a second for places nobody has signed in from…
        for n in 0..=60 {
            assert_eq!(fail(&t, ip(1000 + n), "ayse", now).unwrap(), secs(n as u64));
        }
        // …with a bounded queue…
        assert_eq!(fail(&t, ip(2000), "ayse", now).unwrap_err().code, Code::RateLimited);
        assert_eq!(fail(&t, ip(2000), "ayse", now + secs(30)).unwrap(), secs(31));
        // …none of it for the owner's usual address or for other accounts…
        assert_eq!(fail(&t, home, "ayse", now).unwrap(), Duration::ZERO);
        assert_eq!(fail(&t, ip(2001), "ali", now).unwrap(), Duration::ZERO);
        // …and it is over 15 minutes after the failures.
        assert_eq!(fail(&t, ip(2002), "ayse", now + secs(16 * 60)).unwrap(), Duration::ZERO);
    }

    /// The owner getting in from a new place must not call the slow-down off for the attackers.
    #[test]
    fn a_success_does_not_end_the_slow_down() {
        let (t, now) = (Throttle::default(), Instant::now());
        for n in 0..100 {
            fail(&t, ip(n), "ayse", now).unwrap();
        }
        for n in 0..5 {
            let mut a = t.begin(ip(500 + n), now).unwrap();
            assert_eq!(t.account(&mut a, "ayse", now).unwrap(), secs(n as u64));
            t.succeeded(&a, now);
        }
        assert_eq!(fail(&t, ip(900), "ayse", now).unwrap(), secs(5));
    }

    /// Failures under made-up names cost an attacker nothing; they must not push the real counters out.
    #[test]
    fn a_flood_of_other_names_does_not_reset_a_counter() {
        let (t, now) = (Throttle::default(), Instant::now());
        for n in 0..100 {
            fail(&t, ip(n), "admin", now).unwrap();
        }
        for i in 0..10 {
            fail(&t, ip(7_000), "ayse", now + secs(i)).unwrap();
        }
        assert_eq!(fail(&t, ip(500), "admin", now + secs(10)).unwrap(), Duration::ZERO);
        let later = now + secs(11);
        for n in 0..3 * MAX_KEYS as u32 {
            fail(&t, ip(1_000_000 + n), &format!("made up {n}"), later).unwrap();
        }
        assert_eq!(t.lock().accounts.m[&account("admin")].len(), 101);
        assert_eq!(fail(&t, ip(501), "admin", later).unwrap(), Duration::ZERO);
        assert_eq!(fail(&t, ip(502), "admin", later).unwrap(), secs(1), "still slowed down");
        assert_eq!(t.check(ip(7_000), later).unwrap_err().code, Code::RateLimited);
        let e = fail(&t, ip(7_000), "ayse", now + secs(100)).unwrap_err();
        assert!(e.message.contains("for this account from this address"), "{}", e.message);
    }

    #[test]
    fn a_queue_is_honoured_even_without_its_counter() {
        let (t, now) = (Throttle::default(), Instant::now());
        for n in 0..105 {
            fail(&t, ip(n), "admin", now).unwrap();
        }
        t.lock().accounts.m.clear();
        assert_eq!(fail(&t, ip(500), "admin", now).unwrap(), secs(5));
        assert_eq!(fail(&t, ip(501), "admin", now + secs(60)).unwrap(), Duration::ZERO, "it has run dry");
    }

    /// A refusal takes the attempt back, and so does whoever hears of the refusal.
    #[test]
    fn an_attempt_is_taken_back_once() {
        let (t, now) = (Throttle::default(), Instant::now());
        for i in 0..10 {
            fail(&t, ip(1), "ayse", now + secs(i * 7)).unwrap();
        }
        // Two requests at the same moment; one is refused.
        let later = now + secs(200);
        let _other = t.begin(ip(1), later).unwrap();
        let mut refused = t.begin(ip(1), later).unwrap();
        t.account(&mut refused, "ayse", later).unwrap_err();
        t.take_back(&refused);
        assert_eq!(t.lock().addresses.m[&ip(1)].iter().filter(|x| **x == later).count(), 1);
    }

    #[test]
    fn memory_is_bounded() {
        let (t, now) = (Throttle::default(), Instant::now());
        let started = Instant::now();
        for n in 0..3 * MAX_KEYS as u32 {
            // The one under attack all the while keeps its counter.
            if n % 300 == 0 {
                fail(&t, ip(5_000_000 + n), "victim", now + Duration::from_millis(n as u64)).unwrap();
            }
            let at = now + Duration::from_millis(n as u64);
            let mut a = t.begin(ip(n), at).unwrap();
            t.account(&mut a, &format!("name {n}"), at).unwrap();
            if n % 2 == 0 {
                t.succeeded(&a, at);
            }
        }
        let g = t.lock();
        for len in [g.addresses.m.len(), g.pairs.m.len(), g.accounts.m.len(), g.known.len(), g.next.len()] {
            assert!(len <= MAX_KEYS, "{len}");
        }
        assert_eq!(g.accounts.m[&account("victim")].len(), 100);
        drop(g);
        assert!(started.elapsed() < secs(20), "{:?}", started.elapsed());
        // Names of any length cost the same.
        fail(&t, ip(9), &"x".repeat(10_000), now + secs(31)).unwrap();
    }
}
