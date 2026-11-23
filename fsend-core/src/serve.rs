use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use fsend_proto::code::{Code, ServeKey};
use fsend_proto::pairing::PairingError;
use fsend_proto::relay::Error as RelayError;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::client::send_over;
use crate::relay::{self, Serving};
use crate::transfer::{Event, Outgoing, cancellable};
use crate::{Client, Error, Timeout};

/// For a receiver to answer each question before the data. Nobody is there
/// to cancel one that never does.
const DECIDE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Wrong codes taken at once, then per second. The password is only ever
/// guessed through its server.
const WRONG_CODES: f64 = 10.0;
const WRONG_CODES_PER_SEC: f64 = 1.0;
/// Between attempts to serve again after losing the relay, doubling from the
/// first to the last.
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy)]
pub struct ServeOptions {
    /// Receivers taken at once, pairing or receiving, at most
    /// [`fsend_proto::relay::MAX_RECEIVERS`].
    pub max_receivers: usize,
    pub compress: bool,
}

/// Receivers are numbered from 1 in the order they join.
#[derive(Debug, Clone, Copy)]
pub enum ServeEvent<'a> {
    /// Receivers can join with `code` until `expires_in` has passed.
    Serving {
        code: &'a Code,
        expires_in: Duration,
    },
    /// Lost the relay. Running transfers go on while serving starts again.
    Reconnecting(&'a Error),
    Reconnected,
    /// A receiver was turned away.
    Declined(Decline),
    Joined(u64),
    /// From [`Event::Paired`] on.
    Receiver(u64, Event<'a>),
    Finished(u64, &'a Result<(), Error>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decline {
    /// [`ServeOptions::max_receivers`] are being served.
    Full,
    /// Too many wrong codes came lately.
    WrongCodes,
}

impl Client {
    /// Serves `outgoing` under the code of `key` to any number of receivers,
    /// each with a transfer of its own, until the relay's time for it is up
    /// and the transfers running then are done.
    pub async fn serve(
        &self,
        key: &ServeKey,
        outgoing: &Outgoing,
        options: ServeOptions,
        on_event: &(dyn Fn(ServeEvent<'_>) + Sync),
        cancel: CancellationToken,
    ) -> Result<(), Error> {
        let code = key.code();
        let offered = Offered {
            code: &code,
            outgoing,
            files: offered_files(outgoing).into(),
            compress: options.compress,
        };
        // Boxed, as is each receiver's transfer: they make large futures.
        let serving = relay::serve(&self.server_url, key);
        let serving = cancellable(&cancel, Box::pin(serving)).await?;
        let expires_in = serving.expires_in;
        on_event(ServeEvent::Serving {
            code: &code,
            expires_in,
        });
        // Reconnecting does not start the time over.
        let expiry = sleep_until(Instant::now() + expires_in);
        tokio::pin!(expiry);

        let mut listener = Listener::Up(Box::new(serving));
        let mut transfers = FuturesUnordered::new();
        let mut wrong_codes = WrongCodes::new();
        let mut joined = 0;
        let finished = |receiver, result: &Result<(), Error>| {
            if let Err(error) = result {
                tracing::warn!("receiver {receiver} failed: {error}");
            }
            on_event(ServeEvent::Finished(receiver, result));
        };
        let ended = loop {
            tokio::select! {
                () = cancel.cancelled() => break Err(Error::Cancelled),
                () = &mut expiry => break Ok(()),
                Some((receiver, result)) = transfers.next() => {
                    if matches!(result, Err(Error::Pairing(PairingError::WrongCode))) {
                        wrong_codes.count();
                    }
                    finished(receiver, &result);
                    if let Err(Error::Changed(_)) = result {
                        break result;
                    }
                }
                heard = listener.next(&self.server_url, key) => match heard {
                    Ok(Some(id)) => {
                        let decline = if transfers.len() >= options.max_receivers {
                            Some(Decline::Full)
                        } else if !wrong_codes.allow() {
                            Some(Decline::WrongCodes)
                        } else {
                            None
                        };
                        if let Some(decline) = decline {
                            on_event(ServeEvent::Declined(decline));
                            // A lost connection shows on the next read.
                            let _ = listener.decline(id).await;
                            continue;
                        }
                        joined += 1;
                        on_event(ServeEvent::Joined(joined));
                        let cancel = cancel.child_token();
                        let transfer = self.serve_one(joined, id, &offered, on_event, cancel);
                        transfers.push(Box::pin(transfer));
                    }
                    Ok(None) => on_event(ServeEvent::Reconnected),
                    Err(Error::Relay(RelayError::Expired)) => break Ok(()),
                    Err(error) if relay_lost(&error) => {
                        on_event(ServeEvent::Reconnecting(&error));
                        listener = Listener::down(&self.server_url, key, FIRST_RETRY);
                    }
                    Err(error) => break Err(error),
                },
            }
        };
        drop(listener);
        while let Some((receiver, result)) = transfers.next().await {
            finished(receiver, &result);
        }
        ended
    }

    /// One receiver's transfer: pairs over a relay connection of its own,
    /// then sends as [`Client::send`] does.
    async fn serve_one(
        &self,
        receiver: u64,
        id: String,
        offered: &Offered<'_>,
        on_event: &(dyn Fn(ServeEvent<'_>) + Sync),
        cancel: CancellationToken,
    ) -> (u64, Result<(), Error>) {
        let mut on_event = |event: Event<'_>| on_event(ServeEvent::Receiver(receiver, event));
        let Offered {
            code,
            outgoing,
            compress,
            ..
        } = *offered;
        let pairing = async {
            let attach = relay::attach(&self.server_url, &self.app, code, id, outgoing);
            Ok(tokio::try_join!(attach, unchanged(offered.files.clone()))?.0)
        };
        let result = match cancellable(&cancel, Box::pin(pairing)).await {
            Ok(relay) => {
                let decide = Some(DECIDE_TIMEOUT);
                send_over(relay, outgoing, compress, decide, &mut on_event, cancel).await
            }
            Err(error) => Err(error),
        };
        (receiver, result)
    }
}

/// What each receiver of a served code gets.
struct Offered<'a> {
    code: &'a Code,
    outgoing: &'a Outgoing,
    /// To check before each transfer.
    files: Arc<[(PathBuf, u64)]>,
    compress: bool,
}

/// Each offered file's source and size.
fn offered_files(outgoing: &Outgoing) -> Vec<(PathBuf, u64)> {
    let entries = outgoing.offer.flatten();
    (entries.iter().zip(&outgoing.sources))
        .filter(|(entry, _)| !entry.is_dir())
        .map(|(entry, source)| (source.clone(), entry.size()))
        .collect()
}

/// Fails on the first of `files` that is gone or no longer its offered size.
async fn unchanged(files: Arc<[(PathBuf, u64)]>) -> Result<(), Error> {
    let check = move || {
        for (path, size) in files.iter() {
            match std::fs::metadata(path) {
                Ok(metadata) if metadata.is_file() && metadata.len() == *size => {}
                _ => return Err(Error::Changed(path.clone())),
            }
        }
        Ok(())
    };
    tokio::task::spawn_blocking(check)
        .await
        .map_err(|_| Error::Internal("checking the files failed"))?
}

/// Errors that serving again may get past.
fn relay_lost(error: &Error) -> bool {
    matches!(
        error,
        Error::RelayLost(_)
            | Error::RelayUnreachable(_)
            | Error::Timeout(Timeout::Relay)
            | Error::Relay(RelayError::Busy)
    )
}

type Reconnect = Pin<Box<dyn Future<Output = Result<Serving, Error>> + Send>>;

/// The connection that serves the code, or the wait to serve it again.
enum Listener {
    Up(Box<Serving>),
    Down { retry: Duration, serving: Reconnect },
}

impl Listener {
    fn down(server_url: &Url, key: &ServeKey, retry: Duration) -> Self {
        let (server_url, key) = (server_url.clone(), key.clone());
        let serving = async move {
            sleep(retry).await;
            relay::serve(&server_url, &key).await
        };
        Self::Down {
            retry,
            serving: Box::pin(serving),
        }
    }

    /// The next receiver's id, or `None` once serving again.
    async fn next(&mut self, server_url: &Url, key: &ServeKey) -> Result<Option<String>, Error> {
        loop {
            match self {
                Self::Up(serving) => return serving.incoming().await.map(Some),
                Self::Down { retry, serving } => match serving.await {
                    Ok(serving) => {
                        *self = Self::Up(Box::new(serving));
                        return Ok(None);
                    }
                    Err(error) if relay_lost(&error) => {
                        tracing::debug!("serving again failed: {error}");
                        *self = Self::down(server_url, key, (*retry * 2).min(LAST_RETRY));
                    }
                    Err(error) => return Err(error),
                },
            }
        }
    }

    /// While down, the receiver is left to give up on its own.
    async fn decline(&mut self, id: String) -> Result<(), Error> {
        match self {
            Self::Up(serving) => serving.decline(id).await,
            Self::Down { .. } => Ok(()),
        }
    }
}

/// Lets wrong codes through in a burst, then at a steady rate.
struct WrongCodes {
    allowance: f64,
    refilled: Instant,
}

impl WrongCodes {
    fn new() -> Self {
        Self {
            allowance: WRONG_CODES,
            refilled: Instant::now(),
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let refilled = now.duration_since(self.refilled).as_secs_f64() * WRONG_CODES_PER_SEC;
        self.allowance = (self.allowance + refilled).min(WRONG_CODES);
        self.refilled = now;
    }

    /// Whether another receiver may try.
    fn allow(&mut self) -> bool {
        self.refill();
        self.allowance >= 1.0
    }

    /// Receivers already pairing may take it below zero, to be made up for.
    fn count(&mut self) {
        self.refill();
        self.allowance -= 1.0;
    }
}

#[cfg(test)]
#[path = "tests/serve.rs"]
mod tests;
