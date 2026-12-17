use std::path::PathBuf;

use clap::builder::RangedU64ValueParser;
use clap::{Parser, ValueEnum};
use fsend_proto::code::{Code, ServeKey};
use fsend_proto::peer::checksum::Algorithm;
use fsend_proto::relay::MAX_RECEIVERS;
use url::Url;

/// The `--checksums` value that offers none.
pub const NO_CHECKSUMS: &str = "none";

#[derive(Parser)]
#[command(name = "fsend", about, long_about = None)]
pub struct Args {
    /// Log verbosity: error, warn, info, debug or trace. Defaults to error.
    #[arg(long, short)]
    pub log_level: Option<tracing::Level>,

    /// Server that introduces the two peers.
    /// Defaults to https://api.fsend.sh.
    #[arg(long, value_parser = web_url)]
    pub server_url: Option<Url>,

    /// The base download URL of the fsend webapp instance.
    /// Defaults to https://fsend.sh.
    #[arg(long, value_parser = web_url)]
    pub download_url: Option<Url>,

    /// Path of the fsend config file.
    /// To print the default path, run `fsend config`.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub mode: Mode,
}

#[derive(clap::Subcommand)]
pub enum Mode {
    /// Send files or folders, printing a share code for pairing.
    #[command(alias = "s")]
    Send {
        /// Files or folders to send.
        #[arg(required = true)]
        files: Vec<PathBuf>,

        #[command(flatten)]
        offering: Offering,
    },
    /// Serve files or folders to any number of receivers under one code.
    Serve {
        /// Files or folders to serve.
        #[arg(required = true)]
        files: Vec<PathBuf>,

        /// Serve under the code of an earlier serve, with the key it printed.
        #[arg(long)]
        key: Option<ServeKey>,

        /// Receivers served at once, up to 64. More are turned away until one is done.
        #[arg(
            long,
            default_value_t = MAX_RECEIVERS,
            value_parser = RangedU64ValueParser::<usize>::new().range(1..=MAX_RECEIVERS as u64)
        )]
        max_receivers: usize,

        #[command(flatten)]
        offering: Offering,
    },
    /// Receive files or folders using a share code.
    #[command(alias = "r")]
    Receive {
        /// What to do with existing files that differ from the offered ones.
        /// Partial copies are always resumed. Defaults to `ask`, or `skip` with `-y`.
        #[arg(long, value_enum)]
        on_conflict: Option<OnConflict>,

        /// Directory to write the received files into. Defaults to the current working directory.
        #[arg(long, short, default_value = ".")]
        output_dir: PathBuf,

        /// Share code, e.g. K7Q29XMV4P
        code: Code,

        /// Accept the offer without prompting.
        #[arg(long, short = 'y')]
        auto_accept: bool,
    },
    /// Print the CLI and protocol versions, and which config file is read.
    #[command(alias = "v")]
    Version,
    /// Print the path of the config file.
    #[command(alias = "c")]
    Config,
}

/// How `send` and `serve` offer the files.
#[derive(Clone, Copy, clap::Args)]
pub struct Offering {
    /// Send the data as is instead of zstd-compressed.
    #[arg(long)]
    pub no_compression: bool,

    /// Offer checksums of all files. `sha256` or `none` (default).
    /// This can be set in the config file.
    #[arg(
        long,
        value_name = "ALGORITHM",
        num_args = 0..=1,
        require_equals = true,
        default_value = NO_CHECKSUMS,
        default_missing_value = "sha256",
        value_parser = checksums
    )]
    pub checksums: std::option::Option<Algorithm>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OnConflict {
    Ask,
    Skip,
    Replace,
}

pub fn checksums(input: &str) -> Result<Option<Algorithm>, String> {
    match input {
        NO_CHECKSUMS => Ok(None),
        _ => Algorithm::from_str(input, false).map(Some),
    }
}

/// An http or https URL.
pub fn web_url(input: &str) -> Result<Url, String> {
    let url = Url::parse(input).map_err(|e| e.to_string())?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err("expected a https or http URL".into());
    }

    Ok(url)
}
