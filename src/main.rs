mod ui;

use clap::{Parser, Subcommand};
use hog::history::json_str;
use hog::scan::Scanner;
use hog::{cache, history};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "hog",
    version,
    about = "Find out what hogs your disk. A fast TUI disk usage explorer."
)]
struct Args {
    /// Folder to scan
    #[arg(default_value = "/")]
    path: PathBuf,

    /// Folder levels that get a row of their own. Deeper folders expand on demand.
    #[arg(short, long, default_value_t = 6, global = true)]
    depth: usize,

    /// Scanner threads. Defaults to the CPU count; more does not help, the kernel is the limit.
    #[arg(short, long, global = true)]
    threads: Option<usize>,

    /// Ignore the saved result of the last run and scan everything again.
    #[arg(long, global = true)]
    fresh: bool,

    /// Scan without the TUI and print timing. For development.
    #[arg(long, hide = true)]
    bench: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan without the TUI and report folders that grew back after a clean-up.
    Check {
        /// Folder to scan
        #[arg(default_value = "/")]
        path: PathBuf,
        /// Report only cycles that grew back at least this many megabytes.
        #[arg(long, default_value_t = 500)]
        min_mb: u64,
        /// Print the result as JSON, for other programs such as a menu bar app.
        #[arg(long)]
        json: bool,
        /// Post a macOS notification for each folder that grew back.
        #[arg(long)]
        notify: bool,
    },
    /// Run `hog check --notify` in the background on a schedule, through launchd.
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
}

#[derive(Subcommand)]
enum AgentAction {
    /// Register the background check.
    Install {
        /// Hours between checks.
        #[arg(long, default_value_t = 24)]
        every: u64,
        /// Report only cycles that grew back at least this many megabytes.
        #[arg(long, default_value_t = 500)]
        min_mb: u64,
    },
    /// Remove the background check.
    Uninstall,
}

fn main() {
    let args = Args::parse();
    let threads = args.threads.unwrap_or_else(|| {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        cores.clamp(4, 16)
    });
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global().ok();

    match args.cmd {
        Some(Cmd::Check {
            path,
            min_mb,
            json,
            notify,
        }) => {
            let scanner = scan(&path, args.depth, args.fresh);
            wait(&scanner);
            check(&scanner, min_mb * 1_000_000, json, notify);
        }
        Some(Cmd::Agent { action }) => match action {
            AgentAction::Install { every, min_mb } => agent_install(every, min_mb),
            AgentAction::Uninstall => agent_uninstall(),
        },
        None => {
            let scanner = scan(&args.path, args.depth, args.fresh);
            if args.bench {
                wait(&scanner);
                let nodes = scanner.nodes.read();
                println!(
                    "{} threads: {}, {} files, {} bytes, {} folders, {} errors",
                    threads,
                    scanner.note.lock(),
                    nodes[0].files.load(std::sync::atomic::Ordering::Relaxed),
                    nodes[0].size(),
                    scanner.folder_count(),
                    scanner.errors.load(std::sync::atomic::Ordering::Relaxed)
                );
                return;
            }
            if let Err(e) = ui::run(scanner) {
                eprintln!("hog: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn scan(path: &Path, depth: usize, fresh: bool) -> Arc<Scanner> {
    let root = path.canonicalize().unwrap_or_else(|e| {
        eprintln!("hog: {}: {e}", path.display());
        std::process::exit(1)
    });
    let scanner = Arc::new(Scanner::new(root.clone(), depth));
    match if fresh { None } else { cache::load(&root, depth) } {
        Some(c) => scanner.resume(c),
        None => scanner.start(),
    }
    scanner
}

fn wait(scanner: &Scanner) {
    while scanner.scanning() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn check(scanner: &Scanner, min: u64, json: bool, notify: bool) {
    let alerts = {
        let nodes = scanner.nodes.read();
        let sizes: std::collections::HashMap<&Path, u64> = nodes.iter().map(|n| (n.path.as_path(), n.size())).collect();
        let root = nodes[0].path.as_path();
        scanner
            .history
            .lock()
            .new_alerts(min, |p| if p == root { None } else { sizes.get(p).copied() })
    };
    if json {
        let items: Vec<String> = alerts.iter().map(history::Alert::json).collect();
        let nodes = scanner.nodes.read();
        println!(
            r#"{{"root":{},"size":{},"alerts":[{}]}}"#,
            json_str(&nodes[0].path.to_string_lossy()),
            nodes[0].size(),
            items.join(",")
        );
    } else {
        for a in &alerts {
            println!(
                "{}  grew back {} (cycle {})  now {}",
                a.path.display(),
                ui::fmt_bytes(a.regrown),
                a.cycles,
                ui::fmt_bytes(a.size)
            );
        }
        if alerts.is_empty() {
            println!("nothing grew back");
        }
    }
    if notify {
        for a in &alerts {
            let text = format!(
                "{} grew back {} since you cleaned it. Now {}.",
                a.path.display(),
                ui::fmt_bytes(a.regrown),
                ui::fmt_bytes(a.size)
            );
            let script = format!("display notification {} with title \"hog\"", applescript_str(&text));
            let _ = Command::new("osascript").arg("-e").arg(script).status();
        }
    }
}

fn applescript_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

const AGENT_LABEL: &str = "dev.hog.check";

fn agent_plist() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME is set");
    PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist"))
}

fn agent_install(every_hours: u64, min_mb: u64) {
    let exe = std::env::current_exe().expect("own path");
    let plist = agent_plist();
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>check</string>
    <string>--notify</string>
    <string>--min-mb</string>
    <string>{min_mb}</string>
  </array>
  <key>StartInterval</key><integer>{secs}</integer>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Background</string>
  <key>LowPriorityIO</key><true/>
</dict>
</plist>
"#,
        exe = exe.display(),
        secs = every_hours * 3600
    );
    std::fs::create_dir_all(plist.parent().unwrap()).expect("LaunchAgents folder");
    if plist.exists() {
        let _ = Command::new("launchctl").args(["unload", "-w"]).arg(&plist).status();
    }
    std::fs::write(&plist, body).expect("write plist");
    let ok = Command::new("launchctl")
        .args(["load", "-w"])
        .arg(&plist)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!(
            "installed {}: hog check --notify every {every_hours} h",
            plist.display()
        );
        println!(
            "the first check runs now; give your terminal or {} Full Disk Access to see everything",
            exe.display()
        );
    } else {
        eprintln!("hog: launchctl load failed, plist is at {}", plist.display());
        std::process::exit(1);
    }
}

fn agent_uninstall() {
    let plist = agent_plist();
    let _ = Command::new("launchctl").args(["unload", "-w"]).arg(&plist).status();
    match std::fs::remove_file(&plist) {
        Ok(()) => println!("removed {}", plist.display()),
        Err(e) => eprintln!("hog: {}: {e}", plist.display()),
    }
}
