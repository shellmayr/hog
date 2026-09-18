use ratatui::style::Color;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cat {
    Apps,
    Media,
    Documents,
    Code,
    Deps,
    Build,
    Caches,
    Trash,
    Git,
    Archives,
    Vms,
    Backups,
    Binaries,
    Other,
}

pub const CAT_COUNT: usize = 14;

pub const ALL: [Cat; CAT_COUNT] = [
    Cat::Apps,
    Cat::Media,
    Cat::Documents,
    Cat::Code,
    Cat::Deps,
    Cat::Build,
    Cat::Caches,
    Cat::Trash,
    Cat::Git,
    Cat::Archives,
    Cat::Vms,
    Cat::Backups,
    Cat::Binaries,
    Cat::Other,
];

impl Cat {
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Cat::Apps => "Apps",
            Cat::Media => "Media",
            Cat::Documents => "Documents",
            Cat::Code => "Code",
            Cat::Deps => "Deps & toolchains",
            Cat::Build => "Build output",
            Cat::Caches => "Caches & logs",
            Cat::Trash => "Trash",
            Cat::Git => "Git",
            Cat::Archives => "Archives & images",
            Cat::Vms => "VMs & containers",
            Cat::Backups => "Backups",
            Cat::Binaries => "Binaries",
            Cat::Other => "Other",
        }
    }

    pub fn color(self) -> Color {
        match self {
            Cat::Apps => Color::Rgb(86, 156, 214),
            Cat::Media => Color::Rgb(206, 145, 120),
            Cat::Documents => Color::Rgb(220, 220, 170),
            Cat::Code => Color::Rgb(78, 201, 176),
            Cat::Deps => Color::Rgb(197, 134, 192),
            Cat::Build => Color::Rgb(215, 186, 125),
            Cat::Caches => Color::Rgb(244, 71, 71),
            Cat::Trash => Color::Rgb(255, 140, 0),
            Cat::Git => Color::Rgb(181, 206, 168),
            Cat::Archives => Color::Rgb(156, 220, 254),
            Cat::Vms => Color::Rgb(218, 112, 214),
            Cat::Backups => Color::Rgb(255, 215, 0),
            Cat::Binaries => Color::Rgb(128, 128, 128),
            Cat::Other => Color::Rgb(96, 96, 96),
        }
    }

    /// Folders whose insides are rarely interesting. The initial scan sums them
    /// as one item; the user can still expand them on demand.
    pub fn opaque(self) -> bool {
        matches!(self, Cat::Deps | Cat::Build | Cat::Git)
    }
}

pub struct DirClass {
    pub cat: Option<Cat>,
    /// A macOS package (.app, .photoslibrary, ...). Shown as one item, never expanded.
    pub bundle: bool,
}

pub fn classify_dir(name: &str) -> DirClass {
    if let Some(cat) = bundle_cat(name) {
        return DirClass { cat: Some(cat), bundle: true };
    }
    let cat = match name {
        "node_modules" | ".venv" | "venv" | ".virtualenvs" | "site-packages" | ".cargo"
        | ".rustup" | ".npm" | ".yarn" | ".pnpm" | ".pnpm-store" | ".gradle" | ".m2"
        | ".ivy2" | "Pods" | ".bundle" | ".gem" | ".nvm" | ".pyenv" | ".uv" | ".conda"
        | "miniconda3" | "anaconda3" | ".tox" | ".cocoapods" | ".sdkman" | ".asdf"
        | ".bun" | ".deno" | ".go" | ".ollama" => Some(Cat::Deps),
        "target" | "build" | "dist" | ".next" | ".nuxt" | ".build" | "DerivedData"
        | "__pycache__" | ".turbo" | ".parcel-cache" | ".swiftpm" | "cmake-build-debug"
        | "cmake-build-release" => Some(Cat::Build),
        "Caches" | "Cache" | "cache" | ".cache" | "CachedData" | "Code Cache" | "GPUCache"
        | "tmp" | "temp" | "Temp" | ".tmp" | "Temporary Items" | "Logs" | "logs" | "log"
        | "DiagnosticReports" => Some(Cat::Caches),
        ".Trash" | ".Trashes" | "Trash" => Some(Cat::Trash),
        ".git" | ".hg" | ".svn" => Some(Cat::Git),
        "com.docker.docker" | ".docker" | ".colima" | ".lima" | ".orbstack" | ".minikube"
        | ".rd" | ".vagrant.d" | "VirtualBox VMs" | "Parallels" | "Virtual Machines.localized"
        | "CoreSimulator" => Some(Cat::Vms),
        "Backup" | "Backups" | "MobileSync" | "Backups.backupdb" | "Time Machine Backups" => {
            Some(Cat::Backups)
        }
        _ => None,
    };
    DirClass { cat, bundle: false }
}

fn bundle_cat(name: &str) -> Option<Cat> {
    let ext = name.rsplit_once('.')?.1;
    match ext {
        "app" => Some(Cat::Apps),
        "appex" | "kext" | "framework" | "bundle" | "plugin" | "xpc" => Some(Cat::Binaries),
        "photoslibrary" | "aplibrary" | "imovielibrary" | "fcpbundle" | "tvlibrary"
        | "musiclibrary" | "iMovieLibrary" => Some(Cat::Media),
        "xcodeproj" | "xcworkspace" | "playground" => Some(Cat::Code),
        "utm" | "pvm" | "vmwarevm" | "linux" => Some(Cat::Vms),
        "sparsebundle" => Some(Cat::Archives),
        _ => None,
    }
}

pub fn classify_file(name: &str) -> Cat {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return Cat::Other;
    };
    if ext.len() > 12 {
        return Cat::Other;
    }
    let mut buf = [0u8; 12];
    for (dst, src) in buf.iter_mut().zip(ext.bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    let ext = std::str::from_utf8(&buf[..ext.len()]).unwrap_or("");
    match ext {
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "wmv" | "flv" | "mts" | "mp3"
        | "m4a" | "flac" | "wav" | "aac" | "ogg" | "aiff" | "aif" | "jpg" | "jpeg" | "png"
        | "gif" | "heic" | "heif" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "tiff"
        | "tif" | "bmp" | "webp" | "svg" | "psd" | "ai" | "sketch" | "fig" => Cat::Media,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "key" | "pages"
        | "numbers" | "txt" | "md" | "rtf" | "epub" | "csv" | "odt" | "ods" | "odp" => {
            Cat::Documents
        }
        "rs" | "go" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "java" | "kt"
        | "swift" | "c" | "h" | "cpp" | "cc" | "hpp" | "m" | "mm" | "rb" | "php" | "cs"
        | "html" | "css" | "scss" | "json" | "yaml" | "yml" | "toml" | "xml" | "sql" | "sh"
        | "zsh" | "lock" | "ipynb" | "proto" | "graphql" | "vue" | "svelte" | "lua"
        | "scala" | "ex" | "exs" | "erl" | "hs" | "ml" | "clj" | "dart" | "r" | "jl" => {
            Cat::Code
        }
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "dmg" | "iso"
        | "pkg" | "xip" | "cpio" | "lz4" => Cat::Archives,
        "vmdk" | "qcow2" | "vdi" | "vhd" | "vhdx" | "img" | "ova" | "vbox" => Cat::Vms,
        "dylib" | "so" | "a" | "o" | "exe" | "dll" | "wasm" | "bin" | "jar" | "class"
        | "rlib" | "rmeta" | "pyc" | "dSYM" => Cat::Binaries,
        _ => Cat::Other,
    }
}
