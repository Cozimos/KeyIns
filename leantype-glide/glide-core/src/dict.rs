//! The `.lgd` swipe dictionary: a contiguous, read-only trie that is memory-mapped, never copied or rebuilt at runtime.
//!
//! Layout (little-endian), identical to `tools/dict/lgd.py`:
//!
//! ```text
//! header  32 B  magic "LTGLD001", flags u32, n_nodes u32, n_bigrams u32, n_words u32, strings_len u32, reserved u32
//! nodes   20 B  cp u32, first_child u32, word_ref u32, child_count u16, prob u8, max_prob u8, max_depth u8, flags u8, pad[2]
//! bigrams  8 B  prev_node u32, next_node u32 (sorted by prev; best follower first)
//! strings       len u8 + UTF-8 display form, per word
//! ```
//!
//! Node 0 is the root. The children of a node are contiguous, sorted by code point, and always stored after their parent
//! (breadth-first), so a walk only ever moves forward through the file.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"LTGLD001";
pub const HEADER: usize = 32;
pub const NODE: usize = 20;
pub const BIGRAM: usize = 8;
pub const NONE: u32 = u32::MAX;
pub const MAX_KEY_CHARS: usize = 48;
const KEEP_NEXT: usize = 12;

enum Storage {
    Owned(Vec<u8>),
    Mapped(memmap2::Mmap),
}

impl Storage {
    fn bytes(&self) -> &[u8] {
        match self {
            Storage::Owned(v) => &v[..],
            Storage::Mapped(m) => &m[..],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub cp: u32,
    pub first: u32,
    pub word_ref: u32,
    pub count: u16,
    pub prob: u8,
    pub max_prob: u8,
    pub max_depth: u8,
    pub terminal: bool,
}

pub struct Dict {
    st: Storage,
    n_nodes: u32,
    n_bigrams: u32,
    n_words: u32,
    strings_len: u32,
    nodes_off: usize,
    bigrams_off: usize,
    strings_off: usize,
}

#[inline]
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[inline]
fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

/// The letter a character counts as in the dictionary: lower case, curly apostrophes straightened.
pub fn norm_char(c: char) -> char {
    match c {
        '\u{2019}' | '\u{02bc}' | '\u{2018}' => '\'',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// The dictionary key of a word (what the trie stores), or `None` when the word cannot be swiped (digits, symbols, one letter).
pub fn norm_key(word: &str) -> Option<String> {
    let w = word.trim();
    if w.is_empty() || w.len() > 200 {
        return None;
    }
    let mut key = String::with_capacity(w.len());
    let mut letters = 0;
    let mut chars = 0;
    for c in w.chars() {
        let n = norm_char(c);
        if n.is_alphabetic() {
            letters += 1;
        } else if n != '\'' && n != '-' {
            return None;
        }
        key.push(n);
        chars += 1;
    }
    if letters < 2 || chars > MAX_KEY_CHARS {
        return None;
    }
    Some(key)
}

impl Dict {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Dict, String> {
        Dict::parse(Storage::Owned(bytes), true)
    }

    /// Maps the file read-only and checks only header and size, which is instant. Use for files that were checked once with
    /// [`Dict::open_validated`] (import, compile, first run of a bundled file). Never modify the file in place; rename over it.
    pub fn open(path: &Path) -> Result<Dict, String> {
        Dict::map(path, false)
    }

    /// Like [`Dict::open`] but walks every node and bigram: use once per new file.
    pub fn open_validated(path: &Path) -> Result<Dict, String> {
        Dict::map(path, true)
    }

    fn map(path: &Path, validate: bool) -> Result<Dict, String> {
        let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // SAFETY: dictionary files are written to a temporary name and renamed over the old one, never changed in place.
        let m = unsafe { memmap2::Mmap::map(&f) }.map_err(|e| format!("{}: {e}", path.display()))?;
        Dict::parse(Storage::Mapped(m), validate)
    }

    fn parse(st: Storage, validate: bool) -> Result<Dict, String> {
        let (n_nodes, n_bigrams, n_words, strings_len) = {
            let b = st.bytes();
            if b.len() < HEADER || &b[..8] != MAGIC {
                return Err("not a LeanType swipe dictionary".to_string());
            }
            (u32_at(b, 12), u32_at(b, 16), u32_at(b, 20), u32_at(b, 24))
        };
        let expected = HEADER as u64 + n_nodes as u64 * NODE as u64 + n_bigrams as u64 * BIGRAM as u64 + strings_len as u64;
        if expected != st.bytes().len() as u64 || n_nodes < 1 {
            return Err("swipe dictionary has the wrong size".to_string());
        }
        let nodes_off = HEADER;
        let bigrams_off = nodes_off + n_nodes as usize * NODE;
        let strings_off = bigrams_off + n_bigrams as usize * BIGRAM;
        let d = Dict { st, n_nodes, n_bigrams, n_words, strings_len, nodes_off, bigrams_off, strings_off };
        if d.n_nodes < 1 || d.node(0).cp != 0 {
            return Err("swipe dictionary has no root".to_string());
        }
        if validate {
            d.validate()?;
        }
        Ok(d)
    }

    /// Every id and range is checked once here, so the decoder can index without fear of a damaged file.
    fn validate(&self) -> Result<(), String> {
        let b = self.st.bytes();
        for i in 0..self.n_nodes {
            let n = self.node(i);
            if n.count > 0 && (n.first <= i || n.first as u64 + n.count as u64 > self.n_nodes as u64) {
                return Err(format!("bad child range at node {i}"));
            }
            if n.terminal {
                let r = n.word_ref as u64;
                if r >= self.strings_len as u64 || r + 1 + b[self.strings_off + n.word_ref as usize] as u64 > self.strings_len as u64 {
                    return Err(format!("bad word reference at node {i}"));
                }
            }
        }
        for j in 0..self.n_bigrams {
            let (p, n) = self.bigram(j);
            if p >= self.n_nodes || n >= self.n_nodes {
                return Err("bad bigram".to_string());
            }
        }
        Ok(())
    }

    pub fn node_count(&self) -> u32 {
        self.n_nodes
    }

    pub fn word_count(&self) -> u32 {
        self.n_words
    }

    pub fn bigram_count(&self) -> u32 {
        self.n_bigrams
    }

    pub fn byte_len(&self) -> usize {
        self.st.bytes().len()
    }

    #[inline]
    pub fn node(&self, i: u32) -> Node {
        let b = self.st.bytes();
        let o = self.nodes_off + i as usize * NODE;
        Node {
            cp: u32_at(b, o),
            first: u32_at(b, o + 4),
            word_ref: u32_at(b, o + 8),
            count: u16_at(b, o + 12),
            prob: b[o + 14],
            max_prob: b[o + 15],
            max_depth: b[o + 16],
            terminal: b[o + 17] & 1 != 0,
        }
    }

    #[inline]
    fn bigram(&self, j: u32) -> (u32, u32) {
        let b = self.st.bytes();
        let o = self.bigrams_off + j as usize * BIGRAM;
        (u32_at(b, o), u32_at(b, o + 4))
    }

    /// The display form (original capitals, accents) of a terminal node.
    pub fn word(&self, n: &Node) -> &str {
        if !n.terminal {
            return "";
        }
        let b = self.st.bytes();
        let o = self.strings_off + n.word_ref as usize;
        let len = b[o] as usize;
        std::str::from_utf8(&b[o + 1..o + 1 + len]).unwrap_or("")
    }

    pub fn word_of(&self, id: u32) -> &str {
        let n = self.node(id);
        self.word(&n)
    }

    /// The terminal node of `key` (already normalised, see [`norm_key`]).
    pub fn find(&self, key: &str) -> Option<u32> {
        let cur = self.descend(key)?;
        if self.node(cur).terminal { Some(cur) } else { None }
    }

    /// The node reached by `key`, a word or only the start of one.
    pub fn descend(&self, key: &str) -> Option<u32> {
        let mut cur = 0u32;
        for ch in key.chars() {
            let n = self.node(cur);
            let (mut lo, mut hi) = (0u32, n.count as u32);
            let want = ch as u32;
            let mut found = None;
            while lo < hi {
                let mid = (lo + hi) / 2;
                let v = self.node(n.first + mid).cp;
                if v == want {
                    found = Some(n.first + mid);
                    break;
                }
                if v < want {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            cur = found?;
        }
        Some(cur)
    }

    /// The followers of `prev` in the word list, best first.
    pub fn followers(&self, prev: u32) -> Vec<u32> {
        let (mut lo, mut hi) = (0u32, self.n_bigrams);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.bigram(mid).0 < prev {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut out = Vec::new();
        let mut j = lo;
        while j < self.n_bigrams {
            let (p, n) = self.bigram(j);
            if p != prev {
                break;
            }
            out.push(n);
            j += 1;
        }
        out
    }

    /// Looks a word up as typed (any capitals).
    pub fn find_word(&self, word: &str) -> Option<u32> {
        self.find(&norm_key(word)?)
    }

    /// How highly the word list ranks `next` as a follower of `prev` (0 = most likely), if it lists it at all.
    pub fn follower_rank(&self, prev: u32, next: u32) -> Option<usize> {
        let (mut lo, mut hi) = (0u32, self.n_bigrams);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.bigram(mid).0 < prev {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut rank = 0;
        let mut j = lo;
        while j < self.n_bigrams {
            let (p, n) = self.bigram(j);
            if p != prev {
                break;
            }
            if n == next {
                return Some(rank);
            }
            rank += 1;
            j += 1;
        }
        None
    }

    /// Every stored pair as `(previous, next, score)`, score falling with the follower's rank (for merging into a new build).
    pub fn bigram_list(&self) -> Vec<(String, String, u32)> {
        let mut out = Vec::with_capacity(self.n_bigrams as usize);
        let (mut cur, mut rank) = (NONE, 0u32);
        for j in 0..self.n_bigrams {
            let (p, n) = self.bigram(j);
            if p != cur {
                cur = p;
                rank = 0;
            }
            out.push((self.word_of(p).to_string(), self.word_of(n).to_string(), 100_000 - rank));
            rank += 1;
        }
        out
    }

    /// Every word with its probability, in trie order (for tools and tests; not used while swiping).
    pub fn words(&self) -> Vec<(String, u8)> {
        let mut out = Vec::with_capacity(self.n_words as usize);
        for i in 0..self.n_nodes {
            let n = self.node(i);
            if n.terminal {
                out.push((self.word(&n).to_string(), n.prob));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// building

struct T {
    cp: u32,
    first: u32,
    last: u32,
    next: u32,
    parent: u32,
    word_ref: u32,
    prob: u8,
    max_prob: u8,
    depth: u8,
    term: bool,
}

pub struct Builder {
    words: HashMap<String, (u8, String)>,
    bigrams: Vec<(String, String, u32)>,
}

#[derive(Debug, Clone, Copy)]
pub struct Stats {
    pub words: u32,
    pub nodes: u32,
    pub bigrams: u32,
    pub bytes: usize,
}

impl Default for Builder {
    fn default() -> Self {
        Builder::new()
    }
}

impl Builder {
    pub fn new() -> Builder {
        Builder { words: HashMap::new(), bigrams: Vec::new() }
    }

    /// Adds a word with a probability 1..=255. Words that cannot be swiped are skipped; false says so.
    pub fn add_word(&mut self, word: &str, prob: u8) -> bool {
        if prob == 0 {
            return false;
        }
        let Some(key) = norm_key(word) else { return false };
        let disp = word.trim();
        match self.words.get_mut(&key) {
            Some(e) => {
                if prob > e.0 || (prob == e.0 && disp == key && e.1 != key) {
                    *e = (prob, disp.to_string());
                }
            }
            None => {
                self.words.insert(key, (prob, disp.to_string()));
            }
        }
        true
    }

    /// Sets a word's probability whatever it was before (unlike [`Builder::add_word`], which keeps the higher one).
    pub fn set_word(&mut self, word: &str, prob: u8) -> bool {
        let Some(key) = norm_key(word) else { return false };
        if prob == 0 {
            self.words.remove(&key);
            return true;
        }
        self.words.insert(key, (prob, word.trim().to_string()));
        true
    }

    /// `score`: higher means a likelier follower.
    pub fn add_bigram(&mut self, prev: &str, next: &str, score: u32) {
        self.bigrams.push((prev.to_string(), next.to_string(), score));
    }

    pub fn word_count(&self) -> usize {
        self.words.len()
    }

    pub fn build(self) -> Result<Vec<u8>, String> {
        let mut entries: Vec<(String, u8, String)> = self.words.into_iter().map(|(k, (p, d))| (k, p, d)).collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut arena: Vec<T> = Vec::with_capacity(entries.len() * 2 + 1);
        arena.push(T { cp: 0, first: NONE, last: NONE, next: NONE, parent: NONE, word_ref: NONE, prob: 0, max_prob: 0, depth: 0, term: false });
        let mut strings: Vec<u8> = Vec::new();
        let mut path: Vec<u32> = vec![0];
        let mut prev: Vec<char> = Vec::new();
        for (key, prob, disp) in &entries {
            let chars: Vec<char> = key.chars().collect();
            let mut l = 0;
            while l < chars.len() && l < prev.len() && chars[l] == prev[l] {
                l += 1;
            }
            path.truncate(l + 1);
            for &c in &chars[l..] {
                let parent = *path.last().unwrap();
                let id = arena.len() as u32;
                arena.push(T { cp: c as u32, first: NONE, last: NONE, next: NONE, parent, word_ref: NONE, prob: 0, max_prob: 0, depth: 0, term: false });
                let pl = arena[parent as usize].last;
                if pl == NONE {
                    arena[parent as usize].first = id;
                } else {
                    arena[pl as usize].next = id;
                }
                arena[parent as usize].last = id;
                path.push(id);
            }
            let t = *path.last().unwrap() as usize;
            arena[t].term = true;
            arena[t].prob = *prob;
            arena[t].word_ref = strings.len() as u32;
            let d = disp.as_bytes();
            if d.len() > 255 {
                return Err("word too long".to_string());
            }
            strings.push(d.len() as u8);
            strings.extend_from_slice(d);
            prev = chars;
        }
        let n = arena.len();
        for i in (1..n).rev() {
            let mp = if arena[i].term { arena[i].prob.max(arena[i].max_prob) } else { arena[i].max_prob };
            arena[i].max_prob = mp;
            let (p, d) = (arena[i].parent as usize, arena[i].depth);
            if mp > arena[p].max_prob {
                arena[p].max_prob = mp;
            }
            let nd = d.saturating_add(1);
            if nd > arena[p].depth {
                arena[p].depth = nd;
            }
        }
        // breadth-first layout: the children of every node end up contiguous
        let mut order: Vec<u32> = Vec::with_capacity(n);
        order.push(0);
        let mut nodes: Vec<u8> = vec![0u8; n * NODE];
        let mut head = 0usize;
        while head < order.len() {
            let a = order[head] as usize;
            let first = order.len() as u32;
            let mut count: u32 = 0;
            let mut c = arena[a].first;
            while c != NONE {
                order.push(c);
                count += 1;
                c = arena[c as usize].next;
            }
            if count > 0xFFFF {
                return Err("too many children".to_string());
            }
            let o = head * NODE;
            let t = &arena[a];
            nodes[o..o + 4].copy_from_slice(&t.cp.to_le_bytes());
            nodes[o + 4..o + 8].copy_from_slice(&(if count > 0 { first } else { 0 }).to_le_bytes());
            nodes[o + 8..o + 12].copy_from_slice(&(if t.term { t.word_ref } else { NONE }).to_le_bytes());
            nodes[o + 12..o + 14].copy_from_slice(&(count as u16).to_le_bytes());
            nodes[o + 14] = if t.term { t.prob } else { 0 };
            nodes[o + 15] = t.max_prob;
            nodes[o + 16] = t.depth;
            nodes[o + 17] = if t.term { 1 } else { 0 };
            head += 1;
        }
        let n_words = entries.len() as u32;
        drop(arena);
        // bigrams need the finished trie to find their words
        let bare = assemble(&nodes, &[], &strings, n_words);
        let dict = Dict::from_bytes(bare)?;
        let mut best: HashMap<(u32, u32), u32> = HashMap::new();
        for (p, nx, score) in &self.bigrams {
            let (Some(pk), Some(nk)) = (norm_key(p), norm_key(nx)) else { continue };
            let (Some(pi), Some(ni)) = (dict.find(&pk), dict.find(&nk)) else { continue };
            if pi == ni {
                continue;
            }
            let e = best.entry((pi, ni)).or_insert(0);
            if *score + 1 > *e {
                *e = *score + 1;
            }
        }
        let mut rows: Vec<(u32, u32, u32)> = best.into_iter().map(|((p, nx), s)| (p, s, nx)).collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        let mut bg: Vec<u8> = Vec::new();
        let (mut cur, mut cnt) = (NONE, 0usize);
        for (p, _s, nx) in rows {
            if p != cur {
                cur = p;
                cnt = 0;
            }
            if cnt < KEEP_NEXT {
                bg.extend_from_slice(&p.to_le_bytes());
                bg.extend_from_slice(&nx.to_le_bytes());
                cnt += 1;
            }
        }
        Ok(assemble(&nodes, &bg, &strings, n_words))
    }
}

fn assemble(nodes: &[u8], bigrams: &[u8], strings: &[u8], n_words: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + nodes.len() + bigrams.len() + strings.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((nodes.len() / NODE) as u32).to_le_bytes());
    out.extend_from_slice(&((bigrams.len() / BIGRAM) as u32).to_le_bytes());
    out.extend_from_slice(&n_words.to_le_bytes());
    out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(nodes);
    out.extend_from_slice(bigrams);
    out.extend_from_slice(strings);
    out
}

/// Probabilities from a list: kept as they are when all are 0..=255, otherwise raw counts are scaled logarithmically.
fn scale_probs(raw: Vec<(String, f64)>) -> Vec<(String, u8)> {
    let max = raw.iter().fold(0.0f64, |m, (_, v)| m.max(*v));
    if max <= 255.0 {
        return raw.into_iter().map(|(w, v)| (w, v.round().clamp(0.0, 255.0) as u8)).collect();
    }
    let top = (1.0 + max).ln();
    raw.into_iter().map(|(w, v)| (w, (255.0 * (1.0 + v.max(0.0)).ln() / top).round().clamp(1.0, 255.0) as u8)).collect()
}

/// Compiles `word TAB frequency` (and optionally `previous TAB next TAB rank-or-frequency`) lines into a `.lgd` file.
/// `bigram_ranks`: the third bigram column is a rank (0 = best follower) rather than a frequency.
pub fn compile_files(words: &Path, bigrams: Option<&Path>, bigram_ranks: bool, out: &Path) -> Result<Stats, String> {
    let f = File::open(words).map_err(|e| format!("{}: {e}", words.display()))?;
    let mut raw: Vec<(String, f64)> = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let mut parts = line.split('\t');
        let (Some(w), Some(v)) = (parts.next(), parts.next()) else { continue };
        if let Ok(v) = v.trim().parse::<f64>() {
            raw.push((w.to_string(), v));
        }
    }
    let mut b = Builder::new();
    for (w, p) in scale_probs(raw) {
        b.add_word(&w, p);
    }
    if let Some(path) = bigrams {
        let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for line in BufReader::new(f).lines() {
            let line = line.map_err(|e| e.to_string())?;
            let mut parts = line.split('\t');
            let (Some(p), Some(n), Some(v)) = (parts.next(), parts.next(), parts.next()) else { continue };
            if let Ok(v) = v.trim().parse::<f64>() {
                let score = if bigram_ranks { 100_000u32.saturating_sub(v.max(0.0) as u32) } else { v.max(0.0) as u32 };
                b.add_bigram(p, n, score);
            }
        }
    }
    write_dict(b, out)
}

/// Builds and writes the dictionary atomically (temporary file, then rename), so a mapped older copy stays intact.
pub fn write_dict(b: Builder, out: &Path) -> Result<Stats, String> {
    let bytes = b.build()?;
    let d = Dict::from_bytes(bytes)?;
    let stats = Stats { words: d.word_count(), nodes: d.node_count(), bigrams: d.bigram_count(), bytes: d.byte_len() };
    let bytes = match d.st {
        Storage::Owned(v) => v,
        Storage::Mapped(_) => return Err("unexpected mapping".to_string()),
    };
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    {
        let mut f = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(stats)
}

/// Adds `add` (`word`, probability 1..=255) to the dictionary at `old` (if any) without losing what it has, and writes the
/// result to `out`. A word in both gets `(old + 2 * new) / 3`: the newer compile counts double. Pairs are kept.
pub fn merge_files(old: Option<&Path>, add: &Path, out: &Path) -> Result<Stats, String> {
    let old = match old {
        Some(p) if p.is_file() => Some(Dict::open_validated(p)?),
        _ => None,
    };
    let f = File::open(add).map_err(|e| format!("{}: {e}", add.display()))?;
    let mut raw: Vec<(String, f64)> = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let mut parts = line.split('\t');
        let (Some(w), Some(v)) = (parts.next(), parts.next()) else { continue };
        if let Ok(v) = v.trim().parse::<f64>() {
            raw.push((w.to_string(), v));
        }
    }
    let mut b = Builder::new();
    if let Some(d) = &old {
        for (w, p) in d.words() {
            b.add_word(&w, p);
        }
        for (p, n, s) in d.bigram_list() {
            b.add_bigram(&p, &n, s);
        }
    }
    for (w, p) in scale_probs(raw) {
        match old.as_ref().and_then(|d| d.find_word(&w).map(|id| (d.word_of(id).to_string(), d.node(id).prob))) {
            Some((shown, before)) => {
                let merged = ((before as u32 + 2 * p as u32 + 1) / 3).clamp(1, 255) as u8;
                b.set_word(&shown, merged);
            }
            None => {
                b.add_word(&w, p);
            }
        }
    }
    write_dict(b, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Dict {
        let mut b = Builder::new();
        for (w, p) in [("the", 250u8), ("then", 100), ("there", 90), ("we're", 120), ("were", 130), ("Paris", 80), ("a", 255), ("hello", 200), ("The", 10)] {
            b.add_word(w, p);
        }
        b.add_bigram("the", "then", 5);
        b.add_bigram("the", "there", 9);
        Dict::from_bytes(b.build().unwrap()).unwrap()
    }

    #[test]
    fn round_trip_and_find() {
        let d = small();
        assert_eq!(d.word_count(), 7); // "a" is one letter, "The" folds into "the"
        let the = d.find("the").unwrap();
        assert_eq!(d.word_of(the), "the");
        assert_eq!(d.node(the).prob, 250);
        assert_eq!(d.word_of(d.find_word("PARIS").unwrap()), "Paris");
        assert!(d.find("th").is_none());
        assert!(d.find("we're").is_some() && d.find("were").is_some());
    }

    #[test]
    fn children_are_contiguous_sorted_and_forward() {
        let d = small();
        for i in 0..d.node_count() {
            let n = d.node(i);
            if n.count > 0 {
                assert!(n.first > i);
                for k in 1..n.count as u32 {
                    assert!(d.node(n.first + k - 1).cp < d.node(n.first + k).cp);
                }
            }
        }
    }

    #[test]
    fn followers_are_ranked() {
        let d = small();
        let (the, then, there) = (d.find("the").unwrap(), d.find("then").unwrap(), d.find("there").unwrap());
        assert_eq!(d.follower_rank(the, there), Some(0));
        assert_eq!(d.follower_rank(the, then), Some(1));
        assert_eq!(d.follower_rank(then, the), None);
    }

    #[test]
    fn merge_weights_the_new_compile_double() {
        let dir = std::env::temp_dir().join(format!("lgd-merge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, add, out) = (dir.join("old.lgd"), dir.join("add.tsv"), dir.join("out.lgd"));
        write_dict({
            let mut b = Builder::new();
            b.add_word("hello", 90);
            b.add_word("world", 100);
            b.add_bigram("hello", "world", 5);
            b
        }, &old).unwrap();
        std::fs::write(&add, "hello\t120\nnewword\t80\n").unwrap();
        merge_files(Some(&old), &add, &out).unwrap();
        let d = Dict::open_validated(&out).unwrap();
        assert_eq!(d.node(d.find("hello").unwrap()).prob, 110); // (90 + 2*120 + 1) / 3
        assert_eq!(d.node(d.find("world").unwrap()).prob, 100); // untouched
        assert_eq!(d.node(d.find("newword").unwrap()).prob, 80); // added, not overwritten
        assert_eq!(d.follower_rank(d.find("hello").unwrap(), d.find("world").unwrap()), Some(0));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_damaged_files() {
        let mut bytes = Builder::new().build().unwrap();
        bytes.truncate(bytes.len() - 1);
        assert!(Dict::from_bytes(bytes).is_err());
        assert!(Dict::from_bytes(vec![0; 40]).is_err());
    }
}
