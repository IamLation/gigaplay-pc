use std::{collections::VecDeque, time::Duration};

use tokio::time::Instant;

const WINDOW: Duration = Duration::from_secs(10);
const LOST_AFTER: Duration = Duration::from_secs(5);
const CONGESTED: Duration = Duration::from_millis(150);
const SEVERE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backlog {
    Clear,
    Congested,
    Severe,
}

#[derive(Default)]
pub struct Latency {
    next: u64,
    pending: VecDeque<(u64, Instant)>,
    answered: VecDeque<(Instant, Duration)>,
}

impl Latency {
    pub fn ping(&mut self, now: Instant) -> [u8; 8] {
        let id = self.next;
        self.next += 1;
        self.pending.push_back((id, now));
        id.to_le_bytes()
    }

    /// Pings travel as datagrams: an older one still pending when a newer one returns was lost.
    /// An echo of no pending ping (a late one from the stream before) changes nothing.
    pub fn pong(&mut self, echo: &[u8], now: Instant) {
        let Some(id) = echo.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes) else { return };
        let Some(at) = self.pending.iter().position(|&(pending, _)| pending == id) else { return };
        let (_, sent) = self.pending[at];
        self.pending.drain(..=at);
        self.answered.push_back((now, now.saturating_duration_since(sent)));
    }

    pub fn expire(&mut self, now: Instant) {
        while self.pending.front().is_some_and(|&(_, sent)| now.saturating_duration_since(sent) > LOST_AFTER) {
            self.pending.pop_front();
        }
        while self.answered.front().is_some_and(|&(at, _)| now.saturating_duration_since(at) > WINDOW) {
            self.answered.pop_front();
        }
    }

    fn latest(&self) -> Duration {
        self.answered.back().map_or(Duration::ZERO, |&(_, rtt)| rtt)
    }

    fn waiting(&self, now: Instant) -> Duration {
        self.pending.front().map_or(Duration::ZERO, |&(_, sent)| now.saturating_duration_since(sent))
    }

    /// How far the latest round trip, or an unanswered ping's age, is above the window's fastest.
    pub fn queued(&self, now: Instant) -> Duration {
        let fastest = self.answered.iter().map(|&(_, rtt)| rtt).min().unwrap_or_default();
        self.latest().max(self.waiting(now)).saturating_sub(fastest)
    }

    pub fn backlog(&self, now: Instant) -> Backlog {
        match self.queued(now) {
            q if q >= SEVERE => Backlog::Severe,
            q if q >= CONGESTED => Backlog::Congested,
            _ => Backlog::Clear,
        }
    }

    pub fn stalled(&self, now: Instant) -> bool {
        self.waiting(now) > self.latest() + CONGESTED
    }

    pub fn spread(&self) -> Option<(Duration, Duration, Duration)> {
        let mut rtts: Vec<Duration> = self.answered.iter().map(|&(_, rtt)| rtt).collect();
        rtts.sort_unstable();
        Some((*rtts.first()?, rtts[rtts.len() / 2], *rtts.last()?))
    }

    /// The link itself got slower: only the latest round trip is the base from now on.
    pub fn rebase(&mut self) {
        let older = self.answered.len().saturating_sub(1);
        self.answered.drain(..older);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn answered(latency: &mut Latency, at: Instant, rtt: u64) -> Instant {
        let echo = latency.ping(at);
        latency.pong(&echo, at + ms(rtt));
        at + ms(rtt)
    }

    #[test]
    fn a_slow_but_steady_link_is_clear() {
        let mut latency = Latency::default();
        let t = answered(&mut latency, Instant::now(), 220);
        let t = answered(&mut latency, t, 230);
        assert_eq!(latency.backlog(t), Backlog::Clear);
        let t = answered(&mut latency, t, 420);
        assert_eq!(latency.backlog(t), Backlog::Congested);
        latency.rebase();
        assert_eq!(latency.backlog(t), Backlog::Clear);
        assert_eq!(latency.spread(), Some((ms(420), ms(420), ms(420))));
    }

    #[test]
    fn a_ping_overtaken_by_a_newer_one_was_lost() {
        let mut latency = Latency::default();
        let t = answered(&mut latency, Instant::now(), 50);
        latency.ping(t);
        let t = answered(&mut latency, t + ms(100), 55);
        assert_eq!(latency.backlog(t + ms(600)), Backlog::Clear);
        assert!(!latency.stalled(t + ms(600)));
    }

    #[test]
    fn an_unanswered_ping_counts_as_it_ages() {
        let mut latency = Latency::default();
        let t = answered(&mut latency, Instant::now(), 20);
        latency.ping(t);
        assert!(!latency.stalled(t + ms(50)));
        assert_eq!(latency.backlog(t + ms(600)), Backlog::Severe);
        assert!(latency.stalled(t + ms(600)));
        latency.expire(t + ms(6000));
        assert_eq!(latency.queued(t + ms(6000)), Duration::ZERO);
    }

    #[test]
    fn stray_echoes_change_nothing() {
        let mut latency = Latency::default();
        latency.pong(&[1, 2, 3], Instant::now());
        latency.pong(&99u64.to_le_bytes(), Instant::now());
        assert_eq!(latency.spread(), None);
    }

    #[test]
    fn an_echo_of_no_pending_ping_leaves_the_pending_ones() {
        let mut latency = Latency::default();
        let t = Instant::now();
        latency.ping(t);
        let echo = latency.ping(t);
        latency.pong(&480u64.to_le_bytes(), t + ms(10));
        assert_eq!(latency.spread(), None);
        assert!(latency.stalled(t + ms(600)), "both still wait");
        latency.pong(&echo, t + ms(20));
        assert_eq!(latency.spread(), Some((ms(20), ms(20), ms(20))));
        assert!(!latency.stalled(t + ms(600)), "the older one was lost");
    }
}
