use std::net::SocketAddr;
use std::path::Path;
use std::sync::Mutex;

use fsend_proto::peer::resume::{Conflict, ConflictPolicy};
use fsend_proto::peer::{Entry, Offer};
use fsend_proto::relay::Error as RelayError;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};
use tokio::time::timeout;

use super::*;
use crate::transfer::test_support::{
    TRANSFER_TIMEOUT, client, sample_tree, server_url, snapshot, start_server, start_server_with,
};
use crate::{ReceiveHandler, async_trait, build_offer};

const OPTIONS: ServeOptions = ServeOptions {
    max_receivers: 16,
    compress: true,
};
/// Small enough to await on a small stack.
const MAX_FUTURE_BYTES: usize = 4 * 1024;
/// A served code with the right nameplate and the wrong password.
const WRONG_PASSWORD: &str = "00000000";

/// A serve's events as lines, without progress.
#[derive(Default)]
struct Log {
    lines: Mutex<Vec<String>>,
    changed: Notify,
}

impl Log {
    fn record(&self, event: ServeEvent<'_>) {
        let line = match event {
            ServeEvent::Serving { .. } => "serving".into(),
            ServeEvent::Reconnecting(_) => "reconnecting".into(),
            ServeEvent::Reconnected => "reconnected".into(),
            ServeEvent::Declined(decline) => format!("declined {decline:?}"),
            ServeEvent::Joined(n) => format!("{n} joined"),
            ServeEvent::Receiver(n, event) => match event {
                Event::Paired => format!("{n} paired"),
                Event::Connected(_) => format!("{n} connected"),
                Event::Started(_) => format!("{n} started"),
                _ => return,
            },
            ServeEvent::Finished(n, Ok(())) => format!("{n} done"),
            ServeEvent::Finished(n, Err(error)) => format!("{n} failed: {error}"),
        };
        self.lines.lock().unwrap().push(line);
        self.changed.notify_waiters();
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    async fn wait_for(&self, line: &str) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.lines().iter().any(|l| l == line) {
                return;
            }

            changed.await;
        }
    }
}

/// Accepts everything, once `gate` opens if it has one.
struct Receiver {
    gate: Option<oneshot::Receiver<()>>,
}

#[async_trait]
impl ReceiveHandler for Receiver {
    async fn accept(&mut self, _: &Offer) -> bool {
        if let Some(gate) = self.gate.take() {
            let _ = gate.await;
        }

        true
    }

    async fn resolve(&mut self, _: &[Entry], _: &[Conflict]) -> ConflictPolicy {
        ConflictPolicy::Skip
    }

    fn event(&mut self, _: Event<'_>) {}
}

async fn receive(client: &Client, code: &Code, out: &Path) -> Result<(), Error> {
    let mut receiver = Receiver { gate: None };
    (client.receive(code, out, &mut receiver, CancellationToken::new())).await
}

/// Serves a fresh `album` with `client` and `options` while `body` runs, then
/// cancels the serve unless it ended. Returns both results and the fixture.
async fn serving<T>(
    client: &Client,
    options: ServeOptions,
    body: impl AsyncFnOnce(&Fixture) -> T,
) -> (Result<(), Error>, T, Fixture) {
    let tmp = tempfile::tempdir().unwrap();
    let album = sample_tree(tmp.path());
    let fixture = Fixture {
        outgoing: build_offer(std::slice::from_ref(&album)).unwrap(),
        album,
        key: ServeKey::random(),
        log: Log::default(),
        cancel: CancellationToken::new(),
        tmp,
    };
    let on_event = |event: ServeEvent<'_>| fixture.log.record(event);
    let serve = client.serve(
        &fixture.key,
        &fixture.outgoing,
        options,
        &on_event,
        fixture.cancel.clone(),
    );
    let body = async {
        fixture.log.wait_for("serving").await;
        let result = body(&fixture).await;
        fixture.cancel.cancel();
        result
    };
    let both = async { tokio::join!(serve, body) };
    let (served, result) = timeout(TRANSFER_TIMEOUT, both)
        .await
        .expect("the serve hung");

    (served, result, fixture)
}

struct Fixture {
    outgoing: Outgoing,
    album: PathBuf,
    key: ServeKey,
    log: Log,
    cancel: CancellationToken,
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn out(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn received(&self, out: &Path) -> bool {
        snapshot(&out.join("album")) == snapshot(&self.album)
    }
}

#[tokio::test]
async fn each_receiver_gets_a_transfer_of_its_own() {
    let host = client(start_server().await);
    let (served, results, fixture) = serving(&host, OPTIONS, async |fixture| {
        let code = fixture.key.code();
        let outs: Vec<_> = (0..3).map(|i| fixture.out(&format!("out{i}"))).collect();
        let receiving = outs.iter().map(|out| receive(&host, &code, out));
        (futures_util::future::join_all(receiving).await, outs)
    })
    .await;

    assert!(matches!(served, Err(Error::Cancelled)), "{served:?}");
    let (results, outs) = results;
    for (result, out) in results.into_iter().zip(&outs) {
        result.unwrap();
        assert!(fixture.received(out));
    }
    let lines = fixture.log.lines();

    for n in 1..=3 {
        for what in ["joined", "paired", "connected", "started", "done"] {
            let line = format!("{n} {what}");
            assert!(lines.contains(&line), "no {line:?} in {lines:?}");
        }
    }
}

#[tokio::test]
async fn a_wrong_code_fails_only_its_receiver() {
    let host = client(start_server().await);
    let (served, (wrong, right), fixture) = serving(&host, OPTIONS, async |fixture| {
        let code = fixture.key.code();
        let wrong = Code::new(&code.nameplate(), WRONG_PASSWORD).unwrap();
        let wrong = receive(&host, &wrong, &fixture.out("wrong")).await;
        (wrong, receive(&host, &code, &fixture.out("right")).await)
    })
    .await;

    assert!(matches!(served, Err(Error::Cancelled)), "{served:?}");
    assert!(
        matches!(wrong, Err(Error::Pairing(PairingError::WrongCode))),
        "{wrong:?}"
    );
    right.unwrap();
    assert!(fixture.received(&fixture.out("right")));
    let lines = fixture.log.lines();
    let failed = format!("1 failed: {}", Error::Pairing(PairingError::WrongCode));
    assert!(lines.contains(&failed), "{lines:?}");
    assert!(lines.contains(&"2 done".into()), "{lines:?}");
}

#[tokio::test]
async fn a_flood_of_wrong_codes_turns_receivers_away_for_a_while() {
    let host = client(start_server().await);
    let (served, (wrong, later), fixture) = serving(&host, OPTIONS, async |fixture| {
        let code = fixture.key.code();
        let guess = Code::new(&code.nameplate(), WRONG_PASSWORD).unwrap();
        let mut wrong = 0;

        let turned_away = loop {
            let result = receive(&host, &guess, &fixture.out("guess")).await;
            let guessed = matches!(result, Err(Error::Pairing(PairingError::WrongCode)));
            if !guessed || wrong == 2 * WRONG_CODES {
                break result;
            }

            wrong += 1;
            // The server counts it once its side ends too.
            let failed = Error::Pairing(PairingError::WrongCode);
            fixture
                .log
                .wait_for(&format!("{wrong} failed: {failed}"))
                .await;
        };

        assert!(
            matches!(turned_away, Err(Error::Relay(RelayError::SenderBusy))),
            "{turned_away:?}"
        );
        // Enough time for the next try.
        let refill = Duration::from_secs(1) / WRONG_CODES_PER_SEC;
        tokio::time::sleep(refill * 3 / 2).await;

        (wrong, receive(&host, &code, &fixture.out("later")).await)
    })
    .await;

    assert!(matches!(served, Err(Error::Cancelled)), "{served:?}");
    // A burst gets through, and little more while it refills.
    assert!((WRONG_CODES..2 * WRONG_CODES).contains(&wrong));
    later.unwrap();
    assert!(fixture.received(&fixture.out("later")));
    let lines = fixture.log.lines();
    assert!(lines.contains(&"declined WrongCodes".into()), "{lines:?}");
}

#[tokio::test]
async fn cancelling_a_serve_ends_its_transfers() {
    let host = client(start_server().await);
    let (served, received, _) = serving(&host, OPTIONS, async |fixture| {
        let (open, gate) = oneshot::channel();
        let mut deciding = Receiver { gate: Some(gate) };
        let out = fixture.out("out");
        let code = fixture.key.code();
        let receiving = host.receive(&code, &out, &mut deciding, CancellationToken::new());
        let cancelling = async {
            fixture.log.wait_for("1 paired").await;
            fixture.cancel.cancel();
            let cancelled = format!("1 failed: {}", Error::Cancelled);
            fixture.log.wait_for(&cancelled).await;
            open.send(()).unwrap();
        };

        tokio::join!(receiving, cancelling).0
    })
    .await;

    assert!(matches!(served, Err(Error::Cancelled)), "{served:?}");
    // The receiver accepts after the server left.
    assert!(
        matches!(
            received,
            Err(Error::Relay(RelayError::PeerLeft) | Error::RelayLost(_))
        ),
        "{received:?}"
    );
}

#[tokio::test]
async fn receivers_past_the_limit_are_turned_away() {
    let host = client(start_server().await);
    let one = ServeOptions {
        max_receivers: 1,
        ..OPTIONS
    };
    let (served, (first, second), fixture) = serving(&host, one, async |fixture| {
        let code = fixture.key.code();
        let (open, gate) = oneshot::channel();
        let mut deciding = Receiver { gate: Some(gate) };
        let out = fixture.out("first");
        let first = host.receive(&code, &out, &mut deciding, CancellationToken::new());
        let second = async {
            fixture.log.wait_for("1 paired").await;
            let second = receive(&host, &code, &fixture.out("second")).await;
            open.send(()).unwrap();

            second
        };

        tokio::join!(first, second)
    })
    .await;

    assert!(matches!(served, Err(Error::Cancelled)), "{served:?}");
    first.unwrap();
    assert!(
        matches!(second, Err(Error::Relay(RelayError::SenderBusy))),
        "{second:?}"
    );
    assert!(fixture.received(&fixture.out("first")));
    let lines = fixture.log.lines();
    assert!(lines.contains(&"declined Full".into()), "{lines:?}");
    assert!(!lines.contains(&"2 joined".into()), "{lines:?}");
}

#[tokio::test]
async fn serving_ends_when_its_time_is_up_and_its_transfers_are_done() {
    const SERVE_TTL: Duration = Duration::from_secs(1);
    let host = client(
        start_server_with(fsend_server::Config {
            serve_ttl: SERVE_TTL,
            ..fsend_server::Config::default()
        })
        .await,
    );
    let (served, received, fixture) = serving(&host, OPTIONS, async |fixture| {
        let code = fixture.key.code();
        let (open, gate) = oneshot::channel();
        let mut late = Receiver { gate: Some(gate) };
        let out = fixture.out("late");
        let receiving = host.receive(&code, &out, &mut late, CancellationToken::new());
        let deciding = async {
            fixture.log.wait_for("1 paired").await;
            tokio::time::sleep(SERVE_TTL * 3 / 2).await;
            open.send(()).unwrap();
        };
        let (received, ()) = tokio::join!(receiving, deciding);
        // Nobody serves it once the serve returns.
        fixture.log.wait_for("1 done").await;
        let after = receive(&host, &code, &fixture.out("after")).await;

        (received, after, out)
    })
    .await;

    // It ended on its own: the cancel came after.
    served.unwrap();
    let (received, after, out) = received;
    received.unwrap();
    assert!(fixture.received(&out));
    assert!(
        matches!(after, Err(Error::Relay(RelayError::NotServing))),
        "{after:?}"
    );
}

#[tokio::test]
async fn serving_a_key_again_takes_its_code_over() {
    let host = client(start_server().await);
    let (served, (again, received), fixture) = serving(&host, OPTIONS, async |fixture| {
        let elsewhere = Log::default();
        let on_event = |event: ServeEvent<'_>| elsewhere.record(event);
        let cancel = CancellationToken::new();
        let again = host.serve(
            &fixture.key,
            &fixture.outgoing,
            OPTIONS,
            &on_event,
            cancel.clone(),
        );
        let receiving = async {
            elsewhere.wait_for("serving").await;
            let out = fixture.out("out");
            let received = receive(&host, &fixture.key.code(), &out).await;
            cancel.cancel();

            (received, out)
        };
        let (again, received) = tokio::join!(again, receiving);

        (again, (received, elsewhere.lines()))
    })
    .await;

    assert!(
        matches!(served, Err(Error::Relay(RelayError::Replaced))),
        "{served:?}"
    );
    assert!(matches!(again, Err(Error::Cancelled)), "{again:?}");
    let ((result, out), lines) = received;
    result.unwrap();
    assert!(fixture.received(&out));
    assert!(lines.contains(&"1 done".into()), "{lines:?}");
}

#[tokio::test]
async fn serving_goes_on_after_losing_the_relay() {
    let server = start_server().await;
    let proxy = Proxy::start(&server).await;
    let host = client(proxy.url.clone());
    let receiver = client(server);
    let (served, received, fixture) = serving(&host, OPTIONS, async |fixture| {
        proxy.cut();
        fixture.log.wait_for("reconnected").await;
        let out = fixture.out("out");

        (receive(&receiver, &fixture.key.code(), &out).await, out)
    })
    .await;

    assert!(matches!(served, Err(Error::Cancelled)), "{served:?}");
    let (result, out) = received;
    result.unwrap();
    assert!(fixture.received(&out));
    let lines = fixture.log.lines();
    assert_eq!(
        lines[..4],
        ["serving", "reconnecting", "reconnected", "1 joined"]
    );
}

#[tokio::test]
async fn a_file_that_changed_ends_serving() {
    let host = client(
        start_server_with(fsend_server::Config {
            attach_timeout: Duration::from_secs(1),
            ..fsend_server::Config::default()
        })
        .await,
    );
    let (served, received, fixture) = serving(&host, OPTIONS, async |fixture| {
        let changed = fixture.album.join("a.txt");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&changed)
            .unwrap();
        std::io::Write::write_all(&mut file, b"more").unwrap();

        receive(&host, &fixture.key.code(), &fixture.out("out")).await
    })
    .await;

    assert!(
        matches!(&served, Err(Error::Changed(path)) if path.ends_with("a.txt")),
        "{served:?}"
    );
    assert!(
        matches!(received, Err(Error::Relay(RelayError::PeerLeft))),
        "{received:?}"
    );
    assert!(!fixture.out("out").exists());
}

#[tokio::test(start_paused = true)]
async fn wrong_codes_pass_in_a_burst_then_at_a_steady_rate() {
    let refill = Duration::from_secs(1) / WRONG_CODES_PER_SEC;
    let mut wrong = WrongCodes::new();

    for _ in 0..WRONG_CODES {
        assert!(wrong.allow());
        wrong.count();
    }

    assert!(!wrong.allow());
    tokio::time::advance(refill).await;
    assert!(wrong.allow());

    // Receivers that were already pairing when it ran out are made up for.
    for _ in 0..3 {
        wrong.count();
    }

    tokio::time::advance(refill * 2).await;
    assert!(!wrong.allow());
    tokio::time::advance(refill).await;
    assert!(wrong.allow());
}

/// A GUI runs a serve on a task of its own.
#[test]
fn serving_can_be_spawned() {
    fn spawnable(_: impl Future + Send + 'static) {}
    async fn serve(client: Client, key: ServeKey, outgoing: Outgoing) {
        let on_event = |_: ServeEvent<'_>| {};
        let cancel = CancellationToken::new();
        let _ = (client.serve(&key, &outgoing, OPTIONS, &on_event, cancel)).await;
    }

    let host = client("http://localhost".parse().unwrap());
    spawnable(serve(host, ServeKey::random(), Outgoing::default()));
}

/// Forwards connections to a server until cut.
struct Proxy {
    url: Url,
    cut: Arc<Mutex<CancellationToken>>,
}

impl Proxy {
    async fn start(target: &Url) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = server_url(&listener);
        let target: SocketAddr = target.socket_addrs(|| None).unwrap()[0];
        let cut = Arc::new(Mutex::new(CancellationToken::new()));
        let current = cut.clone();
        tokio::spawn(async move {
            loop {
                let (mut inbound, _) = listener.accept().await.unwrap();
                let cut = current.lock().unwrap().clone();
                tokio::spawn(async move {
                    let mut outbound = TcpStream::connect(target).await.unwrap();
                    let copy = tokio::io::copy_bidirectional(&mut inbound, &mut outbound);
                    cut.run_until_cancelled(copy).await;
                });
            }
        });

        Self { url, cut }
    }

    /// Drops every connection open through it. Later ones go through.
    fn cut(&self) {
        std::mem::take(&mut *self.cut.lock().unwrap()).cancel();
    }
}

#[test]
fn a_serve_is_a_small_future() {
    let host = client("http://localhost".parse().unwrap());
    let (key, outgoing) = (ServeKey::random(), Outgoing::default());
    let on_event = |_: ServeEvent<'_>| {};
    let serve = host.serve(
        &key,
        &outgoing,
        OPTIONS,
        &on_event,
        CancellationToken::new(),
    );
    assert!(std::mem::size_of_val(&serve) < MAX_FUTURE_BYTES);
}
