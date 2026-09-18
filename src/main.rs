mod cache;
mod cat;
mod changes;
mod dir;
mod history;
mod scan;
mod ui;

use clap::Parser;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "hog", version, about = "Find out what hogs your disk. A fast TUI disk usage explorer.")]
struct Args {
    /// Folder to scan
    #[arg(default_value = "/")]
    path: PathBuf,

    /// Folder levels to index up front. Deeper folders expand on demand.
    #[arg(short, long, default_value_t = 6)]
    depth: usize,

    /// Scanner threads. Defaults to the CPU count; more does not help, the kernel is the limit.
    #[arg(short, long)]
    threads: Option<usize>,

    /// Ignore the saved result of the last run and scan everything again.
    #[arg(long)]
    fresh: bool,

    /// Scan without the TUI and print timing. For development.
    #[arg(long, hide = true)]
    bench: bool,
}

fn main() {
    let args = Args::parse();
    let root = args.path.canonicalize().unwrap_or_else(|e| {
        eprintln!("hog: {}: {e}", args.path.display());
        std::process::exit(1)
    });
    let threads = args.threads.unwrap_or_else(|| {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        cores.clamp(4, 16)
    });
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global().ok();

    let scanner = Arc::new(scan::Scanner::new(root.clone(), args.depth));
    match if args.fresh { None } else { cache::load(&root, args.depth) } {
        Some(c) => scanner.resume(c),
        None => scanner.start(),
    }
    if args.bench {
        while scanner.scanning() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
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
