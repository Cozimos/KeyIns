//! Swipes drawn through key centres decode to their word; the trie walk finds what the old bucket scan would.

use glide_core::dict::{Builder, Dict};
use glide_core::engine::{Geometry, Glide};

const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
const OFFS: [f32; 3] = [0.0, 0.5, 1.5];
const KW: f32 = 106.0;

fn geometry() -> (Vec<u32>, Geometry) {
    let alphabet: Vec<u32> = ('a'..='z').map(|c| c as u32).collect();
    let (mut x, mut y) = (vec![f32::NAN; 26], vec![f32::NAN; 26]);
    for (r, row) in ROWS.iter().enumerate() {
        for (i, ch) in row.chars().enumerate() {
            let a = (ch as u8 - b'a') as usize;
            x[a] = 8.0 + KW * (OFFS[r] + i as f32 + 0.5);
            y[a] = 82.0 + 140.0 * r as f32;
        }
    }
    (alphabet, Geometry::new(x, y, KW, 140.0))
}

fn engine(words: &[(&str, u8)]) -> Glide {
    let mut b = Builder::new();
    for (w, p) in words {
        b.add_word(w, *p);
    }
    b.add_bigram("the", "weather", 9);
    let (alphabet, geo) = geometry();
    Glide::new(Dict::from_bytes(b.build().unwrap()).unwrap(), &alphabet, geo)
}

/// A trace through the key centres of `word`, a point every ~12 px.
fn trace(g: &Glide, word: &str) -> (Vec<f32>, Vec<f32>) {
    let keys = g.fold(word).unwrap();
    let mut pts: Vec<(f32, f32)> = Vec::new();
    let mut prev = u8::MAX;
    for k in keys {
        if k != prev {
            pts.push((g.geo.x[k as usize], g.geo.y[k as usize]));
            prev = k;
        }
    }
    let (mut xs, mut ys) = (vec![pts[0].0], vec![pts[0].1]);
    for w in pts.windows(2) {
        let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        let steps = ((d / 12.0) as usize).max(1);
        for s in 1..=steps {
            let t = s as f32 / steps as f32;
            xs.push(w[0].0 + (w[1].0 - w[0].0) * t);
            ys.push(w[0].1 + (w[1].1 - w[0].1) * t);
        }
    }
    (xs, ys)
}

const WORDS: &[(&str, u8)] = &[
    ("hello", 200), ("help", 180), ("hell", 150), ("jello", 40), ("world", 190), ("would", 200), ("weather", 150), ("whether", 140),
    ("the", 255), ("tie", 120), ("then", 200), ("there", 210), ("were", 130), ("we're", 120), ("cafe", 100), ("café", 90), ("quick", 150), ("quack", 60),
];

#[test]
fn exact_paths_decode_to_their_word() {
    let mut g = engine(WORDS);
    for w in ["hello", "world", "quick", "weather", "there"] {
        let (xs, ys) = trace(&g, w);
        let hits = g.decode(&xs, &ys).to_vec();
        assert!(!hits.is_empty(), "{w}: no hits");
        assert_eq!(g.word(hits[0].id), w, "{w}");
    }
}

#[test]
fn walk_prunes_instead_of_scanning() {
    let mut g = engine(WORDS);
    let (xs, ys) = trace(&g, "hello");
    g.decode(&xs, &ys);
    assert!(!g.stats.truncated);
    assert!(g.stats.walked >= 1 && (g.stats.walked as usize) < WORDS.len());
}

#[test]
fn same_swipe_spellings_are_deduplicated_but_apostrophes_kept() {
    let mut g = engine(WORDS);
    let (xs, ys) = trace(&g, "cafe");
    let words: Vec<String> = g.decode(&xs, &ys).to_vec().iter().map(|h| g.word(h.id).to_string()).collect();
    assert_eq!(words.iter().filter(|w| *w == "cafe" || *w == "café").count(), 1, "{words:?}");
    let (xs, ys) = trace(&g, "were");
    let words: Vec<String> = g.decode(&xs, &ys).to_vec().iter().map(|h| g.word(h.id).to_string()).collect();
    assert!(words.contains(&"were".to_string()) && words.contains(&"we're".to_string()), "{words:?}");
}

#[test]
fn the_word_before_breaks_a_tie() {
    let mut g = engine(WORDS);
    let (xs, ys) = trace(&g, "weather");
    // "whether" sits a key from "weather"; after "the" the listed follower wins by the context bonus
    let hits = g.decode_after(&xs, &ys, Some("the")).to_vec();
    assert_eq!(g.word(hits[0].id), "weather");
}

#[test]
fn a_tap_decodes_to_nothing() {
    let mut g = engine(WORDS);
    assert!(g.decode(&[100.0, 101.0], &[100.0, 100.0]).is_empty());
}

#[test]
fn a_new_word_is_swipeable_at_once_and_can_be_removed() {
    let mut g = engine(WORDS);
    g.add_personal("quill", 140, 20); // not in the dictionary
    let (xs, ys) = trace(&g, "quill");
    let hits = g.decode(&xs, &ys).to_vec();
    assert_eq!(g.word(hits[0].id), "quill");
    g.remove_personal("quill");
    let hits = g.decode(&xs, &ys).to_vec();
    assert!(hits.iter().all(|h| g.word(h.id) != "quill"));
}

#[test]
fn words_added_before_the_layout_is_known_wait_for_it() {
    let mut b = Builder::new();
    b.add_word("hello", 200);
    let mut g = Glide::new(Dict::from_bytes(b.build().unwrap()).unwrap(), &[], Geometry::new(Vec::new(), Vec::new(), 1.0, 1.0));
    g.add_personal("quill", 140, 20);
    assert!(g.decode(&[0.0, 300.0], &[0.0, 0.0]).is_empty()); // no layout yet: nothing, and no crash
    let (alphabet, geo) = geometry();
    assert!(g.set_layout(&alphabet, geo));
    let (xs, ys) = trace(&g, "quill");
    let hits = g.decode(&xs, &ys).to_vec();
    assert_eq!(g.word(hits[0].id), "quill");
}
