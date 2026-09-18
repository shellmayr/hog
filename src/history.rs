//! Folder sizes from earlier runs, so hog can tell what keeps growing back.
//! Every scan appends one sample per folder row of 20 MB or more. The file sits
//! next to the tree cache under ~/Library/Caches/hog.

use crate::scan::Node;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 4] = b"HOGH";
const MIN_TRACKED: u64 = 20 * 1000 * 1000;
const MAX_SAMPLES: usize = 200;
const COALESCE_SECS: u64 = 300;
const FORGET_SECS: u64 = 180 * 86400;

#[derive(Clone, Copy)]
pub struct Sample {
    pub at: u64,
    pub size: u64,
}

/// How one folder moved over time.
#[derive(Clone, Copy, Default)]
pub struct Trend {
    /// Bytes gained since the run before this one. Negative when it shrank.
    pub since_last: i64,
    /// Times the folder shrank by a real amount and then grew most of it back.
    pub regrow_cycles: u32,
    /// Bytes it grew back over all those cycles.
    pub regrown: u64,
    pub first_at: u64,
    pub last_at: u64,
}

pub struct History {
    file: Option<PathBuf>,
    series: HashMap<PathBuf, Vec<Sample>>,
    /// Sizes at the end of the previous run, fixed before this run records.
    previous: HashMap<PathBuf, u64>,
    recorded: bool,
}

impl History {
    pub fn load(cache_file: Option<PathBuf>) -> History {
        let file = cache_file.map(|f| f.with_extension("history"));
        let mut h = History { file, series: HashMap::new(), previous: HashMap::new(), recorded: false };
        if let Some(data) = h.file.as_ref().and_then(|f| std::fs::read(f).ok()) {
            h.series = parse(&data).unwrap_or_default();
        }
        h.previous = h.series.iter().filter_map(|(p, s)| s.last().map(|l| (p.clone(), l.size))).collect();
        h
    }

    /// Append this run's sizes. Runs within a few minutes of each other replace the
    /// last sample instead of adding noise.
    pub fn record(&mut self, now: u64, nodes: &[Node]) {
        if self.recorded {
            return;
        }
        self.recorded = true;
        let mut stack = vec![0usize];
        let mut sizes: HashMap<&Path, u64> = HashMap::new();
        while let Some(id) = stack.pop() {
            let n = &nodes[id];
            if n.size() >= MIN_TRACKED || self.series.contains_key(&n.path) {
                sizes.insert(&n.path, n.size());
            }
            stack.extend(n.children.iter().copied());
        }
        for (path, size) in sizes {
            let s = self.series.entry(path.to_path_buf()).or_default();
            match s.last_mut() {
                Some(last) if now.saturating_sub(last.at) < COALESCE_SECS => last.size = size,
                _ => s.push(Sample { at: now, size }),
            }
            if s.len() > MAX_SAMPLES {
                s.drain(..s.len() - MAX_SAMPLES);
            }
        }
        self.series.retain(|_, s| s.last().is_some_and(|l| now.saturating_sub(l.at) < FORGET_SECS));
        let _ = self.save();
    }

    pub fn trend(&self, path: &Path, now_size: u64) -> Option<Trend> {
        let s = self.series.get(path)?;
        let mut t = Trend { first_at: s.first()?.at, last_at: s.last()?.at, ..Trend::default() };
        t.since_last = self.previous.get(path).map_or(0, |&p| now_size as i64 - p as i64);
        let mut st = Phase::Rising { peak: s[0].size };
        for x in &s[1..] {
            st = match st {
                Phase::Rising { peak } if x.size > peak => Phase::Rising { peak: x.size },
                Phase::Rising { peak } if cull(peak, x.size) => Phase::Culled { peak, low: x.size },
                Phase::Culled { peak, low } if x.size < low => Phase::Culled { peak, low: x.size },
                Phase::Culled { peak, low } if x.size - low >= (peak - low) / 2 => {
                    t.regrow_cycles += 1;
                    t.regrown += x.size - low;
                    Phase::Regrowing { high: x.size }
                }
                Phase::Regrowing { high } if x.size > high => {
                    t.regrown += x.size - high;
                    Phase::Regrowing { high: x.size }
                }
                Phase::Regrowing { high } if cull(high, x.size) => Phase::Culled { peak: high, low: x.size },
                same => same,
            };
        }
        Some(t)
    }

    /// Folders that grew back after a clean-up, biggest regrowth first, then the
    /// folders that grew most since the last run.
    pub fn growers(&self, size_of: impl Fn(&Path) -> Option<u64>) -> Vec<(PathBuf, u64, Trend)> {
        let mut rows: Vec<(PathBuf, u64, Trend)> = self
            .series
            .keys()
            .filter_map(|p| {
                let size = size_of(p)?;
                let t = self.trend(p, size)?;
                (t.regrow_cycles > 0 || t.since_last.unsigned_abs() >= MIN_TRACKED).then_some((p.clone(), size, t))
            })
            .collect();
        rows.sort_by(|a, b| (b.2.regrown, b.2.since_last).cmp(&(a.2.regrown, a.2.since_last)));
        rows
    }

    fn save(&self) -> io::Result<()> {
        let file = self.file.as_ref().ok_or(io::ErrorKind::NotFound)?;
        std::fs::create_dir_all(file.parent().unwrap())?;
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(self.series.len() as u64).to_le_bytes());
        for (path, s) in &self.series {
            let p = path.to_string_lossy();
            out.extend_from_slice(&(p.len() as u64).to_le_bytes());
            out.extend_from_slice(p.as_bytes());
            out.extend_from_slice(&(s.len() as u64).to_le_bytes());
            for x in s {
                out.extend_from_slice(&x.at.to_le_bytes());
                out.extend_from_slice(&x.size.to_le_bytes());
            }
        }
        let tmp = file.with_extension("history.tmp");
        std::fs::File::create(&tmp)?.write_all(&out)?;
        std::fs::rename(tmp, file)
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Rising { peak: u64 },
    Culled { peak: u64, low: u64 },
    Regrowing { high: u64 },
}

/// A drop counts as a clean-up when it is at least a fifth of the peak and 50 MB.
fn cull(peak: u64, now: u64) -> bool {
    let drop = peak - now;
    drop >= peak / 5 && drop >= 50 * 1000 * 1000
}

fn parse(data: &[u8]) -> Option<HashMap<PathBuf, Vec<Sample>>> {
    let mut r = Reader { data, pos: 0 };
    if r.bytes(4)? != MAGIC {
        return None;
    }
    let count = r.u64()? as usize;
    let mut series = HashMap::with_capacity(count);
    for _ in 0..count {
        let n = r.u64()? as usize;
        let path = PathBuf::from(std::str::from_utf8(r.bytes(n)?).ok()?);
        let m = r.u64()? as usize;
        let mut s = Vec::with_capacity(m);
        for _ in 0..m {
            s.push(Sample { at: r.u64()?, size: r.u64()? });
        }
        series.insert(path, s);
    }
    Some(series)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.data.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(s)
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn history(series: &[u64]) -> History {
        let mut h = History { file: None, series: HashMap::new(), previous: HashMap::new(), recorded: false };
        let samples = series.iter().enumerate().map(|(i, &size)| Sample { at: i as u64 * 86400, size }).collect();
        h.series.insert(PathBuf::from("/x"), samples);
        h.previous.insert(PathBuf::from("/x"), *series.last().unwrap());
        h
    }

    #[test]
    fn steady_growth_is_not_regrowth() {
        let t = history(&[1 * GB, 2 * GB, 3 * GB, 4 * GB]).trend(Path::new("/x"), 5 * GB).unwrap();
        assert_eq!(t.regrow_cycles, 0);
        assert_eq!(t.since_last, GB as i64);
    }

    #[test]
    fn cull_then_regrow_counts_once() {
        let t = history(&[4 * GB, 1 * GB, 2 * GB, 3 * GB, 4 * GB]).trend(Path::new("/x"), 4 * GB).unwrap();
        assert_eq!(t.regrow_cycles, 1);
        assert_eq!(t.regrown, 3 * GB);
    }

    #[test]
    fn two_cycles() {
        let t = history(&[4 * GB, 1 * GB, 4 * GB, 1 * GB, 4 * GB]).trend(Path::new("/x"), 4 * GB).unwrap();
        assert_eq!(t.regrow_cycles, 2);
    }

    #[test]
    fn small_wobble_is_ignored() {
        let t = history(&[4 * GB, 4 * GB - 10_000_000, 4 * GB]).trend(Path::new("/x"), 4 * GB).unwrap();
        assert_eq!(t.regrow_cycles, 0);
    }

    #[test]
    fn cull_without_regrowth_is_no_cycle() {
        let t = history(&[4 * GB, 1 * GB, 1 * GB + 100_000_000]).trend(Path::new("/x"), 1 * GB).unwrap();
        assert_eq!(t.regrow_cycles, 0);
    }
}
