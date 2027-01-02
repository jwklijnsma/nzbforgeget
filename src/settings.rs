//! Settings from the environment, read once when the server starts.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

pub fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    env(name)
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

/// LOW_MEMORY: smaller steps, for a small computer. What is set wins.
const LOW_MEMORY: [(&str, &str); 5] = [
    ("NNTP_CONNECTIONS", "4"),
    ("PAR2_MEMORY_MB", "32"),
    ("DB_MAX_CONNECTIONS", "3"),
    ("TORRENT_ACTIVE", "1"),
    ("TORRENT_PEERS", "30"),
];

/// With this much memory or less, LOW_MEMORY is on unless it is set to 0.
const SMALL: u64 = 1 << 30;

/// A setting, or what it is in low-memory mode when it is not set.
pub fn setting(get: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    let get = |name: &str| get(name).filter(|value| !value.trim().is_empty());
    get(name).or_else(|| {
        let (_, value) = LOW_MEMORY.iter().find(|(key, _)| *key == name)?;
        low_memory(get("LOW_MEMORY").as_deref()).then(|| value.to_string())
    })
}

/// LOW_MEMORY=1/0 forces the low-memory mode on or off; without it, the memory there is decides.
pub fn low_memory(mode: Option<&str>) -> bool {
    static SMALL_COMPUTER: LazyLock<bool> = LazyLock::new(|| {
        let read = |path| std::fs::read_to_string(path).unwrap_or_default();
        // Control groups version 2, or 1 on an older system.
        let mut cgroup = read("/sys/fs/cgroup/memory.max");
        if cgroup.is_empty() {
            cgroup = read("/sys/fs/cgroup/memory/memory.limit_in_bytes");
        }
        memory_limit(&read("/proc/meminfo"), &cgroup).is_some_and(|bytes| bytes <= SMALL)
    });
    match mode.map(|mode| mode.trim().to_lowercase()) {
        Some(mode) if mode != "auto" && !mode.is_empty() => {
            ["1", "true", "yes", "on"].contains(&mode.as_str())
        }
        _ => *SMALL_COMPUTER,
    }
}

/// The memory nzbforgeget may use, in bytes: the computer's, or less when its container has a limit.
pub fn memory_limit(meminfo: &str, cgroup: &str) -> Option<u64> {
    let total = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kilobytes| kilobytes * 1024);
    // "max" when there is no limit.
    let limit = cgroup.trim().parse::<u64>().ok();
    total.into_iter().chain(limit).min()
}

/// The news server the articles come from.
#[derive(Clone)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub user: String,
    pub password: String,
}

/// The torrent client, when it is switched on.
#[derive(Clone)]
pub struct TorrentSettings {
    /// Where other people's torrent clients connect to.
    pub port: u16,
    /// Torrents that are fetched at the same time; seeding ones don't count.
    pub active: usize,
    /// Most connections per torrent.
    pub peers: usize,
    /// Find people without a tracker (never used for private torrents).
    pub dht: bool,
    /// Seeding stops at this many times the size of the torrent (0: no such limit)...
    pub seed_ratio: f64,
    /// ...or after this many hours, whichever comes first. 0: no seeding.
    pub seed_hours: u64,
    /// Most kilobytes per second to send, for all torrents together; 0: no limit.
    pub upload_kb: u32,
    /// A torrent nothing came in for this long fails; 0: it waits for ever.
    pub stall_hours: u64,
    /// The HTTP proxy for all torrent traffic, as it was set; None leaves it to the Admin page.
    pub proxy: Option<String>,
}

#[derive(Clone)]
pub struct Settings {
    /// Work in progress (`inter/`), the NZB files (`nzb/`) and, unless DEST_DIR is set, `complete/`.
    pub data_dir: PathBuf,
    /// Where finished downloads go: `DEST_DIR/<category>/<name>`.
    pub dest_dir: PathBuf,
    pub categories: Vec<String>,
    pub server: Option<Server>,
    pub torrents: Option<TorrentSettings>,
    pub connections: usize,
    /// Tries per article before it counts as missing.
    pub retries: u32,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub par2: bool,
    /// Memory par2 may use, in MB; 0 leaves that to par2 (half of what the computer has).
    pub par2_memory: u64,
    pub unpack: bool,
    /// Downloads added on the web page are removed after this many days; 0 keeps them.
    pub link_days: u64,
    /// Users whose downloads are removed GUEST_HOURS after they were added, finished or not.
    pub guest_users: Vec<String>,
    /// 0 keeps the downloads of the guest users like everybody else's.
    pub guest_hours: u64,
    /// `append` may be given the address of an NZB instead of the file (Prowlarr does that).
    pub fetch_urls: bool,
    /// Largest NZB file, in bytes.
    pub max_nzb: usize,
}

impl Settings {
    /// From the environment of the process (which holds the `.env` file as well).
    pub fn from_env() -> Self {
        Self::read(&env)
    }

    /// From any source of settings; the tests have their own.
    pub fn read(get: &dyn Fn(&str) -> Option<String>) -> Self {
        let get = |name: &str| setting(get, name);
        let number = |name: &str, default: u64| {
            get(name)
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(default)
        };
        let flag = |name: &str, default: bool| {
            get(name).map_or(default, |value| {
                ["1", "true", "yes", "on"].contains(&value.trim().to_lowercase().as_str())
            })
        };
        let data_dir = PathBuf::from(get("DATA_DIR").unwrap_or_else(|| "data".into()));
        // Absolute, because Sonarr and Radarr are told where the downloads are.
        let data_dir = std::path::absolute(&data_dir).unwrap_or(data_dir);
        let dest_dir = get("DEST_DIR").map_or_else(|| data_dir.join("complete"), PathBuf::from);
        let categories = get("CATEGORIES").unwrap_or_else(|| "Movies,Series,Music,Software".into());
        let server = get("NNTP_HOST").map(|host| Server {
            host,
            port: number("NNTP_PORT", 563) as u16,
            tls: flag("NNTP_SSL", true),
            user: get("NNTP_USER").unwrap_or_default(),
            password: get("NNTP_PASS").unwrap_or_default(),
        });
        let torrents = flag("TORRENTS", false).then(|| TorrentSettings {
            port: number("TORRENT_PORT", 6881).clamp(1, 65535) as u16,
            active: number("TORRENT_ACTIVE", 3).clamp(1, 50) as usize,
            peers: number("TORRENT_PEERS", 100).clamp(1, 1000) as usize,
            dht: flag("TORRENT_DHT", true),
            seed_ratio: get("TORRENT_SEED_RATIO")
                .and_then(|value| value.trim().parse().ok())
                .filter(|ratio: &f64| ratio.is_finite())
                .unwrap_or(1.0)
                .max(0.0),
            seed_hours: number("TORRENT_SEED_HOURS", 24).min(1 << 20),
            // Blocks of 16 KB are sent in one go, so a lower limit could never send one.
            upload_kb: match number("TORRENT_UPLOAD_KB", 0) {
                0 => 0,
                limit => limit.clamp(32, 1 << 21) as u32,
            },
            stall_hours: number("TORRENT_STALL_HOURS", 24).min(1 << 20),
            proxy: get("TORRENT_PROXY").map(|value| value.trim().to_string()),
        });
        Self {
            data_dir,
            dest_dir,
            categories: categories
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty() && safe_name(name) == *name)
                .map(str::to_string)
                .collect(),
            server,
            torrents,
            connections: number("NNTP_CONNECTIONS", 16).clamp(1, 100) as usize,
            retries: number("NNTP_RETRIES", 3).clamp(1, 20) as u32,
            timeout: Duration::from_secs(number("NNTP_TIMEOUT", 60).max(1)),
            connect_timeout: Duration::from_secs(number("NNTP_CONNECT_TIMEOUT", 30).max(1)),
            par2: flag("PAR2", true),
            par2_memory: number("PAR2_MEMORY_MB", 0).min(1 << 20),
            unpack: flag("UNPACK", true),
            link_days: number("LINK_DAYS", 7),
            guest_users: get("GUEST_USERS")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect(),
            guest_hours: number("GUEST_HOURS", 24),
            fetch_urls: flag("FETCH_URLS", true),
            max_nzb: (number("MAX_NZB_MB", 64).clamp(1, 1024) as usize) << 20,
        }
    }

    /// The hours after which this user's downloads are removed, when it is a guest user.
    pub fn guest_hours_of(&self, username: &str) -> Option<u64> {
        let guest = self.guest_users.iter().any(|name| name == username);
        (guest && self.guest_hours > 0).then_some(self.guest_hours)
    }

    pub fn inter_dir(&self) -> PathBuf {
        self.data_dir.join("inter")
    }

    /// The folder a download is built in.
    pub fn job_dir(&self, id: i64) -> PathBuf {
        self.inter_dir().join(id.to_string())
    }

    pub fn nzb_path(&self, id: i64) -> PathBuf {
        self.data_dir.join("nzb").join(format!("{id}.nzb"))
    }

    /// The .torrent file of a torrent.
    pub fn torrent_path(&self, id: i64) -> PathBuf {
        self.data_dir.join("nzb").join(format!("{id}.torrent"))
    }

    /// The magnet link of a torrent that was added with one.
    pub fn magnet_path(&self, id: i64) -> PathBuf {
        self.data_dir.join("nzb").join(format!("{id}.magnet"))
    }

    pub fn torrents_dir(&self) -> PathBuf {
        self.data_dir.join("torrent")
    }

    /// The folder a torrent is fetched into and seeds from.
    pub fn torrent_dir(&self, id: i64) -> PathBuf {
        self.torrents_dir().join(id.to_string())
    }

    /// Where the downloads of a category end up.
    pub fn category_dir(&self, category: &str) -> PathBuf {
        if category.is_empty() {
            self.dest_dir.clone()
        } else {
            self.dest_dir.join(safe_name(category))
        }
    }

    pub fn create_dirs(&self) -> std::io::Result<()> {
        for dir in [
            &self.inter_dir(),
            &self.data_dir.join("nzb"),
            &self.dest_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// A name from an NZB, a yEnc header or a client, as one safe path component: no separators, no
/// control characters, not hidden, not `..`, at most 200 bytes.
pub fn safe_name(name: &str) -> String {
    let mut clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    clean = clean.trim().trim_start_matches('.').trim().to_string();
    while clean.len() > 200 {
        clean.pop();
    }
    if clean.is_empty() {
        "unnamed".into()
    } else {
        clean
    }
}

/// `wanted` inside `dir`, with a number added when something of that name is already there.
pub fn free_path(dir: &Path, wanted: &str) -> PathBuf {
    let mut path = dir.join(wanted);
    let mut n = 1;
    while path.exists() {
        n += 1;
        path = dir.join(format!("{wanted}.{n}"));
    }
    path
}
