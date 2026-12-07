//! `leantype-dictc`: compiles a word list into a LeanType swipe dictionary (.lgd).
//!
//!   leantype-dictc --words en.tsv [--bigrams en.bigrams.tsv [--bigram-ranks]] --out en_US.lgd
//!
//! words:   `word TAB frequency` (0-255, or raw counts, which are scaled logarithmically)
//! bigrams: `previous TAB next TAB frequency` (or rank, 0 = best follower, with --bigram-ranks)

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut words, mut bigrams, mut out, mut ranks) = (None, None, None, false);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--words" => { i += 1; words = args.get(i).cloned(); }
            "--bigrams" => { i += 1; bigrams = args.get(i).cloned(); }
            "--out" => { i += 1; out = args.get(i).cloned(); }
            "--bigram-ranks" => ranks = true,
            _ => { eprintln!("unknown argument {}", args[i]); std::process::exit(2); }
        }
        i += 1;
    }
    let (Some(words), Some(out)) = (words, out) else {
        eprintln!("usage: leantype-dictc --words WORDS.tsv [--bigrams PAIRS.tsv [--bigram-ranks]] --out OUT.lgd");
        std::process::exit(2);
    };
    match glide_core::dict::compile_files(Path::new(&words), bigrams.as_deref().map(Path::new), ranks, Path::new(&out)) {
        Ok(s) => println!("{out}: {} words, {} nodes, {} bigrams, {} bytes", s.words, s.nodes, s.bigrams, s.bytes),
        Err(e) => { eprintln!("error: {e}"); std::process::exit(1); }
    }
}
