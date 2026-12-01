//! Command-line entry point for the Devin Desktop patcher.

mod backup;
mod bundle;
mod daemon;
mod locate;
mod patcher;
mod signatures;

// Tray application modules. These are compiled into the DevinTab.exe binary
// (src/bin/devin-tab.rs) through #[path] includes of the same files; they are
// declared here as well so `cargo check`/`cargo build` on the CLI crate
// type-checks them too.
#[allow(dead_code)]
mod autostart;
#[allow(dead_code)]
mod tray;
#[allow(dead_code)]
mod watcher;

use anyhow::Result;
use clap::{Parser, Subcommand};
use regex::Regex;
use std::collections::HashMap;
use std::path::PathBuf;

use backup::RestoreOutcome;
use bundle::BundleOutcome;
use locate::{find_assets_dir, find_project_root, is_client_running};
use patcher::{resolve_rule_file, ApplyStatus, FileResolution, PatchEngine};
use signatures::load_signatures;

#[derive(Debug, Parser)]
#[command(name = "devin-tab-cli")]
#[command(version, about = "Patch and inspect Devin Desktop tab integration")]
struct Cli {
    /// Path to the client's resources/app directory.
    #[arg(long, global = true, value_name = "DIR")]
    path: Option<PathBuf>,

    /// Path to a signatures.toml override.
    #[arg(long, global = true, value_name = "PATH")]
    signatures: Option<PathBuf>,

    /// Path to the devin-toolkit project root (the directory holding core/
    /// and plugins/). Default: the parent of the core-rust directory the
    /// executable lives in.
    #[arg(long, global = true, value_name = "DIR")]
    project: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Apply signatures and bundle injection.
    Apply,
    /// Restore original asset files from .bak backups.
    Restore,
    /// Show client and per-rule patch state.
    Status,
    /// Verify signature regexes against asset files.
    Verify,
    /// Run the tab bridge daemon (WebSocket router on 127.0.0.1:8793).
    Daemon,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(2);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    match &cli.command {
        Commands::Verify => {
            if verify_command(&cli)? {
                Ok(())
            } else {
                std::process::exit(1);
            }
        }
        Commands::Status => status_command(&cli),
        Commands::Apply => apply_command(&cli),
        Commands::Restore => restore_command(&cli),
        Commands::Daemon => daemon::run(),
    }
}

fn apply_command(cli: &Cli) -> Result<()> {
    let assets = find_assets_dir(cli.path.as_deref())?;
    let rules = load_signatures(cli.signatures.as_deref())?;
    let project_root = find_project_root(cli.project.as_deref());

    println!("== APPLY signatures ==");
    println!("assets:  {}", assets.display());
    println!("project: {}", project_root.display());
    if is_client_running() {
        println!();
        println!("NOTE: Devin Desktop is currently RUNNING. Files are patched on disk");
        println!("      but the client only reads them at startup — fully restart Devin");
        println!("      Desktop afterwards for the patch to take effect.");
    }
    println!();

    let mut report = PatchEngine::apply(&rules, &assets, &project_root);

    // Step 2 of apply: runtime+plugins bundle injection (15th patch point).
    let (outcome, bundle_file) = bundle::inject_runtime_bundle(&assets, &project_root);
    report.bundle = Some(match &outcome {
        BundleOutcome::Injected => patcher::ApplyReport {
            rule_id: "15_runtime_bundle".to_string(),
            status: ApplyStatus::Applied,
        },
        BundleOutcome::Skipped(reason) => patcher::ApplyReport {
            rule_id: "15_runtime_bundle".to_string(),
            status: ApplyStatus::Skipped(reason.clone()),
        },
    });
    if outcome == BundleOutcome::Injected {
        if let Some(path) = bundle_file {
            if !report.changed_files.contains(&path) {
                report.changed_files.push(path);
            }
        }
    }

    let total = report.rules.len() + 1;
    let mut index = 0;
    for rule_report in &report.rules {
        index += 1;
        println!(
            "[{:02}/{:02}] {:<32} {}",
            index, total, rule_report.rule_id, rule_report.status
        );
    }
    if let Some(bundle_report) = &report.bundle {
        println!(
            "[{:02}/{:02}] {:<32} {}",
            total, total, bundle_report.rule_id, bundle_report.status
        );
    }

    println!();
    if report.changed_files.is_empty() {
        println!("No files changed.");
    } else {
        println!("changed files:");
        for path in &report.changed_files {
            println!("  {}", path.display());
        }
    }
    println!();
    println!("Done. Fully restart Devin Desktop to test.");

    Ok(())
}

fn restore_command(cli: &Cli) -> Result<()> {
    let assets = find_assets_dir(cli.path.as_deref())?;
    let rules = load_signatures(cli.signatures.as_deref())?;

    println!("== RESTORE from .bak ==");
    println!("assets: {}", assets.display());
    println!();

    // Collect the unique resolved target files of every rule plus the
    // WorkspaceTabPanel chunk (the bundle injection target, not a rule).
    let mut cache = HashMap::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for rule in &rules {
        if let FileResolution::Found(path) = resolve_rule_file(rule, &assets, &mut cache) {
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(&assets) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("chunk-WorkspaceTabPanel-") && name.ends_with(".js") {
                let path = entry.path();
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
    }
    files.sort();

    let results = backup::restore(&files);
    let mut restored = 0;
    for result in &results {
        match &result.outcome {
            RestoreOutcome::Restored => {
                restored += 1;
                println!("  restored: {}", display_name(&result.file));
            }
            RestoreOutcome::BackupMissing => {
                println!("  no .bak (untouched?): {}", display_name(&result.file));
            }
            RestoreOutcome::Failed(error) => {
                println!("  !! FAILED {}: {}", display_name(&result.file), error);
            }
        }
    }

    println!();
    println!("{restored} file(s) restored. Fully restart Devin Desktop.");
    Ok(())
}

fn display_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn verify_command(cli: &Cli) -> Result<bool> {
    let assets = find_assets_dir(cli.path.as_deref())?;
    let rules = load_signatures(cli.signatures.as_deref())?;
    let reports = PatchEngine::verify(&rules, &assets);
    let total = reports.len();

    println!("== VERIFY signatures ==");
    println!("assets: {}", assets.display());
    println!();

    for (index, report) in reports.iter().enumerate() {
        println!(
            "[{:02}/{:02}] {:<32} {}",
            index + 1,
            total,
            report.rule_id,
            report.status
        );
        if let Some(detail) = &report.detail {
            println!("       detail: {detail}");
        }
    }

    let failed = reports.iter().filter(|report| report.is_failure()).count();
    println!();
    if failed == 0 {
        println!("VERIFY OK: every rule is either found exactly once or already applied.");
    } else {
        println!("VERIFY FAILED: {failed}/{total} rules match neither pristine nor patched state.");
    }

    Ok(failed == 0)
}

fn status_command(cli: &Cli) -> Result<()> {
    let assets = find_assets_dir(cli.path.as_deref())?;
    let rules = load_signatures(cli.signatures.as_deref())?;
    let total = rules.len();

    println!("== devin-tab-cli status ==");
    println!("assets: {}", assets.display());
    println!(
        "client running: {}",
        if is_client_running() { "yes" } else { "no" }
    );
    println!();
    println!("rules:");

    let mut cache = HashMap::new();
    for (index, rule) in rules.iter().enumerate() {
        let state = if !rule.enabled {
            "disabled".to_string()
        } else {
            match resolve_rule_file(rule, &assets, &mut cache) {
                FileResolution::Found(path) => match patcher::read_universal(&path) {
                    Ok(contents) => {
                        let marker_hit = Regex::new(&rule.marker)
                            .map(|marker| marker.is_match(&contents))
                            .unwrap_or(false);
                        if marker_hit {
                            "PATCHED".to_string()
                        } else {
                            "pristine".to_string()
                        }
                    }
                    Err(_) => "READ ERROR".to_string(),
                },
                FileResolution::NoMatch => "FILE UNRESOLVED".to_string(),
                FileResolution::Ambiguous(n) => format!("AMBIGUOUS ({n} files)"),
            }
        };

        println!(
            "  [{:02}/{:02}] {:<32} {}",
            index + 1,
            total,
            rule.id,
            state
        );
    }

    // Bundle injection state.
    if let Ok(entries) = std::fs::read_dir(&assets) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("chunk-WorkspaceTabPanel-") && name.ends_with(".js") {
                if let Ok(contents) = patcher::read_universal(&entry.path()) {
                    println!(
                        "  runtime bundle: {}",
                        if contents.contains(bundle::RUNTIME_BEGIN) {
                            "injected"
                        } else {
                            "not injected"
                        }
                    );
                }
            }
        }
    }

    Ok(())
}
