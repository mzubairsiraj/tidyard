//! Tidyard CLI — thin shell over `tidyard-core`. No logic lives here
//! beyond argument parsing and output formatting.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use tidyard_core::{
    docker_report, humanize, scan, worktrees_report, DockerReport, ScanOptions, WorktreesReport,
};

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
    /// Report Docker disk usage (read-only): images, containers,
    /// volumes and build cache, with reclaimable estimates and
    /// safety labels. Honours DOCKER_HOST.
    Docker {
        /// Emit the full report as JSON
        #[arg(long)]
        json: bool,
        /// How many top items per type to list
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Classify a repo's git worktrees (read-only): REMOVE only when
    /// clean + merged + fully pushed + no ignored files of value.
    /// Never fetches; remote state is as of the last fetch.
    Worktrees {
        /// Any path inside the repo (defaults to current directory)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Emit the full report as JSON
        #[arg(long)]
        json: bool,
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
        Command::Worktrees { path, json } => match worktrees_report(&path) {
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
                    print_worktrees(&report);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Command::Docker { json, top } => match docker_report(top) {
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
                    print_docker(&report);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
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

fn print_docker(report: &DockerReport) {
    let daemon = &report.daemon;
    println!("Tidyard docker — {}", report.endpoint);
    println!(
        "  daemon {} (API {}, {}/{}) · {} ms · read-only, nothing deleted",
        daemon.version.as_deref().unwrap_or("?"),
        daemon.api_version.as_deref().unwrap_or("?"),
        daemon.os.as_deref().unwrap_or("?"),
        daemon.arch.as_deref().unwrap_or("?"),
        report.elapsed_ms
    );

    println!(
        "\n{:<14} {:>6} {:>7} {:>12} {:>14}",
        "TYPE", "TOTAL", "ACTIVE", "SIZE", "RECLAIMABLE*"
    );
    for (label, t) in [
        ("Images", &report.images),
        ("Containers", &report.containers),
        ("Volumes", &report.volumes),
        ("Build cache", &report.build_cache),
    ] {
        println!(
            "{:<14} {:>6} {:>7} {:>12} {:>14}",
            label,
            t.total,
            t.active,
            humanize(t.size_bytes),
            humanize(t.reclaimable_bytes)
        );
    }

    if !report.top_images.is_empty() {
        println!("\nLargest images (unique bytes):");
        for i in &report.top_images {
            let name = if i.dangling {
                "<dangling>".to_string()
            } else {
                i.tags.join(", ")
            };
            println!(
                "  {:>10} unique · {:>10} total  [{:<14}] {} — {}",
                humanize(i.unique_bytes),
                humanize(i.size_bytes),
                i.verdict.label(),
                name,
                i.reason
            );
        }
    }
    if !report.top_containers.is_empty() {
        println!("\nLargest containers (writable layer):");
        for c in &report.top_containers {
            println!(
                "  {:>10}  [{:<14}] {} ({}, {}) — {}",
                humanize(c.size_rw_bytes),
                c.verdict.label(),
                c.names.join(", "),
                c.image,
                c.state,
                c.reason
            );
        }
    }
    if !report.top_volumes.is_empty() {
        println!("\nLargest volumes:");
        for v in &report.top_volumes {
            let size = v.size_bytes.map(humanize).unwrap_or_else(|| "?".into());
            println!(
                "  {:>10}  [{:<14}] {} — {}",
                size,
                v.verdict.label(),
                v.name,
                v.reason
            );
        }
    }
    if !report.top_build_cache.is_empty() {
        println!("\nLargest build cache:");
        for c in &report.top_build_cache {
            println!(
                "  {:>10}  [{:<14}] {} ({}) — {}",
                humanize(c.size_bytes),
                c.verdict.label(),
                c.id,
                c.cache_type,
                c.reason
            );
        }
    }

    println!(
        "\n* Reclaimable is Docker's estimate; shared layers mean actual freed bytes can differ."
    );
    for caveat in &report.caveats {
        println!("  note: {caveat}");
    }
}

fn print_worktrees(report: &WorktreesReport) {
    println!("Tidyard worktrees — {}", report.repo_path.display());
    println!(
        "  default branch: {} ({}) · remotes: {} · stash entries: {} (repo-wide) · {} ms · read-only, no fetch",
        report.default_branch.as_deref().unwrap_or("unknown"),
        report.default_branch_source,
        if report.remotes.is_empty() {
            "none".to_string()
        } else {
            report.remotes.join(", ")
        },
        report
            .stash_count
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".into()),
        report.elapsed_ms
    );

    for w in &report.worktrees {
        let name = match (&w.branch, w.detached) {
            (Some(b), _) => b.clone(),
            (None, true) => format!(
                "detached@{}",
                w.head_sha
                    .as_deref()
                    .unwrap_or("?")
                    .chars()
                    .take(8)
                    .collect::<String>()
            ),
            (None, false) => "(no branch)".to_string(),
        };
        let size = w
            .size
            .as_ref()
            .map(|s| humanize(s.allocated_bytes))
            .unwrap_or_else(|| "?".into());
        let age = w
            .age_days
            .map(|d| format!("{d}d"))
            .unwrap_or_else(|| "?".into());
        println!(
            "\n  [{:<14}] {:<28} {:>10}  age {:>5}  {}{}",
            w.verdict.label(),
            name,
            size,
            age,
            w.path.display(),
            if w.is_main { "  (main)" } else { "" }
        );
        if let Some(size) = &w.size {
            let cats: Vec<String> = size
                .categories
                .iter()
                .filter(|c| c.allocated_bytes > 0)
                .take(4)
                .map(|c| format!("{} {}", c.label, humanize(c.allocated_bytes)))
                .collect();
            if !cats.is_empty() {
                println!("      {}", cats.join(" · "));
            }
        }
        for reason in &w.reasons {
            println!("      - {reason}");
        }
    }

    let t = &report.totals;
    println!(
        "\n  REMOVE {} ({}) · NEEDS-DECISION {} ({}) · KEEP-ACTIVE {} ({})",
        t.remove_count,
        humanize(t.remove_bytes),
        t.needs_decision_count,
        humanize(t.needs_decision_bytes),
        t.keep_active_count,
        humanize(t.keep_active_bytes)
    );
    println!("  Reclaimable estimate = allocated bytes of REMOVE worktrees only.");
    for caveat in &report.caveats {
        println!("  note: {caveat}");
    }
}
