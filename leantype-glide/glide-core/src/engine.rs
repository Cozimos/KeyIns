//! Glide typing: turns a traced path into ranked words.
//!
//! The scorer, personal swipe style and word-before context are Wisp's. What feeds it is new: the words are not
//! scanned from a rebuilt in-memory list but found by a three-phase search over the memory-mapped trie
//! (see [`crate::dict`]), the idea of Glissando's swipe decoder.
//!
//! 0. **Trie walk.** Only words whose letters the finger passes *in order*, that start and end near where it went down
//!    and lifted, and whose ideal path is about as long as the trace, are ever reached. Each gets Wisp's cheap bound
//!    (edge distance + length - frequency); the best few hundred go on.
//! 1. **Alignment.** The letters are laid monotonically onto a 48-point path; the best hundred or so go on.
//! 2. **Exact.** Wisp's letter-visit check and banded dynamic time warping, with the cost lowered for common words.
//!
//! Nothing allocates per decode once the buffers have grown to size. Not thread-safe.

use crate::dict::{norm_char, Dict, Node};
use std::collections::HashMap;

pub const MAX_POINTS: usize = 512;
const MAX_LETTERS: usize = 40;
const MAX_DEPTH: usize = 48;
const MAX_PROB: i32 = 300;
/// Points the trace and the ideal path are compared at.
const R: usize = 24;
/// Points the trace is cut to for the trie walk and the alignment.
const RP: usize = 48;
pub const TOP: usize = 10;
/// Hits kept while decoding; some are duplicates (same swipe, different spelling) and go before TOP are returned.
const KEEP: usize = 16;
const NO_KEY: u8 = 255;

/// A personal word the dictionary lacks (a name), swipeable like any other.
pub struct Extra {
    pub word: String,
    pub letters: Vec<u8>,
    pub prob: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    /// Terminal node of the word, or `-(k+1)` for the k-th extra word.
    pub id: i32,
    pub cost: f32,
}

/// Tunables, in key widths unless noted. The first block is Wisp's (set from its evaluation, see docs/gesture-eval.md).
#[derive(Clone, Copy)]
pub struct Params {
    pub end_radius: f32,
    pub tolerance: f32,
    pub edge_penalty: f32,
    pub length_penalty: f32,
    pub prior_weight: f32,
    pub min_length_ratio: f32,
    pub max_length_ratio: f32,
    pub visit_max: f32,
    pub visit_tolerance: f32,
    pub visit_weight: f32,
    pub band_fraction: f32,
    /// Taken off the cost of a word that often follows the word before it.
    pub context_weight: f32,
    // the trie search
    /// A letter must be passed within `visit_max + pass_slack` key widths of the 48-point path.
    pub pass_slack: f32,
    pub max_expansions: usize,
    pub max_candidates: usize,
    pub phase0_keep: usize,
    pub phase1_keep: usize,
    pub align_weight: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            end_radius: 1.4,
            tolerance: 0.25,
            edge_penalty: 0.10,
            length_penalty: 0.30,
            prior_weight: 0.40,
            min_length_ratio: 0.65,
            max_length_ratio: 1.60,
            visit_max: 1.5,
            visit_tolerance: 0.40,
            visit_weight: 0.30,
            band_fraction: 0.20,
            context_weight: 0.08,
            pass_slack: 0.25,
            max_expansions: 400_000,
            max_candidates: 8000,
            phase0_keep: 500,
            phase1_keep: 100,
            align_weight: 0.12,
        }
    }
}

/// What the last decode did, for logging and tuning.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    pub expansions: u32,
    pub truncated: bool,
    pub walked: u32,
    pub after_phase0: u32,
    pub after_phase1: u32,
    /// 0 strict, 1 wider limits, 2 wider limits and the order of the letters ignored.
    pub attempt: u8,
}

/// How one person swipes, in key widths: where their swipes sit relative to the ideal path, how long they are, and how
/// far they stray. Starts neutral and learns slowly; every value is clamped so a strange swipe cannot throw decoding off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub bias_x: f32,
    pub bias_y: f32,
    pub length_ratio: f32,
    pub spread: f32,
    pub evidence: f32,
}

const MAX_BIAS: f32 = 0.35;
const MIN_RATIO: f32 = 0.80;
const MAX_RATIO: f32 = 1.25;
const MIN_SPREAD: f32 = 0.70;
const MAX_SPREAD: f32 = 1.50;
const PRIOR: f32 = 12.0;
const TYPICAL_RESIDUAL: f32 = 0.20;

impl Default for Style {
    fn default() -> Self {
        Style { bias_x: 0.0, bias_y: 0.0, length_ratio: 1.0, spread: 1.0, evidence: 0.0 }
    }
}

impl Style {
    pub fn is_neutral(&self) -> bool {
        self.evidence == 0.0
    }

    pub fn to_text(&self) -> String {
        format!("{} {} {} {} {}\n", self.bias_x, self.bias_y, self.length_ratio, self.spread, self.evidence)
    }

    pub fn from_text(t: &str) -> Style {
        let f: Vec<f32> = t.split_whitespace().filter_map(|v| v.parse().ok()).collect();
        if f.len() < 5 || f.iter().any(|v| !v.is_finite()) {
            return Style::default();
        }
        Style {
            bias_x: f[0].clamp(-MAX_BIAS, MAX_BIAS),
            bias_y: f[1].clamp(-MAX_BIAS, MAX_BIAS),
            length_ratio: f[2].clamp(MIN_RATIO, MAX_RATIO),
            spread: f[3].clamp(MIN_SPREAD, MAX_SPREAD),
            evidence: f[4].max(0.0),
        }
    }

    /// Learns from one swipe whose intended word is known. `weight`: about 3 for practice, 0.3 to 1 for ordinary use.
    pub fn observe(&mut self, xs: &[f32], ys: &[f32], letters: &[u8], geo: &Geometry, weight: f32) {
        let n = xs.len().min(ys.len());
        if n < 3 || geo.key_w <= 0.0 {
            return;
        }
        let (mut px, mut py) = (Vec::new(), Vec::new());
        let mut prev = u8::MAX;
        for &l in letters {
            if l == prev {
                continue;
            }
            if !geo.has(l as usize) {
                return;
            }
            px.push(geo.x[l as usize]);
            py.push(geo.y[l as usize]);
            prev = l;
        }
        if px.len() < 2 {
            return;
        }
        let tmpl_len = polyline(&px, &py);
        let trace_len = polyline(&xs[..n], &ys[..n]);
        if tmpl_len < 1.2 * geo.key_w {
            return;
        }
        let ratio = trace_len / tmpl_len;
        if !(0.5..=2.0).contains(&ratio) {
            return;
        }
        let u = resample_pairs(&xs[..n], &ys[..n]);
        let t = resample_pairs(&px, &py);
        let (mut dx, mut dy) = (0.0, 0.0);
        for k in 0..R {
            dx += u[k].0 - t[k].0;
            dy += u[k].1 - t[k].1;
        }
        dx /= R as f32;
        dy /= R as f32;
        let mut resid = 0.0;
        for k in 0..R {
            let (ex, ey) = (u[k].0 - t[k].0 - dx, u[k].1 - t[k].1 - dy);
            resid += (ex * ex + ey * ey).sqrt();
        }
        resid /= R as f32;
        let a = weight / (self.evidence.min(300.0) + weight + PRIOR);
        self.bias_x = (self.bias_x + a * (dx / geo.key_w - self.bias_x)).clamp(-MAX_BIAS, MAX_BIAS);
        self.bias_y = (self.bias_y + a * (dy / geo.key_w - self.bias_y)).clamp(-MAX_BIAS, MAX_BIAS);
        self.length_ratio = (self.length_ratio + a * (ratio - self.length_ratio)).clamp(MIN_RATIO, MAX_RATIO);
        self.spread = (self.spread + a * ((resid / geo.key_w) / TYPICAL_RESIDUAL - self.spread)).clamp(MIN_SPREAD, MAX_SPREAD);
        self.evidence += weight;
    }
}

fn polyline(xs: &[f32], ys: &[f32]) -> f32 {
    (1..xs.len().min(ys.len())).map(|i| ((xs[i] - xs[i - 1]).powi(2) + (ys[i] - ys[i - 1]).powi(2)).sqrt()).sum()
}

fn resample_pairs(xs: &[f32], ys: &[f32]) -> [(f32, f32); R] {
    let n = xs.len();
    let mut cum = vec![0.0f32; n];
    for i in 1..n {
        cum[i] = cum[i - 1] + ((xs[i] - xs[i - 1]).powi(2) + (ys[i] - ys[i - 1]).powi(2)).sqrt();
    }
    let mut out = [(0.0, 0.0); R];
    let mut seg = 0;
    for (k, o) in out.iter_mut().enumerate() {
        let target = cum[n - 1] * k as f32 / (R - 1) as f32;
        while seg < n - 2 && cum[seg + 1] < target {
            seg += 1;
        }
        let len = cum[seg + 1] - cum[seg];
        let t = if len > 0.0 { ((target - cum[seg]) / len).clamp(0.0, 1.0) } else { 0.0 };
        *o = (xs[seg] + (xs[seg + 1] - xs[seg]) * t, ys[seg] + (ys[seg + 1] - ys[seg]) * t);
    }
    out
}

/// Where each letter of the alphabet sits on the current layout, plus distances between letters.
pub struct Geometry {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
    pub key_w: f32,
    pub key_h: f32,
    dist: Vec<f32>,
}

impl Geometry {
    /// `x[i]`, `y[i]` is the centre of alphabet letter `i`, NaN when the layout has no such key.
    pub fn new(x: Vec<f32>, y: Vec<f32>, key_w: f32, key_h: f32) -> Geometry {
        let n = x.len();
        let mut dist = vec![0.0; n * n];
        for a in 0..n {
            for b in 0..n {
                dist[a * n + b] = ((x[a] - x[b]).powi(2) + (y[a] - y[b]).powi(2)).sqrt();
            }
        }
        Geometry { x, y, key_w, key_h, dist }
    }

    pub fn size(&self) -> usize {
        self.x.len()
    }

    pub fn has(&self, l: usize) -> bool {
        l < self.x.len() && !self.x[l].is_nan()
    }

    fn d(&self, a: usize, b: usize) -> f32 {
        self.dist[a * self.x.len() + b]
    }

    /// True when every alphabet letter has a key (false for e.g. the symbols page).
    pub fn complete(&self) -> bool {
        (0..self.size()).all(|i| self.has(i))
    }
}

/// Letters with accents fold to their base letter when the layout has no key for them.
fn base_letter(c: char) -> Option<char> {
    const MAP: &[(&str, char)] = &[
        ("àáâãäåāăąæ", 'a'), ("çćĉčċ", 'c'), ("ďđð", 'd'), ("èéêëēĕėęě", 'e'), ("ĝğġģ", 'g'), ("ĥħ", 'h'),
        ("ìíîïĩīĭįı", 'i'), ("ĵ", 'j'), ("ķ", 'k'), ("ĺļľŀł", 'l'), ("ñńņň", 'n'), ("òóôõöøōŏő", 'o'),
        ("ŕŗř", 'r'), ("śŝşšß", 's'), ("ţťŧ", 't'), ("ùúûüũūŭůűų", 'u'), ("ŵ", 'w'), ("ýÿŷ", 'y'), ("źżž", 'z'),
    ];
    MAP.iter().find(|(s, _)| s.contains(c)).map(|(_, b)| *b)
}

/// Code point to the index of the key that types it.
struct KeyMap {
    low: [u8; 256],
    high: HashMap<u32, u8>,
}

impl KeyMap {
    fn new(alphabet: &[u32]) -> KeyMap {
        let mut m = KeyMap { low: [NO_KEY; 256], high: HashMap::new() };
        for (i, &c) in alphabet.iter().enumerate() {
            if i >= NO_KEY as usize {
                break;
            }
            if c < 256 {
                m.low[c as usize] = i as u8;
            } else {
                m.high.insert(c, i as u8);
            }
        }
        m
    }

    #[inline]
    fn direct(&self, cp: u32) -> u8 {
        if cp < 256 { self.low[cp as usize] } else { self.high.get(&cp).copied().unwrap_or(NO_KEY) }
    }

    #[inline]
    fn key(&self, cp: u32) -> u8 {
        let k = self.direct(cp);
        if k != NO_KEY {
            return k;
        }
        match char::from_u32(cp).and_then(base_letter) {
            Some(b) => self.direct(b as u32),
            None => NO_KEY,
        }
    }
}

#[derive(Clone, Copy)]
struct Cand {
    node: u32,
    koff: u32,
    m: u8,
    tmpl: f32,
    cost: f32,
}

/// The trie walk (phase 0). Borrows what it reads from the decoder so the decoder's other buffers stay usable.
struct Walk<'a> {
    dict: &'a Dict,
    keys: &'a KeyMap,
    geo: &'a Geometry,
    next_tab: &'a [u8],
    visit_dist: &'a [f32],
    start_ok: &'a [bool],
    end_ok: &'a [bool],
    cands: &'a mut Vec<Cand>,
    cand_keys: &'a mut Vec<u8>,
    ordered: bool,
    visit_max: f32,
    max_tmpl: f32,
    min_tmpl: f32,
    max_expansions: usize,
    max_cands: usize,
    expansions: usize,
    truncated: bool,
    path: [u8; MAX_LETTERS],
    cum: [f32; MAX_LETTERS],
}

impl<'a> Walk<'a> {
    fn run(&mut self) {
        let root = self.dict.node(0);
        for cid in root.first..root.first + root.count as u32 {
            if root.count == 0 {
                break;
            }
            let c = self.dict.node(cid);
            self.enter(cid, c, 0, 0, 0);
            if self.truncated {
                return;
            }
        }
    }

    /// A child letter of the current prefix: `idx` is the path sample the previous letter was passed at, `m` how many
    /// distinct keys the prefix has passed, `depth` its length in characters.
    fn enter(&mut self, cid: u32, c: Node, idx: u8, m: usize, depth: usize) {
        if c.cp == 39 || c.cp == 45 {
            // apostrophe, hyphen: no key, the path does not advance
            self.visit(cid, c, idx, m, depth + 1);
            return;
        }
        let k = self.keys.key(c.cp);
        if k == NO_KEY || !self.geo.has(k as usize) {
            return;
        }
        let ku = k as usize;
        if m == 0 {
            if !self.start_ok[ku] || self.visit_dist[ku] > self.visit_max {
                return;
            }
            self.path[0] = k;
            self.cum[0] = 0.0;
            self.visit(cid, c, 0, 1, depth + 1);
            return;
        }
        let last = self.path[m - 1];
        if k == last {
            // a double letter sits on the same key, at the same place on the path
            self.visit(cid, c, idx, m, depth + 1);
            return;
        }
        if m >= MAX_LETTERS || self.visit_dist[ku] > self.visit_max {
            return;
        }
        let nl = self.cum[m - 1] + self.geo.d(last as usize, ku);
        if nl > self.max_tmpl {
            return;
        }
        let j = if self.ordered { self.next_tab[ku * (RP + 1) + idx as usize] } else { self.next_tab[ku * (RP + 1)] };
        if j as usize >= RP {
            return;
        }
        self.path[m] = k;
        self.cum[m] = nl;
        self.visit(cid, c, if self.ordered { j } else { idx }, m + 1, depth + 1);
    }

    fn visit(&mut self, cid: u32, c: Node, idx: u8, m: usize, depth: usize) {
        self.expansions += 1;
        if self.expansions > self.max_expansions {
            self.truncated = true;
            return;
        }
        if c.terminal && m >= 2 && self.end_ok[self.path[m - 1] as usize] && self.cum[m - 1] >= self.min_tmpl {
            if self.cands.len() >= self.max_cands {
                self.truncated = true;
                return;
            }
            let koff = self.cand_keys.len() as u32;
            self.cand_keys.extend_from_slice(&self.path[..m]);
            self.cands.push(Cand { node: cid, koff, m: m as u8, tmpl: self.cum[m - 1], cost: 0.0 });
        }
        if depth >= MAX_DEPTH || c.count == 0 {
            return;
        }
        for cid in c.first..c.first + c.count as u32 {
            let ch = self.dict.node(cid);
            self.enter(cid, ch, idx, m, depth);
            if self.truncated {
                return;
            }
        }
    }
}

pub struct Glide {
    dict: Dict,
    keys: KeyMap,
    alphabet: Vec<u32>,
    extras: Vec<Extra>,
    boosts: HashMap<u32, i16>,
    /// This person's own pairs: word before (lower case) to `(word, strength 0 to 1)`.
    own_next: HashMap<String, Vec<(String, f32)>>,
    pub geo: Geometry,
    pub params: Params,
    pub style: Style,
    pub stats: Stats,
    // scratch
    work_x: Vec<f32>,
    work_y: Vec<f32>,
    ux: [f32; R],
    uy: [f32; R],
    tx: [f32; R],
    ty: [f32; R],
    pk_x: [f32; RP],
    pk_y: [f32; RP],
    cum: [f32; MAX_LETTERS + 1],
    cl: [u8; MAX_LETTERS],
    start_ok: Vec<bool>,
    end_ok: Vec<bool>,
    start_dist: Vec<f32>,
    end_dist: Vec<f32>,
    visit_dist: Vec<f32>,
    next_tab: Vec<u8>,
    cum_trace: Vec<f32>,
    prev_row: [f32; R + 1],
    cur_row: [f32; R + 1],
    cands: Vec<Cand>,
    cand_keys: Vec<u8>,
    length_centre: f32,
    active_tol: f32,
    hits: Vec<Hit>,
    out: Vec<Hit>,
}

impl Glide {
    /// `alphabet`: the letters on the layout (lower case code points); `x`, `y` their key centres, NaN for a missing key.
    pub fn new(dict: Dict, alphabet: &[u32], geo: Geometry) -> Glide {
        let n = alphabet.len();
        Glide {
            dict,
            keys: KeyMap::new(alphabet),
            alphabet: alphabet.to_vec(),
            extras: Vec::new(),
            boosts: HashMap::new(),
            own_next: HashMap::new(),
            geo,
            params: Params::default(),
            style: Style::default(),
            stats: Stats::default(),
            work_x: vec![0.0; MAX_POINTS],
            work_y: vec![0.0; MAX_POINTS],
            ux: [0.0; R],
            uy: [0.0; R],
            tx: [0.0; R],
            ty: [0.0; R],
            pk_x: [0.0; RP],
            pk_y: [0.0; RP],
            cum: [0.0; MAX_LETTERS + 1],
            cl: [0; MAX_LETTERS],
            start_ok: vec![false; n],
            end_ok: vec![false; n],
            start_dist: vec![0.0; n],
            end_dist: vec![0.0; n],
            visit_dist: vec![0.0; n],
            next_tab: vec![0; n * (RP + 1)],
            cum_trace: vec![0.0; MAX_POINTS],
            prev_row: [0.0; R + 1],
            cur_row: [0.0; R + 1],
            cands: Vec::with_capacity(1024),
            cand_keys: Vec::with_capacity(8192),
            length_centre: 1.0,
            active_tol: 0.25,
            hits: Vec::with_capacity(KEEP + 1),
            out: Vec::with_capacity(TOP),
        }
    }

    pub fn dict(&self) -> &Dict {
        &self.dict
    }

    pub fn len(&self) -> usize {
        self.dict.word_count() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.dict.word_count() == 0
    }

    /// The layout changed: new letters and key positions. Returns true when every letter has a key.
    pub fn set_layout(&mut self, alphabet: &[u32], geo: Geometry) -> bool {
        let n = alphabet.len();
        if alphabet != &self.alphabet[..] {
            self.alphabet = alphabet.to_vec();
            self.keys = KeyMap::new(alphabet);
            self.start_ok = vec![false; n];
            self.end_ok = vec![false; n];
            self.start_dist = vec![0.0; n];
            self.end_dist = vec![0.0; n];
            self.visit_dist = vec![0.0; n];
            self.next_tab = vec![0; n * (RP + 1)];
            self.refold_extras();
        }
        if geo.size() != alphabet.len() {
            self.geo = Geometry::new(vec![f32::NAN; alphabet.len()], vec![f32::NAN; alphabet.len()], geo.key_w, geo.key_h);
            return false;
        }
        let ok = geo.complete();
        self.geo = geo;
        ok
    }

    fn refold_extras(&mut self) {
        // extras keep their text; their letters depend on the alphabet
        let old = std::mem::take(&mut self.extras);
        self.extras = old
            .into_iter()
            .filter_map(|e| {
                let letters = self.fold(&e.word).unwrap_or_default();
                if letters.is_empty() && !self.alphabet.is_empty() {
                    return None;
                }
                Some(Extra { word: e.word, letters, prob: e.prob })
            })
            .collect();
    }

    /// Alphabet indexes of `word`'s letters, or `None` when it cannot be swiped on this alphabet.
    pub fn fold(&self, word: &str) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for c in word.chars() {
            if c.is_numeric() {
                return None;
            }
            if !c.is_alphabetic() {
                continue;
            }
            let k = self.keys.key(norm_char(c) as u32);
            if k == NO_KEY || out.len() >= 255 {
                return None;
            }
            out.push(k);
        }
        if out.len() >= 2 { Some(out) } else { None }
    }

    /// Personal words to consider besides the dictionary (`(word, probability points)`; words the dictionary has are
    /// ignored), and lower-case words the user favours with their extra points.
    pub fn set_personal(&mut self, extras: &[(String, i32)], boosts: &HashMap<String, i32>) {
        let mut list = Vec::new();
        for (w, prob) in extras {
            if self.dict.find_word(w).is_some() {
                continue;
            }
            let letters = self.fold(w).unwrap_or_default();
            if letters.is_empty() && !self.alphabet.is_empty() {
                continue;
            }
            list.push(Extra { word: w.clone(), letters, prob: *prob });
        }
        self.extras = list;
        self.boosts.clear();
        for (w, b) in boosts {
            if let Some(id) = self.dict.find_word(w) {
                self.boosts.insert(id, (*b).clamp(0, 300) as i16);
            }
        }
    }

    /// Makes one word swipeable now, without touching the dictionary: a word the dictionary has gets `boost` points,
    /// any other becomes an extra with probability `prob`. Calling again for the same word updates it.
    pub fn add_personal(&mut self, word: &str, prob: i32, boost: i32) {
        if let Some(id) = self.dict.find_word(word) {
            self.boosts.insert(id, boost.clamp(0, 300) as i16);
            return;
        }
        let letters = self.fold(word).unwrap_or_default();
        if letters.is_empty() && !self.alphabet.is_empty() {
            return;
        }
        if let Some(e) = self.extras.iter_mut().find(|e| e.word == word) {
            e.prob = prob;
            return;
        }
        if self.extras.len() < 5000 {
            self.extras.push(Extra { word: word.to_string(), letters, prob });
        }
    }

    /// Forgets a personal word (an extra, or a dictionary word's boost).
    pub fn remove_personal(&mut self, word: &str) {
        if let Some(id) = self.dict.find_word(word) {
            self.boosts.remove(&id);
        }
        self.extras.retain(|e| e.word != word);
    }

    /// This person's own pairs, `(word before, word, strength 0 to 1)`.
    pub fn set_own_pairs(&mut self, pairs: &[(String, String, f32)]) {
        self.own_next.clear();
        for (prev, word, strength) in pairs {
            self.own_next.entry(prev.to_lowercase()).or_default().push((word.to_lowercase(), strength.clamp(0.0, 1.0)));
        }
    }

    pub fn word(&self, id: i32) -> &str {
        if id < 0 { &self.extras[(-id - 1) as usize].word } else { self.dict.word_of(id as u32) }
    }

    pub fn prob(&self, id: i32) -> i32 {
        if id < 0 { self.extras[(-id - 1) as usize].prob } else { self.dict.node(id as u32).prob as i32 }
    }

    /// Decodes the trace into ranked words, best first. Returns `&[]` for a tap or a wiggle.
    pub fn decode(&mut self, xs: &[f32], ys: &[f32]) -> &[Hit] {
        self.decode_after(xs, ys, None)
    }

    /// Like [`Glide::decode`], knowing the word written just before: words that often follow it are favoured.
    pub fn decode_after(&mut self, xs: &[f32], ys: &[f32], previous: Option<&str>) -> &[Hit] {
        let (mut wx, mut wy) = (std::mem::take(&mut self.work_x), std::mem::take(&mut self.work_y));
        self.decode_with(xs, ys, &mut wx, &mut wy, true);
        self.stats.attempt = 0;
        if self.hits.is_empty() {
            // A sloppy swipe that started or ended well off its keys: look again with wider limits, so a real swipe always gets an answer.
            let strict = self.params;
            self.params.end_radius *= 1.7;
            self.params.visit_max *= 1.7;
            self.params.min_length_ratio *= 0.8;
            self.params.max_length_ratio *= 1.25;
            self.decode_with(xs, ys, &mut wx, &mut wy, true);
            self.stats.attempt = 1;
            if self.hits.is_empty() {
                // ...and, as a last resort, without insisting that the letters come in order along the path.
                self.decode_with(xs, ys, &mut wx, &mut wy, false);
                self.stats.attempt = 2;
            }
            self.params = strict;
        }
        self.work_x = wx;
        self.work_y = wy;
        self.apply_context(previous);
        self.finish();
        &self.out
    }

    fn apply_context(&mut self, previous: Option<&str>) {
        let Some(prev) = previous else { return };
        let key: String = prev.trim().chars().map(norm_char).collect();
        if key.is_empty() || self.hits.is_empty() {
            return;
        }
        let prev_node = self.dict.find(&key);
        let own = self.own_next.get(&key.to_lowercase());
        if prev_node.is_none() && own.is_none() {
            return;
        }
        let mut hits = std::mem::take(&mut self.hits);
        for h in hits.iter_mut() {
            let from_list = match (prev_node, h.id >= 0) {
                (Some(p), true) => self.dict.follower_rank(p, h.id as u32).map_or(0.0, |rank| (1.0 - 0.1 * rank as f32).max(0.4)),
                _ => 0.0,
            };
            let from_own = match own {
                Some(l) => {
                    let w = self.word(h.id).to_lowercase();
                    l.iter().find(|(n, _)| *n == w).map_or(0.0, |(_, s)| 1.5 * s)
                }
                None => 0.0,
            };
            h.cost -= self.params.context_weight * from_list.max(from_own);
        }
        hits.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        self.hits = hits;
    }

    /// Drops hits that spell the same swipe twice ("cafe", "café") unless one has an apostrophe ("were", "we're"), and keeps TOP.
    fn finish(&mut self) {
        self.out.clear();
        let mut seen: Vec<(Vec<u8>, bool)> = Vec::with_capacity(self.hits.len());
        for i in 0..self.hits.len() {
            let h = self.hits[i];
            let w = self.word(h.id);
            let (apos, folded) = (w.contains('\''), self.fold(w));
            if let Some(f) = folded {
                if seen.iter().any(|(sf, sa)| *sf == f && *sa == apos) {
                    continue;
                }
                seen.push((f, apos));
            }
            self.out.push(h);
            if self.out.len() >= TOP {
                break;
            }
        }
    }

    fn decode_with(&mut self, xs: &[f32], ys: &[f32], wx: &mut [f32], wy: &mut [f32], ordered: bool) {
        self.hits.clear();
        self.stats = Stats::default();
        let pts = xs.len().min(ys.len()).min(MAX_POINTS);
        if pts < 2 || self.geo.size() == 0 || self.geo.size() != self.alphabet.len() {
            return;
        }
        let kw = self.geo.key_w;
        let st = self.style;
        let (use_work, tol) = if st.is_neutral() {
            self.length_centre = 1.0;
            (false, self.params.tolerance)
        } else {
            let (bx, by) = (st.bias_x * kw, st.bias_y * kw);
            for i in 0..pts {
                wx[i] = xs[i] - bx;
                wy[i] = ys[i] - by;
            }
            self.length_centre = st.length_ratio;
            (true, self.params.tolerance * st.spread)
        };
        self.active_tol = tol;
        let (xs, ys): (&[f32], &[f32]) = if use_work { (&wx[..pts], &wy[..pts]) } else { (&xs[..pts], &ys[..pts]) };
        let mut trace_len = 0.0;
        self.cum_trace[0] = 0.0;
        for i in 1..pts {
            trace_len += dist(xs[i - 1], ys[i - 1], xs[i], ys[i]);
            self.cum_trace[i] = trace_len;
        }
        if trace_len < 1.2 * kw {
            return;
        }
        // the trace at 24 points (exact scorer) and at 48 (trie walk, alignment)
        let (mut ux, mut uy) = ([0.0f32; R], [0.0f32; R]);
        resample_into(xs, ys, &self.cum_trace, pts, trace_len, &mut ux, &mut uy);
        self.ux = ux;
        self.uy = uy;
        let (mut px, mut py) = ([0.0f32; RP], [0.0f32; RP]);
        resample_into(xs, ys, &self.cum_trace, pts, trace_len, &mut px, &mut py);
        let inv_kw = 1.0 / kw;
        for i in 0..RP {
            self.pk_x[i] = px[i] * inv_kw;
            self.pk_y[i] = py[i] * inv_kw;
        }

        let (sx, sy, ex, ey) = (xs[0], ys[0], xs[pts - 1], ys[pts - 1]);
        let max_d = self.params.end_radius * kw;
        let pass = (self.params.visit_max + self.params.pass_slack) * kw;
        let n = self.geo.size();
        for a in 0..n {
            if !self.geo.has(a) {
                self.start_ok[a] = false;
                self.end_ok[a] = false;
                self.visit_dist[a] = f32::MAX;
                for i in 0..=RP {
                    self.next_tab[a * (RP + 1) + i] = RP as u8;
                }
                continue;
            }
            self.start_dist[a] = dist(sx, sy, self.geo.x[a], self.geo.y[a]);
            self.end_dist[a] = dist(ex, ey, self.geo.x[a], self.geo.y[a]);
            self.start_ok[a] = self.start_dist[a] <= max_d;
            self.end_ok[a] = self.end_dist[a] <= max_d;
            let mut best = f32::MAX;
            for k in 0..R {
                let (dx, dy) = (self.ux[k] - self.geo.x[a], self.uy[k] - self.geo.y[a]);
                best = best.min(dx * dx + dy * dy);
            }
            self.visit_dist[a] = best.sqrt() / kw;
            // next_tab[a][i]: the first of the 48 path samples at or after i that passes within `pass` of key a (RP: none)
            let row = a * (RP + 1);
            self.next_tab[row + RP] = RP as u8;
            for i in (0..RP).rev() {
                self.next_tab[row + i] = if dist(px[i], py[i], self.geo.x[a], self.geo.y[a]) <= pass { i as u8 } else { self.next_tab[row + i + 1] };
            }
        }

        // ---- phase 0: walk the trie
        self.cands.clear();
        self.cand_keys.clear();
        let (expansions, truncated) = {
            let mut w = Walk {
                dict: &self.dict,
                keys: &self.keys,
                geo: &self.geo,
                next_tab: &self.next_tab,
                visit_dist: &self.visit_dist,
                start_ok: &self.start_ok,
                end_ok: &self.end_ok,
                cands: &mut self.cands,
                cand_keys: &mut self.cand_keys,
                ordered,
                visit_max: self.params.visit_max,
                max_tmpl: trace_len / (self.params.min_length_ratio * self.length_centre),
                min_tmpl: trace_len / (self.params.max_length_ratio * self.length_centre),
                max_expansions: self.params.max_expansions,
                max_cands: self.params.max_candidates,
                expansions: 0,
                truncated: false,
                path: [0; MAX_LETTERS],
                cum: [0.0; MAX_LETTERS],
            };
            w.run();
            (w.expansions, w.truncated)
        };
        self.stats.expansions = expansions.min(u32::MAX as usize) as u32;
        self.stats.truncated = truncated;
        self.stats.walked = self.cands.len() as u32;
        // Wisp's cheap bound: edge distance and length, less the frequency bonus
        for i in 0..self.cands.len() {
            let c = self.cands[i];
            let first = self.cand_keys[c.koff as usize] as usize;
            let last = self.cand_keys[c.koff as usize + c.m as usize - 1] as usize;
            let ratio = trace_len / c.tmpl / self.length_centre;
            let prob = self.prob_of(c.node as i32);
            self.cands[i].cost = self.edge_and_length(ratio, self.start_dist[first], self.end_dist[last]) - self.params.prior_weight * prob as f32 / 255.0;
        }
        let keep0 = self.params.phase0_keep.max(1);
        if self.cands.len() > keep0 {
            self.cands.select_nth_unstable_by(keep0, |a, b| a.cost.total_cmp(&b.cost));
            self.cands.truncate(keep0);
        }
        self.stats.after_phase0 = self.cands.len() as u32;

        // ---- phase 1: monotonic alignment of the letters onto the path
        let aw = self.params.align_weight;
        for i in 0..self.cands.len() {
            let c = self.cands[i];
            let al = self.alignment(c.koff as usize, c.m as usize).min(16.0);
            self.cands[i].cost = c.cost + aw * al;
        }
        let keep1 = self.params.phase1_keep.max(1);
        if self.cands.len() > keep1 {
            self.cands.select_nth_unstable_by(keep1, |a, b| a.cost.total_cmp(&b.cost));
            self.cands.truncate(keep1);
        }
        self.cands.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        self.stats.after_phase1 = self.cands.len() as u32;

        // ---- phase 2: Wisp's exact scorer
        for i in 0..self.cands.len() {
            let c = self.cands[i];
            let m = c.m as usize;
            let first = self.cand_keys[c.koff as usize] as usize;
            let last = self.cand_keys[c.koff as usize + m - 1] as usize;
            self.load_keys(c.koff as usize, m);
            let prob = self.prob_of(c.node as i32);
            self.consider(c.node as i32, m, first, last, prob, trace_len);
        }
        let extras = std::mem::take(&mut self.extras);
        for (k, e) in extras.iter().enumerate() {
            if e.letters.is_empty() {
                continue;
            }
            let (first, last) = (e.letters[0] as usize, *e.letters.last().unwrap() as usize);
            if !self.start_ok[first] || !self.end_ok[last] {
                continue;
            }
            let m = self.collapse_letters(&e.letters);
            if m < 2 {
                continue;
            }
            self.consider(-(k as i32 + 1), m, first, last, e.prob, trace_len);
        }
        self.extras = extras;
    }

    /// Probability points of a dictionary word or extra, with the user's boost.
    fn prob_of(&self, id: i32) -> i32 {
        if id < 0 {
            return self.extras[(-id - 1) as usize].prob;
        }
        let base = self.dict.node(id as u32).prob as i32;
        let boost = self.boosts.get(&(id as u32)).copied().unwrap_or(0) as i32;
        (base + boost).min(MAX_PROB)
    }

    /// Sum of squared letter-to-path distances (key widths) of the best monotonic assignment of the letters to the 48 samples.
    fn alignment(&self, koff: usize, m: usize) -> f32 {
        const INF: f32 = 1e30;
        let kw = self.geo.key_w;
        let mut prev = [INF; RP];
        let mut cur = [INF; RP];
        let k0 = self.cand_keys[koff] as usize;
        let (lx, ly) = (self.geo.x[k0] / kw, self.geo.y[k0] / kw);
        for i in 0..(RP / 4 + 1) {
            let (dx, dy) = (lx - self.pk_x[i], ly - self.pk_y[i]);
            prev[i] = dx * dx + dy * dy + i as f32 * 0.01;
        }
        for l in 1..m {
            let k = self.cand_keys[koff + l] as usize;
            let (lx, ly) = (self.geo.x[k] / kw, self.geo.y[k] / kw);
            let mut best = INF;
            for i in 0..RP {
                if prev[i] < best {
                    best = prev[i];
                }
                cur[i] = if best < INF {
                    let (dx, dy) = (lx - self.pk_x[i], ly - self.pk_y[i]);
                    best + dx * dx + dy * dy
                } else {
                    INF
                };
            }
            prev = cur;
        }
        let tail = RP - 1 - RP / 6;
        let mut best = INF;
        for i in tail..RP {
            if prev[i] < best {
                best = prev[i];
            }
        }
        best / m as f32
    }

    fn load_keys(&mut self, koff: usize, m: usize) {
        self.cum[0] = 0.0;
        for j in 0..m {
            let l = self.cand_keys[koff + j];
            if j > 0 {
                self.cum[j] = self.cum[j - 1] + self.geo.d(self.cl[j - 1] as usize, l as usize);
            }
            self.cl[j] = l;
        }
    }

    fn collapse_letters(&mut self, letters: &[u8]) -> usize {
        let mut m = 0;
        let mut prev = u8::MAX;
        self.cum[0] = 0.0;
        for &l in letters {
            if l == prev {
                continue;
            }
            if !self.geo.has(l as usize) {
                return 0;
            }
            if m > 0 {
                self.cum[m] = self.cum[m - 1] + self.geo.d(prev as usize, l as usize);
            }
            self.cl[m] = l;
            m += 1;
            prev = l;
            if m >= MAX_LETTERS {
                break;
            }
        }
        m
    }

    fn full(&self) -> bool {
        self.hits.len() == KEEP
    }

    fn consider(&mut self, id: i32, m: usize, first: usize, last: usize, prob: i32, trace_len: f32) {
        let p = self.params;
        let tmpl_len = self.cum[m - 1];
        let ratio = trace_len / tmpl_len / self.length_centre;
        if ratio < p.min_length_ratio || ratio > p.max_length_ratio {
            return;
        }
        let worst = self.hits.last().map_or(f32::MAX, |h| h.cost);
        let fixed = self.edge_and_length(ratio, self.start_dist[first], self.end_dist[last]) - p.prior_weight * prob as f32 / 255.0;
        if self.full() && fixed >= worst {
            return;
        }
        let visit = self.visit_cost(m);
        if visit < 0.0 {
            return;
        }
        let known = fixed + p.visit_weight * visit;
        if self.full() && known >= worst {
            return;
        }
        let abandon = if self.full() { (worst - known) * (2 * R) as f32 } else { 1e9 };
        let path = self.path_cost(m, tmpl_len, abandon);
        if path >= 1e8 {
            return;
        }
        self.insert(id, known + path);
    }

    fn edge_and_length(&self, ratio: f32, start_d: f32, end_d: f32) -> f32 {
        let kw = self.geo.key_w;
        self.params.edge_penalty * ((start_d / kw - 0.5).max(0.0) + (end_d / kw - 0.5).max(0.0)) + self.params.length_penalty * ratio.ln().abs()
    }

    fn visit_cost(&self, m: usize) -> f32 {
        let mut sum = 0.0;
        for v in 0..m {
            let d = self.visit_dist[self.cl[v] as usize];
            if d > self.params.visit_max {
                return -1.0;
            }
            let e = d - self.params.visit_tolerance;
            if e > 0.0 {
                sum += e;
            }
        }
        sum / m as f32
    }

    fn path_cost(&mut self, m: usize, tmpl_len: f32, abandon: f32) -> f32 {
        let mut seg = 0;
        for k in 0..R {
            let target = tmpl_len * k as f32 / (R - 1) as f32;
            while seg < m - 2 && self.cum[seg + 1] < target {
                seg += 1;
            }
            let seg_len = self.cum[seg + 1] - self.cum[seg];
            let t = if seg_len > 0.0 { ((target - self.cum[seg]) / seg_len).clamp(0.0, 1.0) } else { 0.0 };
            let (a, b) = (self.cl[seg] as usize, self.cl[seg + 1] as usize);
            self.tx[k] = self.geo.x[a] + (self.geo.x[b] - self.geo.x[a]) * t;
            self.ty[k] = self.geo.y[a] + (self.geo.y[b] - self.geo.y[a]) * t;
        }
        self.aligned_cost(abandon)
    }

    /// Dynamic time warping between the trace and the ideal path: the cheapest way to pair their points in order.
    fn aligned_cost(&mut self, abandon: f32) -> f32 {
        let kw = self.geo.key_w;
        let band = ((R as f32 * self.params.band_fraction) as usize).max(3);
        let inf = 1e9f32;
        self.prev_row.fill(inf);
        self.prev_row[0] = 0.0;
        for i in 1..=R {
            self.cur_row.fill(inf);
            let (lo, hi) = (i.saturating_sub(band).max(1), (i + band).min(R));
            let mut row_min = inf;
            for j in lo..=hi {
                let c = (dist(self.ux[i - 1], self.uy[i - 1], self.tx[j - 1], self.ty[j - 1]) / kw - self.active_tol).max(0.0);
                let best = self.prev_row[j - 1].min(self.prev_row[j]).min(self.cur_row[j - 1]);
                let v = best + c;
                self.cur_row[j] = v;
                row_min = row_min.min(v);
            }
            if row_min >= abandon {
                return inf;
            }
            self.prev_row = self.cur_row;
        }
        self.prev_row[R] / (2 * R) as f32
    }

    fn insert(&mut self, id: i32, cost: f32) {
        if self.full() {
            if cost >= self.hits[KEEP - 1].cost {
                return;
            }
            self.hits.pop();
        }
        let pos = self.hits.partition_point(|h| h.cost <= cost);
        self.hits.insert(pos, Hit { id, cost });
    }

    /// Fit of the best word's path alone (the cost without the frequency bonus), for the "nothing fits" check.
    pub fn fit(&self, hit: &Hit) -> f32 {
        hit.cost + self.params.prior_weight * self.prob(hit.id) as f32 / 255.0
    }

    /// The letters a swipe actually passed over, in order: the fallback when no word fits. Letters are kept when the
    /// swipe lingered on them (two or more points) or they are the first or last.
    pub fn literal(&self, xs: &[f32], ys: &[f32]) -> String {
        let n = xs.len().min(ys.len());
        if n < 2 {
            return String::new();
        }
        let max_sq = (1.5 * self.geo.key_w).powi(2);
        let (mut seq, mut run): (Vec<usize>, Vec<u32>) = (Vec::new(), Vec::new());
        for i in 0..n {
            let (mut best, mut best_d) = (None, max_sq);
            for a in 0..self.geo.size() {
                if !self.geo.has(a) {
                    continue;
                }
                let d = (xs[i] - self.geo.x[a]).powi(2) + (ys[i] - self.geo.y[a]).powi(2);
                if d < best_d {
                    best_d = d;
                    best = Some(a);
                }
            }
            let Some(b) = best else { continue };
            if seq.last() == Some(&b) {
                *run.last_mut().unwrap() += 1;
            } else {
                seq.push(b);
                run.push(1);
            }
        }
        let m = seq.len();
        (0..m).filter(|&i| run[i] >= 2 || i == 0 || i == m - 1).filter_map(|i| char::from_u32(self.alphabet[seq[i]])).collect()
    }

    /// Learns the user's swiping habit from a swipe of `word`.
    pub fn observe(&mut self, xs: &[f32], ys: &[f32], word: &str, weight: f32) {
        if let Some(letters) = self.fold(word) {
            let mut style = self.style;
            style.observe(xs, ys, &letters, &self.geo, weight);
            self.style = style;
        }
    }

    /// True when the word starts and ends near where the swipe did (used to tell a correction is about this swipe).
    pub fn plausible(&self, xs: &[f32], ys: &[f32], word: &str) -> bool {
        let Some(l) = self.fold(word) else { return false };
        let n = xs.len().min(ys.len());
        if n < 3 {
            return false;
        }
        let near = 1.5 * self.geo.key_w;
        let close = |a: u8, x: f32, y: f32| self.geo.has(a as usize) && dist(x, y, self.geo.x[a as usize], self.geo.y[a as usize]) <= near;
        close(l[0], xs[0], ys[0]) && close(*l.last().unwrap(), xs[n - 1], ys[n - 1])
    }
}

fn resample_into<const N: usize>(xs: &[f32], ys: &[f32], cum: &[f32], pts: usize, total: f32, ox: &mut [f32; N], oy: &mut [f32; N]) {
    let mut seg = 0;
    for k in 0..N {
        let target = total * k as f32 / (N - 1) as f32;
        while seg < pts - 2 && cum[seg + 1] < target {
            seg += 1;
        }
        let seg_len = cum[seg + 1] - cum[seg];
        let t = if seg_len > 0.0 { ((target - cum[seg]) / seg_len).clamp(0.0, 1.0) } else { 0.0 };
        ox[k] = xs[seg] + (xs[seg + 1] - xs[seg]) * t;
        oy[k] = ys[seg] + (ys[seg + 1] - ys[seg]) * t;
    }
}

fn dist(ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt()
}
