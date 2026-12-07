# LeanType glide engine

Swipe typing no longer needs Google's `libjni_latinimegoogle.so`. The decoder is Wisp's Rust engine (banded DTW, letter-visit
check, personal swipe style, word-before context) fed by a three-phase search over a memory-mapped trie (Glissando's idea).

| Phase | What | Keeps |
|---|---|---|
| 0 | Trie walk: only words whose letters the swipe passes **in order**, starting/ending near the finger's down/up points, with a fitting length. Wisp's cheap bound (edges + length - frequency) | best 500 |
| 1 | Monotonic letter-to-path alignment on a 48-point path | best 100 |
| 2 | Wisp exact scorer (visit check + DTW + frequency + personal boost + context) | top 10 |

If nothing fits, it retries with wider limits, then with the order of letters ignored.

## Pieces
- `leantype-glide/glide-core` : `dict.rs` (the `.lgd` format, builder, mmap reader), `engine.rs` (decoder), `leantype-dictc` (compiler CLI).
- `leantype-glide/glide-jni`  : `libleantype_glide.so`, built by Gradle (`buildLeanGlide`) with `cargo-ndk`. Without cargo-ndk the APK still builds, without the engine.
- `app/.../latin/glide/`     : `LeanGlideNative` (JNI), `LeanGlide` (dictionary lifecycle, layout, learning). Hooked in `DictionaryFacilitatorImpl.getSuggestionResults` and `JniUtils`.
- `tools/dict/`              : dictionary tools (below).

## Dictionary
`files/glide/<locale>.lgd` (yours, e.g. `en_US.lgd`) wins; otherwise `<locale>.auto.lgd` is built on the device from the main dictionary
on the first swipe (background thread, ~1 s) and refreshed every 14 days. User dictionary and learned words become swipeable and favoured.
Copy a compiled file to `/sdcard/Android/data/<app id>/files/glide/` (or `adb push`), then switch language/keyboard once.

## Compile a word list
```sh
# Python (Termux, no Rust needed)
python3 tools/dict/lgd.py --words tools/dict/data/en_US.words.tsv --bigrams tools/dict/data/en_US.bigrams.tsv --bigram-ranks --out en_US.lgd --check
# Rust
cd leantype-glide && cargo build --release -p glide-core --bin leantype-dictc
./target/release/leantype-dictc --words en.tsv --bigrams en.bigrams.tsv --out en_US.lgd
# make the TSV from other sources
python3 tools/dict/build_wordlist.py combined|text|freq INPUT out/en
```
Words: `word<TAB>0-255` (raw counts are scaled logarithmically). Bigrams: `previous<TAB>next<TAB>frequency` (`--bigram-ranks`: rank, 0 = best).
Format spec: header of `tools/dict/lgd.py`. Python and Rust compilers write the same format.

## Check accuracy (no Android needed)
`python3 tools/dict/glide_ref.py` runs Wisp's synthetic-swipe gate against a Python mirror of the decoder (`TRIALS=500` for more).
100 swipes each, en_US: careful 93% top-1 / 98% top-3, normal 87% / 99%, sloppy 74% / 95% (Wisp's own gate: 93/99, 89/98, 75/90). ~700 words reached per swipe
instead of a scan of thousands, ~7k trie steps.
Rust tests: `cd leantype-glide && cargo test --release`.

## Licence
GPL-3.0. Decoder logic from Wisp (GPL-3.0) and Glissando (GPL-3.0-or-later); the sample word list is Wisp's `en_US.tsv` (see its sources).
