use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use colored::Colorize;
use fsend_core::{
    CancellationToken, Client, Error, ServeEvent, ServeOptions, ServeStatus, build_offer,
};
use fsend_proto::code::{Code, ServeKey};
use fsend_proto::peer::checksum::Algorithm;
use fsend_proto::peer::{Node, Offer};
use indicatif::{HumanBytes, ProgressBar, ProgressStyle};
use url::Url;

use crate::{add_checksums, show_code};

/// How often the status line may change.
const REFRESH: Duration = Duration::from_secs(1);
/// How often the status line is printed where it cannot be redrawn, unless
/// a receiver finishes first.
const PRINT_EVERY: Duration = Duration::from_secs(60);

pub async fn run_serve(
    client: &Client,
    download_url: &Url,
    files: Vec<PathBuf>,
    key: Option<ServeKey>,
    options: ServeOptions,
    checksums: Option<Algorithm>,
) -> Result<(), Error> {
    let mut outgoing = build_offer(&files)?;
    if let Some(algorithm) = checksums {
        add_checksums(&mut outgoing, algorithm).await?;
    }
    let key = key.unwrap_or_else(ServeKey::random);
    let offered = offered(outgoing.offer());

    let status = Mutex::new(ServeStatus::default());
    let on_event = |event: ServeEvent<'_>| {
        if let ServeEvent::Serving { code, .. } = event {
            show_serving(code, &offered, download_url, &key);
        }
        lock(&status).record(event);
    };
    let style = ProgressStyle::with_template("{wide_msg}").expect("the template is valid");
    let line = ProgressBar::new_spinner().with_style(style);
    let serving = client.serve(
        &key,
        &outgoing,
        options,
        &on_event,
        CancellationToken::new(),
    );
    let result = tokio::select! {
        result = serving => result,
        never = show_status(&status, &line) => match never {},
    };
    line.finish_and_clear();
    result?;

    let status = lock(&status);
    println!(
        "Time is up: {} got the files, {} sent.",
        receivers(status.done),
        HumanBytes(status.sent)
    );
    println!("To serve under the same code again, run with --key {key}");
    Ok(())
}

fn lock(status: &Mutex<ServeStatus>) -> MutexGuard<'_, ServeStatus> {
    status.lock().unwrap_or_else(|e| e.into_inner())
}

fn show_serving(code: &Code, offered: &str, download_url: &Url, key: &ServeKey) {
    println!("Serving {offered}.\n");
    show_code(code, download_url);
    println!("Anyone with the code can download the files and learns your IP address.");
    println!("To serve under this code again later, run with:\n");
    println!("  --key {}\n", key.to_string().yellow());
    println!("Press Ctrl+C to stop serving.\n");
}

/// Keeps the status line current.
async fn show_status(status: &Mutex<ServeStatus>, line: &ProgressBar) -> Infallible {
    let mut ticks = tokio::time::interval(REFRESH);
    let mut shown = String::new();
    let mut printed = None;
    loop {
        ticks.tick().await;
        let now = Instant::now();
        let (text, finished) = {
            let mut status = lock(status);
            let Some(left) = status.left(now) else {
                continue;
            };
            let rate = status.rate(now);
            let finished = (status.done, status.failed);
            (status_line(&status, rate, left), finished)
        };
        if line.is_hidden() {
            let due = printed.is_none_or(|(at, was)| was != finished || now - at >= PRINT_EVERY);
            if due {
                println!("{text}");
                printed = Some((now, finished));
            }
        } else if text != shown {
            line.set_message(text.clone());
            shown = text;
        }
    }
}

/// E.g. `Uploading 12.40 MiB/s | 3 receiving | 7 done | 8.42 GiB sent | 71h 12m left`.
fn status_line(status: &ServeStatus, rate: u64, left: Duration) -> String {
    let activity = if status.reconnecting {
        "Reconnecting...".to_owned()
    } else if status.receiving == 0 {
        "Waiting for receivers".to_owned()
    } else {
        format!("Uploading {}/s", HumanBytes(rate))
    };
    let mut parts = vec![activity];
    if status.receiving > 0 {
        parts.push(format!("{} receiving", status.receiving));
    }
    let minutes = left.as_secs() / 60;
    parts.extend([
        format!("{} done", status.done),
        format!("{} sent", HumanBytes(status.sent)),
        format!("{}h {:02}m left", minutes / 60, minutes % 60),
    ]);
    if status.failed > 0 {
        parts.push(format!("{} failed", status.failed));
    }
    if status.turned_away > 0 {
        parts.push(format!("{} turned away", status.turned_away));
    }
    parts.join(" | ")
}

/// E.g. `2 entries (3.00 MiB)`.
fn offered(offer: &Offer) -> String {
    let size = offer.entries.iter().map(Node::size).sum();
    format!("{} ({})", entries(offer.entries.len()), HumanBytes(size))
}

fn entries(count: usize) -> String {
    match count {
        1 => "1 entry".into(),
        n => format!("{n} entries"),
    }
}

fn receivers(count: usize) -> String {
    match count {
        1 => "1 receiver".into(),
        n => format!("{n} receivers"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_line_shows_what_is_going_on() {
        let left = Duration::from_secs(71 * 3600 + 12 * 60 + 30);
        let mut status = ServeStatus::default();
        assert_eq!(
            status_line(&status, 0, left),
            "Waiting for receivers | 0 done | 0 B sent | 71h 12m left"
        );

        status.receiving = 3;
        status.done = 7;
        status.sent = 9_040_000_000;
        assert_eq!(
            status_line(&status, 13_002_342, left),
            "Uploading 12.40 MiB/s | 3 receiving | 7 done | 8.42 GiB sent | 71h 12m left"
        );

        // Problems only show once there are any.
        status.reconnecting = true;
        status.failed = 1;
        status.turned_away = 4;
        assert_eq!(
            status_line(&status, 0, Duration::from_secs(59)),
            "Reconnecting... | 3 receiving | 7 done | 8.42 GiB sent | 0h 00m left | 1 failed | 4 turned away"
        );
    }
}
