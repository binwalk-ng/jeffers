//! Command-line interface.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{ArgAction, Parser, ValueEnum};
use env_logger::Env;

use jeffers::error::Error;
use jeffers::extract::{ExtractOptions, MetadataOptions, NamePolicy, extract};
use jeffers::fs::build_tree;
use jeffers::image::Image;
use jeffers::scan::{CrcPolicy, ScanOptions, detect_endian, scan_with_options};
use jeffers::structures::Endianness;

/// JFFS2 byte-order selection.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum EndianChoice {
    /// Detect byte order automatically.
    Auto,
    /// Force little-endian.
    Little,
    /// Force big-endian.
    Big,
}

/// Name sanitization policy.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum NamePolicyChoice {
    /// Sanitize invalid names.
    Sanitize,
    /// Skip entries with invalid names.
    Skip,
    /// Abort on invalid names.
    Error,
}

impl From<NamePolicyChoice> for NamePolicy {
    fn from(value: NamePolicyChoice) -> Self {
        match value {
            NamePolicyChoice::Sanitize => Self::Sanitize,
            NamePolicyChoice::Skip => Self::Skip,
            NamePolicyChoice::Error => Self::Error,
        }
    }
}

/// Cross-platform JFFS2 filesystem extraction tool.
#[derive(Debug, Parser)]
#[command(
    name = "jeffers",
    version,
    about = "Cross-platform JFFS2 filesystem extraction tool",
    disable_help_subcommand = true
)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    /// JFFS2 image to extract.
    #[arg(value_name = "IMAGE")]
    pub image: PathBuf,

    /// Extract files into this directory.
    #[arg(
        short = 'd',
        long = "dest",
        value_name = "DIR",
        default_value = "jffs2-root"
    )]
    pub dest: PathBuf,

    /// Overwrite existing outputs.
    #[arg(short = 'f', long = "force")]
    pub force: bool,

    /// Increase verbosity (-v, -vv, -vvv).
    #[arg(short = 'v', long = "verbose", action = ArgAction::Count)]
    pub verbose: u8,

    /// Suppress non-error output. Overrides --verbose.
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,

    /// Byte order of the image.
    #[arg(long = "endian", value_enum, default_value_t = EndianChoice::Auto)]
    pub endian: EndianChoice,

    /// Treat node and payload CRC mismatches as fatal.
    #[arg(long = "strict-crc", conflicts_with = "ignore_crc")]
    pub strict_crc: bool,

    /// Skip node and payload CRC checks. Header CRCs are still verified.
    #[arg(long = "ignore-crc")]
    pub ignore_crc: bool,

    /// List entries without extracting them. The list is printed even with
    /// --quiet.
    #[arg(long = "list")]
    pub list: bool,

    /// Scan and report without writing files. Decompression is not attempted.
    #[arg(long = "dry-run")]
    pub dry_run: bool,

    /// Do not restore Unix mode bits.
    #[arg(long = "no-preserve-mode")]
    pub no_preserve_mode: bool,

    /// Do not restore timestamps.
    #[arg(long = "no-preserve-times")]
    pub no_preserve_times: bool,

    /// Attempt to restore owner and group IDs.
    #[arg(long = "preserve-owner")]
    pub preserve_owner: bool,

    /// Maximum output or in-memory reconstruction size, in bytes. Zero means no limit.
    #[arg(long = "max-file-size", value_name = "BYTES", default_value_t = jeffers::extract::DEFAULT_MAX_FILE_SIZE.get())]
    pub max_file_size: u64,

    /// Maximum decompressed size of a single inode extent, in bytes. Zero means no limit.
    #[arg(long = "max-extent-size", value_name = "BYTES", default_value_t = jeffers::extract::DEFAULT_MAX_EXTENT_SIZE.get())]
    pub max_extent_size: u64,

    /// How to handle names that are invalid on this platform.
    #[arg(long = "name-policy", value_enum, default_value_t = NamePolicyChoice::Sanitize)]
    pub name_policy: NamePolicyChoice,
}

impl Cli {
    const fn crc_policy(&self) -> CrcPolicy {
        if self.strict_crc {
            CrcPolicy::Strict
        } else if self.ignore_crc {
            CrcPolicy::Ignore
        } else {
            CrcPolicy::Lenient
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(&cli);

    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if let Some(Error::DestinationExists(_)) = err.downcast_ref::<Error>() {
                println!("Destination path already exists!");
            } else {
                eprintln!("error: {err:#}");
            }

            ExitCode::from(exit_code(&err))
        }
    }
}

/// Map an error to a process exit code compatible with Jefferson.
///
/// Jefferson exits with `-1` (255) when the destination already exists or the
/// image is empty, and with `1` for other failures.
fn exit_code(err: &anyhow::Error) -> u8 {
    match err.downcast_ref::<Error>() {
        Some(Error::DestinationExists(_) | Error::EmptyImage) => 255,
        _ => 1,
    }
}

/// Execute a parsed command-line invocation.
///
/// # Errors
///
/// Returns an error if the image cannot be opened or scanned, or if
/// extraction fails.
pub fn run(cli: &Cli) -> Result<()> {
    let image = Image::open(&cli.image)
        .with_context(|| format!("failed to open {}", cli.image.display()))?;

    let endian = match cli.endian {
        EndianChoice::Auto => detect_endian(&image),
        EndianChoice::Little => Endianness::Little,
        EndianChoice::Big => Endianness::Big,
    };

    let index = scan_with_options(
        &image,
        endian,
        ScanOptions {
            crc_policy: cli.crc_policy(),
        },
    )
    .context("failed to scan image")?;

    if !cli.quiet {
        println!("endianness: {}", endian.symbol());
        println!("Jffs2_raw_dirent count: {}", index.stats.dirents);
        println!("Jffs2_raw_inode count: {}", index.stats.inodes);
    }

    let scan_warnings =
        index.stats.malformed + index.stats.header_crc_failures + index.stats.crc_warnings;
    if !cli.quiet && scan_warnings > 0 {
        println!(
            "scan warnings: {} malformed, {} header CRC failures, {} CRC warnings",
            index.stats.malformed, index.stats.header_crc_failures, index.stats.crc_warnings
        );
    }

    if cli.list {
        let tree = build_tree(&index);
        for entry in &tree.entries {
            println!("{}", jeffers::extract::format_path(&entry.path));
        }
        return Ok(());
    }

    if cli.dry_run {
        let tree = build_tree(&index);
        if !cli.quiet {
            println!(
                "dry run: {} entries, {} warnings",
                tree.stats.entries,
                tree.stats.warnings + scan_warnings
            );
        }
        return Ok(());
    }

    let options = ExtractOptions {
        force: cli.force,
        crc_policy: cli.crc_policy(),
        metadata: MetadataOptions {
            mode: !cli.no_preserve_mode,
            times: !cli.no_preserve_times,
            owner: cli.preserve_owner,
        },
        max_file_size: NonZeroU64::new(cli.max_file_size),
        max_extent_size: NonZeroU64::new(cli.max_extent_size),
        name_policy: cli.name_policy.into(),
    };

    let report = extract(&image, &index, &cli.dest, &options).context("extraction failed")?;

    if !cli.quiet {
        println!(
            "dumping fs to {} (endianness: {})",
            report.destination.display(),
            endian.symbol()
        );
        println!(
            "extracted {} entries, skipped {}, warnings {}",
            report.extracted,
            report.skipped,
            report.warnings + scan_warnings
        );
    }

    Ok(())
}

fn init_logging(cli: &Cli) {
    let level = if cli.quiet {
        "error"
    } else {
        match cli.verbose {
            0 => "warn",
            1 => "info",
            2 => "debug",
            _ => "trace",
        }
    };

    let env = Env::default().default_filter_or(level);
    let _ = env_logger::Builder::from_env(env)
        .format_timestamp(None)
        .try_init();
}
