//! Tidyard CLI — thin shell over `tidyard-core`. No logic lives here
//! beyond argument parsing and output formatting.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use tidyard_core::{humanize, scan, ScanOptions};

#[derive(Parser)]
#[command(
    name = "tidyard",
    version,
    about = "Tidy your dev yard — safe storage management for agentic coding",
    long_about = "Tidyard accounts for dev-machine storage (Docker, local CI, \
                  worktrees, caches) and, in later versions, reclaims only \
                  what it can prove safe. Scanning is always read-only."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan a directory (read-only) and report where the space went
    Scan {
        /// Directory to scan
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Emit the full report as JSON
        #[arg(long)]
        json: bool,
        /// How many top directories/files to list
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Walker threads (0 = automatic)
        #[arg(long, default_value_t = 0)]
        threads: usize,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Scan {
            path,
            json,
            top,
            threads,
        } => {
            let options = ScanOptions {
                top_n: top,
                threads,
            };
            match scan(&path, &options) {
                Ok(report) => {
                    if json {
                        match serde_json::to_string_pretty(&report) {
                            Ok(text) => println!("{text}"),
                            Err(e) => {
                                eprintln!("error: could not serialize report: {e}");
                                return ExitCode::FAILURE;
                            }
                        }
                    } else {
                        print_human(&report);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

fn print_human(report: &tidyard_core::ScanReport) {
    let t = &report.totals;
    println!("Tidyard scan — {}", report.root.display());
    println!(
        "  {} files, {} dirs, {} symlinks, {} errors, in {} ms",
        t.files, t.dirs, t.symlinks, t.errors, report.elapsed_ms
    );
    println!(
        "  apparent {} · allocated {}",
        humanize(t.apparent_bytes),
        humanize(t.allocated_bytes)
    );

    if !report.categories.is_empty() {
        println!("\nBy category (allocated):");
        for c in &report.categories {
            println!(
                "  {:>10}  {:>10} apparent  {:>8} files  {}",
                humanize(c.allocated_bytes),
                humanize(c.apparent_bytes),
                c.files,
                c.label
            );
        }
    }

    if !report.top_dirs.is_empty() {
        println!("\nLargest directories (subtree allocated):");
        for d in &report.top_dirs {
            println!(
                "  {:>10}  {:>8} files  {}",
                humanize(d.allocated_bytes),
                d.files,
                d.path.display()
            );
        }
    }

    if !report.top_files.is_empty() {
        println!("\nLargest files (allocated):");
        for f in &report.top_files {
            println!(
                "  {:>10}  {}",
                humanize(f.allocated_bytes),
                f.path.display()
            );
        }
    }
}
