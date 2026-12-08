//! Typing suggestions from the same `.lgd` trie the swipe engine uses: completions of what is typed, corrections of typos
//! (one or two edits, a key next to the intended one costs half), and the words that usually follow the previous word.
//! Scores follow the keyboard's scale: an exact word is above 1,000,000, a close correction 480,000..820,000.

use crate::dict::{norm_char, Dict};
use std::collections::BinaryHeap;

pub struct Sug {
    pub word: String,
    pub score: i32,
    /// 0 the typed word itself, 1 correction, 2 completion, 8 prediction (the keyboard's SuggestedWordInfo kinds)
    pub kind: u8,
}

const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
const OFFS: [f32; 3] = [0.0, 0.5, 1.5];
const MAX_ROW: usize = 50;
const MAX_DEPTH: usize = 48;

fn key_pos(c: char) -> Option<(f32, f32)> {
    for (r, row) in ROWS.iter().enumerate() {
        if let Some(i) = row.find(c) {
            return Some((OFFS[r] + i as f32, r as f32));
        }
    }
    None
}

/// Neighbouring keys on a QWERTY layout (other layouts just get no discount).
fn adjacent(a: char, b: char) -> bool {
    match (key_pos(a), key_pos(b)) {
        (Some((ax, ay)), Some((bx, by))) => a != b && (ax - bx).abs() <= 1.0 && (ay - by).abs() <= 1.0,
        _ => false,
    }
}

fn loose_key(typed: &str) -> Option<Vec<char>> {
    let q: Vec<char> = typed.trim().chars().map(norm_char).filter(|c| c.is_alphabetic() || *c == '\'' || *c == '-').collect();
    if q.is_empty() || q.len() > 40 || !q.iter().any(|c| c.is_alphabetic()) { None } else { Some(q) }
}

struct Fuzzy<'a> {
    d: &'a Dict,
    q: Vec<char>,
    budget: u8,
    exact: Option<u32>,
    expansions: usize,
    out: Vec<(u32, u8)>,
}

impl<'a> Fuzzy<'a> {
    fn walk(&mut self, id: u32, depth: usize, grand: &[u8; MAX_ROW], parent: &[u8; MAX_ROW], c_prev: char) {
        let n = self.d.node(id);
        if n.count == 0 || depth >= MAX_DEPTH {
            return;
        }
        let qn = self.q.len();
        for cid in n.first..n.first + n.count as u32 {
            self.expansions += 1;
            if self.expansions > 60_000 {
                return;
            }
            let child = self.d.node(cid);
            let c = char::from_u32(child.cp).unwrap_or('\0');
            let mut row = [255u8; MAX_ROW];
            row[0] = ((depth as u32 + 1) * 2).min(255) as u8;
            let mut low = row[0];
            for i in 1..=qn {
                let qi = self.q[i - 1];
                let sub = if qi == c { 0 } else if adjacent(qi, c) { 1 } else { 2 };
                let mut v = parent[i - 1].saturating_add(sub);
                v = v.min(parent[i].saturating_add(2));
                v = v.min(row[i - 1].saturating_add(2));
                if i >= 2 && depth >= 1 && qi == c_prev && self.q[i - 2] == c {
                    v = v.min(grand[i - 2].saturating_add(2));
                }
                row[i] = v;
                low = low.min(v);
            }
            if low > self.budget {
                continue;
            }
            if child.terminal && row[qn] <= self.budget && Some(cid) != self.exact {
                self.out.push((cid, row[qn]));
            }
            self.walk(cid, depth + 1, parent, &row, c);
            if self.expansions > 60_000 {
                return;
            }
        }
    }
}

/// Suggestions for the word being typed, best first. `prev` is the word before it.
pub fn suggest(d: &Dict, typed: &str, prev: Option<&str>, max: usize) -> Vec<Sug> {
    let Some(q) = loose_key(typed) else { return Vec::new() };
    if q.len() < 2 {
        return Vec::new(); // one letter is too little to suggest from
    }
    let key: String = q.iter().collect();
    let exact = d.find(&key);
    let mut cand: Vec<(u32, i32, u8)> = Vec::new();
    if let Some(e) = exact {
        cand.push((e, 1_000_000 + d.node(e).prob as i32 * 1000, 0));
    }
    // completions: best-first by the highest probability below each node, so the first words out are the likeliest
    if let Some(start) = d.descend(&key) {
        let mut heap: BinaryHeap<(u8, u32, bool)> = BinaryHeap::new();
        heap.push((255, start, false));
        let (mut pops, mut got) = (0, 0);
        while let Some((_, id, is_word)) = heap.pop() {
            pops += 1;
            if pops > 6000 || got >= max + 4 {
                break;
            }
            let n = d.node(id);
            if is_word {
                if Some(id) != exact {
                    let extra = d.word_of(id).chars().count().saturating_sub(q.len()).min(10) as i32;
                    cand.push((id, 500_000 + n.prob as i32 * 500 - extra * 5_000, 2));
                    got += 1;
                }
                continue;
            }
            if n.terminal {
                heap.push((n.prob, id, true));
            }
            for cid in n.first..n.first + n.count as u32 {
                if n.count > 0 {
                    heap.push((d.node(cid).max_prob, cid, false));
                }
            }
        }
    }
    // corrections
    {
        let mut f = Fuzzy { d, q: q.clone(), budget: if q.len() <= 3 { 2 } else { 4 }, exact, expansions: 0, out: Vec::new() };
        let mut root = [255u8; MAX_ROW];
        for (i, r) in root.iter_mut().enumerate().take(q.len() + 1) {
            *r = (i * 2) as u8;
        }
        f.walk(0, 0, &root, &root, '\0');
        for (id, cost) in f.out {
            cand.push((id, 100_000 + (5 - cost as i32) * 120_000 + d.node(id).prob as i32 * 600, 1));
        }
    }
    // the word before
    if let Some(p) = prev.and_then(loose_key).and_then(|k| d.find(&k.iter().collect::<String>())) {
        for c in cand.iter_mut() {
            if let Some(r) = d.follower_rank(p, c.0) {
                c.1 += 60_000 - r as i32 * 3_000;
            }
        }
    }
    cand.sort_by(|a, b| b.1.cmp(&a.1));
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (id, score, kind) in cand {
        let word = d.word_of(id).to_string();
        let low = word.to_lowercase();
        if seen.contains(&low) {
            continue;
        }
        seen.push(low);
        out.push(Sug { word, score, kind });
        if out.len() >= max {
            break;
        }
    }
    out
}

/// The likeliest words overall (best-first over the trie, by the highest probability below each node).
fn top_words(d: &Dict, max: usize) -> Vec<u32> {
    let mut heap: BinaryHeap<(u8, u32, bool)> = BinaryHeap::new();
    heap.push((255, 0, false));
    let (mut out, mut pops) = (Vec::new(), 0);
    while let Some((_, id, is_word)) = heap.pop() {
        pops += 1;
        if pops > 4000 || out.len() >= max {
            break;
        }
        if is_word {
            out.push(id);
            continue;
        }
        let n = d.node(id);
        if n.terminal {
            heap.push((n.prob, id, true));
        }
        for cid in n.first..n.first + n.count as u32 {
            if n.count > 0 {
                heap.push((d.node(cid).max_prob, cid, false));
            }
        }
    }
    out
}

/// What to suggest after a space: the words that usually follow `prev` (empty `prev`: start of a sentence), best first,
/// then the most common words, so the strip is never empty.
pub fn next_words(d: &Dict, prev: &str, max: usize) -> Vec<Sug> {
    let mut ids: Vec<u32> = match loose_key(prev).and_then(|k| d.find(&k.iter().collect::<String>())) {
        Some(p) => d.followers(p).into_iter().take(max).collect(),
        None => Vec::new(),
    };
    let listed = ids.len();
    for id in top_words(d, max + listed) {
        if ids.len() >= max {
            break;
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.into_iter()
        .enumerate()
        .map(|(rank, id)| {
            let score = if rank < listed { 500_000 - rank as i32 * 20_000 } else { 300_000 - rank as i32 * 10_000 };
            Sug { word: d.word_of(id).to_string(), score, kind: 8 }
        })
        .collect()
}

/// The word's probability 0..=255 (a case-insensitive match), or -1 when the dictionary does not have it.
pub fn frequency(d: &Dict, word: &str) -> i32 {
    d.find_word(word).map_or(-1, |id| d.node(id).prob as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::Builder;

    fn dict() -> Dict {
        let mut b = Builder::new();
        for (w, p) in [("the", 250u8), ("then", 150), ("there", 140), ("hello", 200), ("help", 180), ("helmet", 60), ("world", 190), ("good", 220)] {
            b.add_word(w, p);
        }
        b.add_bigram("the", "world", 9);
        b.add_bigram("the", "good", 5);
        Dict::from_bytes(b.build().unwrap()).unwrap()
    }

    fn words(v: &[Sug]) -> Vec<&str> {
        v.iter().map(|s| s.word.as_str()).collect()
    }

    #[test]
    fn completes_by_probability() {
        let d = dict();
        let s = suggest(&d, "hel", None, 5);
        assert_eq!(words(&s)[..2], ["hello", "help"]);
        assert!(s.iter().all(|x| x.kind != 0));
    }

    #[test]
    fn one_letter_suggests_nothing() {
        let d = dict();
        assert!(suggest(&d, "h", None, 5).is_empty());
        assert!(!suggest(&d, "he", None, 5).is_empty());
    }

    #[test]
    fn exact_word_comes_first() {
        let d = dict();
        let s = suggest(&d, "the", None, 5);
        assert_eq!((s[0].word.as_str(), s[0].kind), ("the", 0));
    }

    #[test]
    fn fixes_a_swap_a_missing_letter_and_a_neighbour_key() {
        let d = dict();
        assert!(words(&suggest(&d, "teh", None, 5)).contains(&"the"));
        assert!(words(&suggest(&d, "helo", None, 5)).contains(&"hello"));
        assert!(words(&suggest(&d, "wprld", None, 5)).contains(&"world")); // p is next to o
    }

    #[test]
    fn the_word_before_lifts_followers() {
        let d = dict();
        let next = next_words(&d, "the", 5);
        assert_eq!(words(&next)[..2], ["world", "good"]); // listed followers first
        assert_eq!(next.len(), 5); // then the most common words fill the strip
        assert_eq!(words(&next_words(&d, "", 2)), ["the", "good"]); // start of a sentence: the commonest words
        assert_eq!(frequency(&d, "Hello"), 200);
        assert_eq!(frequency(&d, "nope"), -1);
    }
}
