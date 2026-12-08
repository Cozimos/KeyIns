# KeyIns glide engine

Swipe typing is decoded only by the Rust engine in `leantype-glide/` (no Google library, no fallback). Wisp's decoder (banded DTW,
letter-visit check, personal swipe style, word-before context) is fed by a three-phase search over a memory-mapped trie
(Glissando's idea): 0 trie walk (letters passed in order, endpoints, length; best 500) -> 1 monotonic alignment (best 100) ->
2 Wisp exact scorer (top 10). If nothing fits it retries with wider limits, then with letter order ignored.

## Dictionary model
- **Main dictionary** = one precompiled `.lgd` per language, memory-mapped, never rebuilt by the app. `assets/glide/en.lgd` is bundled; it is
  copied once to `files/KeyIns/glide/` and checked once (marker `.lgd.ok`). A later APK replaces it only if you never changed it.
- **Opened at startup**: when the dictionaries load (`DictionaryFacilitatorImpl.resetDictionaries` -> `LeanGlide.warmUp`), on a background thread. The first swipe is served.
- **New words** are an overlay inside the engine (`addPersonal`/`removePersonal`), added when a word is learned; the file is not touched.
- A language with **no** `.lgd` (e.g. Indonesian until you bundle one) is compiled once from its keyboard dictionary on first use, then it is yours.

## Dictionary settings -> Swipe dictionary
Language chips; status; **Compile** (adds the keyboard dictionary's words), the **top 60 learned words** (swipe a word away to leave it out,
**Add N words** merges the rest, never removing anything; a word in both gets `(old + 2*new)/3`, the new compile counts double),
**Export** a `.lgd`, **Import** one (checked first), **Reset** to the bundled one. Scrollbar on every long settings list.
To ship a curated dictionary: export, copy to `app/src/main/assets/glide/<lang>.lgd`, rebuild.

## Tools (no Android needed)
```sh
python3 tools/dict/lgd.py --words w.tsv [--bigrams b.tsv [--bigram-ranks]] --out en.lgd --check      # Termux friendly
cd leantype-glide && cargo build --release -p glide-core --bin leantype-dictc                          # same format
python3 tools/dict/build_wordlist.py combined|text|freq INPUT out/en                                   # make the TSV
python3 tools/dict/glide_ref.py                                                                        # accuracy gate, Python mirror
cd leantype-glide && cargo test --release
```
Storage and APK names use `KeyIns` (`files/KeyIns/`, `N-KeyIns_<version>-<flavor>-<type>.apk`); the application id is unchanged so updates still install over the old app.
GPL-3.0; decoder logic from Wisp and Glissando.
