use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::{Error, Event, ServeEvent};

/// How far back the upload rate looks.
const RATE_WINDOW: Duration = Duration::from_secs(5);

/// A serve at a glance, kept up to date from its events.
#[derive(Debug, Default)]
pub struct ServeStatus {
    /// File bytes sent to all receivers together.
    pub sent: u64,
    /// Pairing or receiving now.
    pub receiving: usize,
    /// Receivers that got everything.
    pub done: usize,
    /// Receivers that ended without everything, other than by a side's choice.
    pub failed: usize,
    pub turned_away: usize,
    /// While the relay connection is lost.
    pub reconnecting: bool,
    ends: Option<Instant>,
    /// What was sent by when, one sample per [`ServeStatus::rate`].
    samples: VecDeque<(Instant, u64)>,
}

impl ServeStatus {
    pub fn record(&mut self, event: ServeEvent<'_>) {
        match event {
            ServeEvent::Serving { expires_in, .. } => self.ends = Some(Instant::now() + expires_in),
            ServeEvent::Reconnecting(_) => self.reconnecting = true,
            ServeEvent::Reconnected => self.reconnecting = false,
            ServeEvent::Declined(_) => self.turned_away += 1,
            ServeEvent::Joined(_) => self.receiving += 1,
            ServeEvent::Receiver(_, Event::Progress { bytes, .. }) => self.sent += bytes,
            ServeEvent::Receiver(..) => {}
            ServeEvent::Finished(_, result) => {
                self.receiving -= 1;
                match result {
                    Ok(()) => self.done += 1,
                    Err(Error::Cancelled | Error::PeerDeclined(_) | Error::PeerCancelled(_)) => {}
                    Err(_) => self.failed += 1,
                }
            }
        }
    }

    /// Bytes per second over the last few seconds, as of `now`. Meant to be
    /// asked about once a second.
    pub fn rate(&mut self, now: Instant) -> u64 {
        while (self.samples.front()).is_some_and(|&(at, _)| now.duration_since(at) > RATE_WINDOW) {
            self.samples.pop_front();
        }

        self.samples.push_back((now, self.sent));
        let (at, sent) = self.samples[0];
        let secs = now.duration_since(at).as_secs_f64();

        match secs > 0.0 {
            true => ((self.sent - sent) as f64 / secs) as u64,
            false => 0,
        }
    }

    /// Until serving stops taking receivers.
    pub fn left(&self, now: Instant) -> Option<Duration> {
        self.ends.map(|ends| ends.saturating_duration_since(now))
    }
}

#[cfg(test)]
mod tests {
    use fsend_proto::code::ServeKey;
    use fsend_proto::pairing::PairingError;

    use super::*;
    use crate::Decline;

    fn progress(receiver: u64, bytes: u64) -> ServeEvent<'static> {
        ServeEvent::Receiver(receiver, Event::Progress { id: 0, bytes })
    }

    #[test]
    fn counts_receivers_by_how_they_ended() {
        let mut status = ServeStatus::default();

        for receiver in 1..=6 {
            status.record(ServeEvent::Joined(receiver));
        }

        status.record(ServeEvent::Declined(Decline::Full));
        assert_eq!(status.receiving, 6);

        let ended = [
            Ok(()),
            Ok(()),
            Err(Error::Pairing(PairingError::WrongCode)),
            // A side chose to stop.
            Err(Error::PeerDeclined(None)),
            Err(Error::PeerCancelled(None)),
            Err(Error::Cancelled),
        ];
        for (receiver, result) in (1..).zip(&ended) {
            status.record(ServeEvent::Finished(receiver, result));
        }

        let counts = |s: &ServeStatus| (s.receiving, s.done, s.failed, s.turned_away);
        assert_eq!(counts(&status), (0, 2, 1, 1));
    }

    #[test]
    fn the_rate_follows_the_last_few_seconds() {
        let mut status = ServeStatus::default();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        assert_eq!(status.rate(at(0)), 0);
        status.record(progress(1, 3000));
        status.record(progress(2, 1000));
        assert_eq!(status.rate(at(2)), 2000);
        status.record(progress(1, 4000));
        assert_eq!(status.rate(at(4)), 2000);
        assert_eq!(status.sent, 8000);
        // The first two seconds fall out of the window.
        assert_eq!(status.rate(at(6)), 1000);
        assert_eq!(status.rate(at(12)), 0);
    }

    #[test]
    fn time_left_counts_from_when_serving_began() {
        let mut status = ServeStatus::default();
        assert_eq!(status.left(Instant::now()), None);
        let expires_in = Duration::from_secs(60 * 60);
        status.record(ServeEvent::Serving {
            code: &ServeKey::random().code(),
            expires_in,
        });

        let left = status.left(Instant::now()).unwrap();
        assert!(left <= expires_in && left > expires_in - Duration::from_secs(1));

        let later = Instant::now() + expires_in * 2;
        assert_eq!(status.left(later), Some(Duration::ZERO));
    }
}
