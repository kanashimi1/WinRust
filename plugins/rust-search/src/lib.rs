//! The rust-search engine: a compact NTFS name index plus the latency-tuned query path.
//!
//! The search is [`search_fast`]: a 64-bit char-mask prefilter (one `AND` per name), incremental
//! narrowing over the previous results when a query only extends the last one, a partial Top-64
//! cut (`select_nth_unstable_by`) and cooperative cancellation via [`QUERY_GEN`]. Kept in a lib
//! target so the `search_latency` bench and the `rs`/`rs-launcher` binaries share exactly this code.
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};

/// Encodes the ASCII letters/digits and `.-_ ` of a byte string (plus one bit for any non-ASCII
/// byte) into a 64-bit mask: a query's mask must be a subset of a name's mask for any match to be
/// possible, which rejects 95%+ of 500k names in one `AND`.
#[inline]
pub fn compute_char_mask(bytes: &[u8]) -> u64 {
    let mut mask = 0u64;
    for &b in bytes {
        let bit = match b {
            b'a'..=b'z' => (b - b'a') as u32,
            b'A'..=b'Z' => (b - b'A') as u32,
            b'0'..=b'9' => 26 + (b - b'0') as u32,
            b'.' => 36,
            b'-' => 37,
            b'_' => 38,
            b' ' => 39,
            0x80..=0xFF => 40, // any non-ASCII (Cyrillic, CJK, ...): one shared bit
            _ => continue,
        };
        mask |= 1u64 << bit;
    }
    mask
}

/// Fast case-insensitive ASCII substring test without allocations.
#[inline]
fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let first = needle_lower[0];
    let n_len = needle_lower.len();
    if haystack.len() < n_len {
        return false;
    }
    let last_start = haystack.len() - n_len;
    for i in 0..=last_start {
        if haystack[i].to_ascii_lowercase() == first {
            let mut matched = true;
            for j in 1..n_len {
                if haystack[i + j].to_ascii_lowercase() != needle_lower[j] {
                    matched = false;
                    break;
                }
            }
            if matched {
                return true;
            }
        }
    }
    false
}

/// Non-ASCII (e.g. Cyrillic) terms only ever reach the mask survivors, so a `to_lowercase` per
/// candidate name is affordable and stays Unicode-correct where the ASCII fast path cannot be.
fn contains_utf8_ci(haystack: &str, needle_lc: &str) -> bool {
    haystack.to_lowercase().contains(needle_lc)
}

pub struct FastSearchResult {
    pub entry_idx: u32,
    pub score: u16,
}

/// Bumped before every query: an older in-flight scan sees a stale generation and bails out.
pub static QUERY_GEN: AtomicU64 = AtomicU64::new(0);

pub const TOP_K: usize = 64;
pub const SHOW: usize = 100;
/// Search with the char-mask prefilter, incremental narrowing over the previous results and
/// cooperative cancellation. `query_lower` is the first (already lowercase) term; every candidate
/// must contain the `rest_terms` too. Returns the top `top_k` hits by score plus the total hit
/// count, or `None` when a newer query bumped `generation` mid-scan.
#[allow(clippy::too_many_arguments)] // the reference wire format is flat on purpose
pub fn search_fast(
    char_masks: &[u64],
    ents: &[Ent],
    names: &[u8],
    query_lower: &[u8],
    prev_candidates: Option<&[u32]>,
    generation: &AtomicU64,
    my_gen: u64,
    top_k: usize,
    rest_terms: &[&[u8]],
) -> Option<(Vec<FastSearchResult>, usize)> {
    let q_mask = compute_char_mask(query_lower);
    let q_ascii = query_lower.is_ascii();
    let q_utf8_lc = String::from_utf8_lossy(query_lower).to_lowercase();
    let mut hits: Vec<FastSearchResult> = Vec::with_capacity(top_k * 2);

    // non-ASCII terms are lowered once, not per candidate
    let q_lc: String = q_utf8_lc.clone();
    let rest_lc: Vec<String> = rest_terms
        .iter()
        .map(|t| {
            if t.is_ascii() {
                String::from_utf8_lossy(t).into_owned()
            } else {
                String::from_utf8_lossy(t).to_lowercase()
            }
        })
        .collect();
    let matches_term = |name: &[u8], term: &[u8], lc: &str| {
        if term.is_ascii() {
            contains_ascii_ci(name, term)
        } else if name.is_ascii() {
            false // an all-ASCII name cannot contain a non-ASCII needle
        } else {
            std::str::from_utf8(name).is_ok_and(|n| contains_utf8_ci(n, lc))
        }
    };

    let check_entry = |idx: u32, e: &Ent, m: u64, hits: &mut Vec<FastSearchResult>| {
        // 1. one AND rejects 95%+ of the files without reading a byte of the arena
        if m & q_mask != q_mask {
            return;
        }
        if e.len == 0 {
            return; // deleted/renamed slot
        }
        let start = e.off as usize;
        let name = &names[start..start + e.len as usize];
        let matched = if q_ascii {
            contains_ascii_ci(name, query_lower)
        } else {
            matches_term(name, query_lower, &q_lc)
        };
        if !matched
            || !rest_terms
                .iter()
                .zip(&rest_lc)
                .all(|(t, lc)| matches_term(name, t, lc))
        {
            return;
        }
        let is_prefix = if q_ascii {
            name.len() >= query_lower.len()
                && name[..query_lower.len()].eq_ignore_ascii_case(query_lower)
        } else {
            std::str::from_utf8(name).is_ok_and(|n| n.to_lowercase().starts_with(&q_utf8_lc))
        };
        let score =
            (if is_prefix { 1000u16 } else { 100 }).saturating_sub(name.len().min(99) as u16);
        hits.push(FastSearchResult {
            entry_idx: idx,
            score,
        });
    };

    if let Some(prev) = prev_candidates {
        for (step, &idx) in prev.iter().enumerate() {
            if (step & 1023) == 0 && generation.load(Ordering::Relaxed) != my_gen {
                return None; // the user already typed the next key — drop the stale scan
            }
            let e = &ents[idx as usize];
            check_entry(idx, e, char_masks[idx as usize], &mut hits);
        }
    } else {
        // phase A: the mask prefilter runs over one dense array alone — no `Ent` bytes are touched
        // until a name has a chance to match, so a cold scan streams 4 MB, not 14 MB
        let mut cands: Vec<u32> = Vec::new();
        let mut base = 0u32;
        for chunk in char_masks.chunks(2048) {
            // one generation check per 2048-name chunk: the inner loop stays a tight scan
            if generation.load(Ordering::Relaxed) != my_gen {
                return None;
            }
            // a name can only match when its mask is a superset of the query's mask
            for (i, m) in chunk.iter().enumerate() {
                if *m & q_mask == q_mask {
                    cands.push(base + i as u32);
                }
            }
            base += chunk.len() as u32;
        }
        for idx in cands {
            check_entry(
                idx,
                &ents[idx as usize],
                char_masks[idx as usize],
                &mut hits,
            );
        }
    }

    // 2. a partial cut of just the first `top_k` instead of an O(N log N) sort of every hit
    let total = hits.len();
    if hits.len() > top_k {
        hits.select_nth_unstable_by(top_k, |a, b| b.score.cmp(&a.score));
        hits.truncate(top_k);
    }
    hits.sort_unstable_by_key(|h| std::cmp::Reverse(h.score));
    Some((hits, total))
}

pub const START_MENU: &str = "\\start menu\\programs\\";
pub const JUNK: [&str; 2] = ["\\winsxs\\", "\\windowsapps\\"];

/// The previous query's results: an extended query narrows over them instead of rescanning the
/// volume (every hit of a longer term is a hit of the shorter one, so nothing is lost).
#[derive(Default)]
pub struct QueryCache {
    pub prev_terms: Vec<String>,
    pub prev_hits: Vec<u32>,
}

impl QueryCache {
    fn candidates(&self, terms: &[String]) -> Option<&[u32]> {
        let extends = self.prev_terms.len() == terms.len()
            && terms[1..] == self.prev_terms[1..]
            && terms[0].starts_with(&self.prev_terms[0]);
        extends.then_some(self.prev_hits.as_slice())
    }
}

/// Ranked paths (Start-Menu apps, other .lnk, .exe, the rest; exact name, then prefix, then
/// substring; OS component stores last) and the total hit count. The name-score Top-64 cut happens
/// in [`search_fast`]; the path tiers only ever rank those survivors.
pub fn query(
    idx: &Index,
    drive: char,
    terms: &[String],
    cache: &mut QueryCache,
) -> (Vec<String>, usize) {
    let needle = terms[0].as_bytes();
    let rest: Vec<&[u8]> = terms[1..].iter().map(String::as_bytes).collect();
    let prev = cache.candidates(terms);
    // bump first, so an older in-flight scan sees a stale generation and stops
    let my_gen = QUERY_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let Some((hits, total)) = search_fast(
        &idx.masks, &idx.ents, &idx.arena, needle, prev, &QUERY_GEN, my_gen, TOP_K, &rest,
    ) else {
        return (Vec::new(), 0); // superseded mid-scan: the caller has moved on anyway
    };
    cache.prev_terms = terms.to_vec();
    cache.prev_hits = hits.iter().map(|h| h.entry_idx).collect();

    let mut paths: Vec<(u8, u8, u8, usize, String)> = hits
        .into_iter()
        .map(|h| {
            let p = full_path(idx, drive, h.entry_idx);
            let l = p.to_lowercase();
            let name = idx.name(&idx.ents[h.entry_idx as usize]).to_lowercase();
            let rank = if name == *terms[0] {
                0u8
            } else if name.starts_with(&terms[0]) {
                1
            } else {
                2
            };
            let tier = if l.ends_with(".lnk") {
                if l.contains(START_MENU) { 0 } else { 1 }
            } else if l.ends_with(".exe") {
                2
            } else {
                3
            };
            let junk = JUNK.iter().any(|j| l.contains(j)) as u8;
            (tier, rank, junk, p.len(), p)
        })
        .collect();
    paths.sort_unstable();
    (paths.into_iter().take(SHOW).map(|t| t.4).collect(), total)
}

/// The pipe reply: up to [`SHOW`] ranked paths, then a "... N more" line when there were more.
pub fn render(idx: &Index, drive: char, terms: &[String], cache: &mut QueryCache) -> String {
    let (paths, total) = query(idx, drive, terms, cache);
    let mut out = paths.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    if total > SHOW {
        out += &format!("... {} more\n", total - SHOW);
    }
    out
}

#[derive(Clone, Copy, Default)]
#[repr(C, packed(2))] // 10 bytes, not 12: ~3 MB less per 1.6 M slots (the snapshot file keeps its 12-byte slots)
pub struct Ent {
    pub parent: u32, // parent's record number
    pub off: u32,    // name offset in the arena
    pub len: u16,    // name length in bytes; 0 = slot unused
}

const _: () = assert!(size_of::<Ent>() == 10);

#[derive(Default)]
pub struct Index {
    pub ents: Vec<Ent>,
    pub masks: Vec<u64>,
    pub arena: Vec<u8>,
    live: usize,
    garbage: usize, // arena bytes owned by deleted/renamed entries
}

const MAGIC: &[u8; 8] = b"RSIDX001";
const REC_MASK: u64 = (1 << 48) - 1;
const MAX_REC: usize = 1 << 28; // ignore absurd record numbers rather than allocating for them

impl Index {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    /// Freeze the snapshot after the initial MFT walk: the vectors give back their spare
    /// capacity and the index refuses further growth, so RAM matches the live entries.
    pub fn seal(&mut self) {
        self.ents.shrink_to_fit();
        self.arena.shrink_to_fit();
    }

    pub fn insert(&mut self, frn: u64, parent: u64, name: &str) {
        let rec = (frn & REC_MASK) as usize;
        if rec >= MAX_REC || name.len() > u16::MAX as usize {
            return;
        }
        if rec >= self.ents.len() {
            // grow in fixed chunks: after shrink() a doubling Vec would double the whole index
            if rec >= self.ents.capacity() {
                self.ents
                    .reserve_exact(rec + 1 - self.ents.len() + (1 << 16));
            }
            self.ents.resize(rec + 1, Ent::default());
            self.masks.resize(rec + 1, 0);
        }
        let old = self.ents[rec].len as usize;
        if old > 0 {
            self.garbage += old;
        } else {
            self.live += 1;
        }
        if self.arena.capacity() - self.arena.len() < name.len() {
            self.arena.reserve_exact(1 << 20);
        }
        let off = self.arena.len() as u32;
        self.arena.extend_from_slice(name.as_bytes());
        self.ents[rec] = Ent {
            parent: (parent & REC_MASK) as u32,
            off,
            len: name.len() as u16,
        };
        self.masks[rec] = compute_char_mask(name.as_bytes());
        // a dead name is kept until it is an eighth of the arena (was a third: ~4 MB held for nothing on a busy disk)
        if self.garbage > (2 << 20) && self.garbage * 8 > self.arena.len() {
            self.compact();
        }
    }

    pub fn remove(&mut self, frn: u64) {
        if let Some(e) = self.ents.get_mut((frn & REC_MASK) as usize)
            && e.len > 0
        {
            self.garbage += e.len as usize;
            e.len = 0;
            self.live -= 1;
        }
    }

    pub fn name(&self, e: &Ent) -> &str {
        // SAFETY: the arena only ever receives bytes of a &str, and (off, len) always span one whole name.
        unsafe {
            std::str::from_utf8_unchecked(
                &self.arena[e.off as usize..e.off as usize + e.len as usize],
            )
        }
    }

    /// (parent record, name) of a live record.
    pub fn get(&self, rec: u32) -> Option<(u32, &str)> {
        self.ents
            .get(rec as usize)
            .filter(|e| e.len > 0)
            .map(|e| (e.parent, self.name(e)))
    }

    fn compact(&mut self) {
        let mut arena = Vec::with_capacity(self.arena.len() - self.garbage);
        for e in self.ents.iter_mut().filter(|e| e.len > 0) {
            let s = e.off as usize;
            let off = arena.len() as u32;
            arena.extend_from_slice(&self.arena[s..s + e.len as usize]);
            e.off = off;
        }
        self.arena = arena;
        self.garbage = 0;
    }

    /// Snapshot file: header, then the slots, then the name arena. `jid`/`usn` = the journal position the
    /// snapshot is consistent with, so a later run can replay only what changed since.
    pub fn write_to(&self, w: &mut impl Write, jid: u64, usn: i64) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [
            jid,
            usn as u64,
            self.ents.len() as u64,
            self.arena.len() as u64,
            self.live as u64,
        ] {
            w.write_all(&v.to_le_bytes())?;
        }
        for e in &self.ents {
            w.write_all(&e.parent.to_le_bytes())?;
            w.write_all(&e.off.to_le_bytes())?;
            w.write_all(&e.len.to_le_bytes())?;
            w.write_all(&[0, 0])?;
        }
        w.write_all(&self.arena)
    }

    /// Inverse of write_to. None for anything that is not a fully consistent snapshot: the arena is read
    /// back through `from_utf8_unchecked`, so every live name is re-validated here.
    pub fn read_from(b: &[u8]) -> Option<(Index, u64, i64)> {
        const HEADER: usize = 8 + 5 * 8;
        if b.len() < HEADER || &b[..8] != MAGIC {
            return None;
        }
        let num = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap());
        let (jid, usn, n_ents, arena_len, live) = (
            num(0),
            num(1) as i64,
            num(2) as usize,
            num(3) as usize,
            num(4) as usize,
        );
        if n_ents > MAX_REC || b.len() != HEADER + n_ents * 12 + arena_len {
            return None;
        }
        let arena = b[HEADER + n_ents * 12..].to_vec();
        let (mut ents, mut seen, mut used) = (Vec::with_capacity(n_ents), 0usize, 0usize);
        let body = &b[HEADER..];
        for c in body.as_chunks::<12>().0.iter().take(n_ents) {
            let e = Ent {
                parent: u32::from_le_bytes(c[0..4].try_into().unwrap()),
                off: u32::from_le_bytes(c[4..8].try_into().unwrap()),
                len: u16::from_le_bytes(c[8..10].try_into().unwrap()),
            };
            if e.len > 0 {
                let name = arena.get(e.off as usize..e.off as usize + e.len as usize)?;
                std::str::from_utf8(name).ok()?;
                seen += 1;
                used += e.len as usize;
            }
            ents.push(e);
        }
        (seen == live).then(|| {
            let masks = ents
                .iter()
                .map(|e| {
                    if e.len > 0 {
                        compute_char_mask(&arena[e.off as usize..e.off as usize + e.len as usize])
                    } else {
                        0
                    }
                })
                .collect();
            (
                Index {
                    ents,
                    masks,
                    arena,
                    live,
                    garbage: arena_len.saturating_sub(used),
                },
                jid,
                usn,
            )
        })
    }

    /// Drop the slack left by growth; call once after the initial scan.
    pub fn shrink(&mut self) {
        self.compact();
        self.ents.shrink_to_fit();
        self.arena.shrink_to_fit();
    }
}

pub fn full_path(idx: &Index, drive: char, mut rec: u32) -> String {
    let mut parts = Vec::new();
    // depth cap guards against cycles in a corrupt index
    while let Some((parent, name)) = idx.get(rec) {
        parts.push(name);
        rec = parent;
        if parts.len() > 256 {
            break;
        }
    }
    parts.reverse();
    format!("{drive}:\\{}", parts.join("\\"))
}

/// Case-insensitive `name.contains(t)` for an already-lowercase `t`. Names are scanned millions of times
/// per query, so the ASCII case (nearly all names) must not allocate.
pub fn contains_ci(name: &str, t: &str) -> bool {
    if name.is_ascii() && t.is_ascii() {
        let (h, n) = (name.as_bytes(), t.as_bytes());
        if n.is_empty() {
            return true;
        }
        if n.len() > h.len() {
            return false;
        }
        // hand-rolled: the first-byte test rejects almost every position without a call
        'at: for i in 0..=h.len() - n.len() {
            if h[i].to_ascii_lowercase() != n[0] {
                continue;
            }
            for j in 1..n.len() {
                if h[i + j].to_ascii_lowercase() != n[j] {
                    continue 'at;
                }
            }
            return true;
        }
        false
    } else {
        name.to_lowercase().contains(t)
    }
}

pub fn split_terms(s: &str) -> Vec<String> {
    s.split_whitespace().map(|t| t.to_lowercase()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Instant;

    /// `query` bumps the process-global [`QUERY_GEN`]; parallel tests would cancel each other's
    /// scans, so every test that runs a query takes this lock first.
    static QUERY_LOCK: Mutex<()> = Mutex::new(());

    fn sample() -> Index {
        let mut idx = Index::new();
        idx.insert(5, 0, "Users"); // parent 0 is not in the index = volume root
        idx.insert(6, 5, "Docs");
        idx.insert(7, 6, "Report Final.TXT");
        idx.insert(8, 6, "report");
        idx.insert(10, 0, "WinSxS");
        idx.insert(11, 10, "hosts");
        idx.insert(12, 6, "hosts"); // longer path than the WinSxS one, but must still win
        idx
    }

    #[test]
    fn frn_sequence_bits_are_ignored_and_delete_rename_work() {
        let _q = QUERY_LOCK.lock().unwrap();
        let mut idx = sample();
        idx.insert((3 << 48) | 13, (9 << 48) | 6, "new.txt"); // real FRNs carry a sequence number up top
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\new.txt");
        idx.insert(13, 6, "renamed.txt");
        idx.remove((3 << 48) | 7);
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\renamed.txt");
        assert_eq!(
            query(&idx, 'C', &["report".into()], &mut QueryCache::default()).1,
            1
        ); // "Report Final.TXT" is gone
        assert_eq!(idx.len(), 7);
    }

    fn snapshot(idx: &Index) -> Vec<u8> {
        let mut b = Vec::new();
        idx.write_to(&mut b, 42, 1000).unwrap();
        b
    }

    #[test]
    fn snapshot_roundtrips_including_garbage_and_deletes() {
        let _q = QUERY_LOCK.lock().unwrap();
        let mut idx = sample();
        idx.insert(13, 6, "old name");
        idx.insert(13, 6, "new name"); // leaves garbage in the arena
        idx.remove(7);
        let (back, jid, usn) = Index::read_from(&snapshot(&idx)).unwrap();
        assert_eq!(
            (jid, usn, back.len(), back.garbage),
            (42, 1000, idx.len(), idx.garbage)
        );
        assert_eq!(full_path(&back, 'C', 13), "C:\\Users\\Docs\\new name");
        assert_eq!(
            query(&back, 'C', &["report".into()], &mut QueryCache::default()).1,
            1
        ); // record 7 stays deleted
    }

    #[test]
    fn corrupt_snapshots_are_rejected_not_trusted() {
        let good = snapshot(&sample());
        assert!(Index::read_from(&good).is_some());
        assert!(
            Index::read_from(&good[..good.len() - 1]).is_none(),
            "truncated"
        );
        assert!(
            Index::read_from(&[good.clone(), vec![0]].concat()).is_none(),
            "trailing bytes"
        );
        let mut bad_magic = good.clone();
        bad_magic[0] ^= 0xff;
        assert!(Index::read_from(&bad_magic).is_none(), "magic");
        let mut bad_utf8 = good.clone();
        *bad_utf8.last_mut().unwrap() = 0xff; // last byte of the arena: not valid UTF-8 (read back unchecked otherwise)
        assert!(Index::read_from(&bad_utf8).is_none(), "utf-8");
        let mut bad_count = good.clone();
        bad_count[8 + 4 * 8] ^= 1; // the `live` counter no longer matches the slots
        assert!(Index::read_from(&bad_count).is_none(), "live count");
        assert!(Index::read_from(&[]).is_none());
    }

    #[test]
    fn start_menu_shortcuts_come_first() {
        let _q = QUERY_LOCK.lock().unwrap();
        let mut idx = sample();
        idx.insert(30, 0, "ProgramData");
        idx.insert(31, 30, "Start Menu");
        idx.insert(32, 31, "Programs");
        idx.insert(33, 32, "My Editor.lnk");
        idx.insert(34, 6, "editor"); // exact name match, but not an app shortcut
        idx.insert(35, 6, "My Editor.lnk"); // .lnk outside the Start Menu (e.g. Recent): second tier, after the apps
        let (p, _) = query(&idx, 'C', &["editor".into()], &mut QueryCache::default());
        assert_eq!(p[0], "C:\\ProgramData\\Start Menu\\Programs\\My Editor.lnk");
        assert!(
            p[1].ends_with("My Editor.lnk") && !p[1].contains("Start Menu"),
            "other shortcuts come right after the apps"
        );
        assert_eq!(p[2], "C:\\Users\\Docs\\editor");
    }

    #[test]
    fn contains_ci_handles_ascii_and_unicode() {
        assert!(contains_ci("Report Final.TXT", "final"));
        assert!(!contains_ci("abc", "abcd"));
        assert!(contains_ci("ÄPFEL.txt", "äpfel")); // non-ASCII falls back to to_lowercase
        assert!(contains_ci("anything", ""));
    }

    // cargo test --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_query_over_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let t = std::time::Instant::now();
        let (_, total) = query(&idx, 'C', &["name_77".into()], &mut QueryCache::default());
        eprintln!(
            "query over {} names: {:?}, {total} hits",
            idx.len(),
            t.elapsed()
        );
    }

    #[test]
    #[ignore]
    fn bench_snapshot_of_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let (t, b) = (Instant::now(), snapshot(&idx));
        let w = t.elapsed();
        let t = Instant::now();
        assert!(Index::read_from(&b).is_some());
        eprintln!(
            "snapshot {} MB: write {w:?}, load+validate {:?}",
            b.len() >> 20,
            t.elapsed()
        );
    }

    #[test]
    fn compaction_keeps_live_names() {
        let mut idx = sample();
        let big = "x".repeat(1000);
        for _ in 0..9000 {
            idx.insert(20, 6, &big); // each rewrite orphans 1000 bytes -> triggers compact() past 8 MB
        }
        assert!(
            idx.arena.len() < 4 << 20,
            "arena was not compacted: {}",
            idx.arena.len()
        );
        assert_eq!(idx.get(20).unwrap().1, big);
        assert_eq!(full_path(&idx, 'C', 12), "C:\\Users\\Docs\\hosts");
    }

    #[test]
    fn os_component_stores_rank_last_within_a_tie() {
        let _q = QUERY_LOCK.lock().unwrap();
        let (p, total) = query(
            &sample(),
            'C',
            &["hosts".into()],
            &mut QueryCache::default(),
        );
        assert_eq!(total, 2);
        assert_eq!(p, vec!["C:\\Users\\Docs\\hosts", "C:\\WinSxS\\hosts"]);
    }

    #[test]
    fn exe_files_rank_first() {
        let _q = QUERY_LOCK.lock().unwrap();
        let mut idx = sample();
        idx.insert(20, 6, "tool.txt");
        idx.insert(21, 0, "tooling.exe"); // longer name and path than tool.txt, must still be first
        let (p, _) = query(&idx, 'C', &["tool".into()], &mut QueryCache::default());
        assert_eq!(p[0], "C:\\tooling.exe");
    }

    #[test]
    fn resolves_paths() {
        assert_eq!(
            full_path(&sample(), 'C', 7),
            "C:\\Users\\Docs\\Report Final.TXT"
        );
    }

    #[test]
    fn ranks_exact_then_prefix_and_requires_all_terms() {
        let _q = QUERY_LOCK.lock().unwrap();
        let idx = sample();
        let (p, total) = query(&idx, 'C', &["report".into()], &mut QueryCache::default());
        assert_eq!(total, 2);
        assert_eq!(p[0], "C:\\Users\\Docs\\report");
        assert_eq!(p[1], "C:\\Users\\Docs\\Report Final.TXT");
        assert_eq!(
            query(
                &idx,
                'C',
                &["report".into(), "txt".into()],
                &mut QueryCache::default()
            )
            .1,
            1
        );
        assert_eq!(
            query(&idx, 'C', &["nope".into()], &mut QueryCache::default()).1,
            0
        );
    }
}

/// Shared drive-discovery and pipe-client helpers (`rs` service and `rs-launcher`).
pub mod common;

/// The `rs` NTFT index service; `winrust.exe rs` runs it via [`run`].
pub mod service;

pub use service::run;
