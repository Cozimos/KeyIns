//! JNI marshalling only; the logic lives in `glide-core`. A `Glide` lives behind a `jlong` handle owned by Kotlin's
//! `LeanGlideNative`. Kotlin serialises all calls on one handle. Every call is wrapped so a Rust panic returns an empty
//! result instead of killing the keyboard.

use glide_core::dict::{merge_files, Dict};
use glide_core::engine::{Geometry, Glide, Style, MAX_POINTS};
use glide_core::suggest::{frequency, next_words, suggest, Sug};
use jni::objects::{JClass, JFloatArray, JIntArray, JString};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::JNIEnv;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

fn text(env: &mut JNIEnv, s: &JString) -> String {
    if s.is_null() {
        return String::new();
    }
    env.get_string(s).map(|s| s.into()).unwrap_or_default()
}

fn ints(env: &JNIEnv, a: &JIntArray) -> Vec<i32> {
    let n = env.get_array_length(a).unwrap_or(0) as usize;
    let mut v = vec![0; n];
    let _ = env.get_int_array_region(a, 0, &mut v);
    v
}

fn floats(env: &JNIEnv, a: &JFloatArray) -> Vec<f32> {
    let n = env.get_array_length(a).unwrap_or(0) as usize;
    let mut v = vec![0.0; n];
    let _ = env.get_float_array_region(a, 0, &mut v);
    v
}

/// The first `n` integer points as floats; a trace longer than the decoder takes is thinned evenly, keeping both ends.
fn points(env: &JNIEnv, xs: &JIntArray, ys: &JIntArray, n: jint) -> (Vec<f32>, Vec<f32>) {
    let (x, y) = (ints(env, xs), ints(env, ys));
    let n = (n.max(0) as usize).min(x.len()).min(y.len());
    if n <= MAX_POINTS {
        return (x[..n].iter().map(|v| *v as f32).collect(), y[..n].iter().map(|v| *v as f32).collect());
    }
    let (mut ox, mut oy) = (Vec::with_capacity(MAX_POINTS), Vec::with_capacity(MAX_POINTS));
    for k in 0..MAX_POINTS {
        let i = k * (n - 1) / (MAX_POINTS - 1);
        ox.push(x[i] as f32);
        oy.push(y[i] as f32);
    }
    (ox, oy)
}

fn glide<'a>(h: jlong) -> Option<&'a mut Glide> {
    if h == 0 { None } else { Some(unsafe { &mut *(h as *mut Glide) }) }
}

fn layout(env: &JNIEnv, codes: &JIntArray, xs: &JFloatArray, ys: &JFloatArray, kw: f32, kh: f32) -> Option<(Vec<u32>, Geometry)> {
    let alphabet: Vec<u32> = ints(env, codes).into_iter().map(|c| c as u32).collect();
    let (x, y) = (floats(env, xs), floats(env, ys));
    if alphabet.is_empty() || alphabet.len() != x.len() || x.len() != y.len() || alphabet.len() >= 255 {
        return None;
    }
    Some((alphabet, Geometry::new(x, y, kw, kh)))
}

fn jstr<'a>(env: &mut JNIEnv<'a>, s: String) -> JString<'a> {
    env.new_string(s).unwrap_or_else(|_| unsafe { JString::from_raw(std::ptr::null_mut()) })
}

/// Adds the words of a `word TAB probability` file to the dictionary at `old` (empty: none) and writes `out`.
/// Returns "OK words nodes bytes" or "ERR message".
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_merge<'a>(
    mut env: JNIEnv<'a>, _c: JClass, old: JString, words: JString, out: JString,
) -> JString<'a> {
    let (o, w, p) = (text(&mut env, &old), text(&mut env, &words), text(&mut env, &out));
    let s = guard("ERR internal error".to_string(), || {
        match merge_files(if o.is_empty() { None } else { Some(Path::new(&o)) }, Path::new(&w), Path::new(&p)) {
            Ok(s) => format!("OK {} {} {}", s.words, s.nodes, s.bytes),
            Err(e) => format!("ERR {e}"),
        }
    });
    jstr(&mut env, s)
}

/// Checks every node of a dictionary file once. "OK words nodes bytes" or "ERR message".
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_verify<'a>(mut env: JNIEnv<'a>, _c: JClass, path: JString) -> JString<'a> {
    let p = text(&mut env, &path);
    let s = guard("ERR internal error".to_string(), || match Dict::open_validated(Path::new(&p)) {
        Ok(d) => format!("OK {} {} {}", d.word_count(), d.node_count(), d.byte_len()),
        Err(e) => format!("ERR {e}"),
    });
    jstr(&mut env, s)
}

/// Maps the dictionary and creates a decoder; the layout is set by the first swipe. 0 when the file is unusable.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_open(mut env: JNIEnv, _c: JClass, path: JString) -> jlong {
    let p = text(&mut env, &path);
    guard(0, || match Dict::open(Path::new(&p)) {
        Ok(d) => Box::into_raw(Box::new(Glide::new(d, &[], Geometry::new(Vec::new(), Vec::new(), 1.0, 1.0)))) as jlong,
        Err(_) => 0,
    })
}

#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_free(_e: JNIEnv, _c: JClass, h: jlong) {
    if h != 0 {
        guard((), || drop(unsafe { Box::from_raw(h as *mut Glide) }));
    }
}

/// True when every letter has a key on the layout.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_setLayout(
    env: JNIEnv, _c: JClass, h: jlong, codes: JIntArray, xs: JFloatArray, ys: JFloatArray, kw: jfloat, kh: jfloat,
) -> jboolean {
    guard(0, || {
        let Some(g) = glide(h) else { return 0 };
        let Some((alphabet, geo)) = layout(&env, &codes, &xs, &ys, kw, kh) else { return 0 };
        g.set_layout(&alphabet, geo) as jboolean
    })
}

/// Lines `word TAB cost TAB fit TAB prob`, best first. `prev` is the word written just before (empty for none).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_decode<'a>(
    mut env: JNIEnv<'a>, _c: JClass, h: jlong, xs: JIntArray, ys: JIntArray, n: jint, prev: JString,
) -> JString<'a> {
    let prev = text(&mut env, &prev);
    let out = guard(String::new(), || {
        let mut out = String::new();
        if let Some(g) = glide(h) {
            let (x, y) = points(&env, &xs, &ys, n);
            let hits: Vec<_> = g.decode_after(&x, &y, if prev.is_empty() { None } else { Some(prev.as_str()) }).to_vec();
            for hit in hits {
                out.push_str(&format!("{}\t{}\t{}\t{}\n", g.word(hit.id), hit.cost, g.fit(&hit), g.prob(hit.id)));
            }
        }
        out
    });
    jstr(&mut env, out)
}

/// Learns the swiping habit from a swipe of `word` (`weight` about 3 for practice, 0.2 to 1 in ordinary use).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_observe(
    mut env: JNIEnv, _c: JClass, h: jlong, xs: JIntArray, ys: JIntArray, n: jint, word: JString, weight: jfloat,
) {
    let w = text(&mut env, &word);
    guard((), || {
        let Some(g) = glide(h) else { return };
        let (x, y) = points(&env, &xs, &ys, n);
        g.observe(&x, &y, &w, weight);
    })
}

/// The swiping habit as text; with a non-null `set`, replaces it first (an empty string resets it).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_style<'a>(
    mut env: JNIEnv<'a>, _c: JClass, h: jlong, set: JString,
) -> JString<'a> {
    let set_text = if set.is_null() { None } else { Some(text(&mut env, &set)) };
    let out = guard(String::new(), || match glide(h) {
        Some(g) => {
            if let Some(t) = set_text {
                g.style = if t.trim().is_empty() { Style::default() } else { Style::from_text(&t) };
            }
            g.style.to_text()
        }
        None => String::new(),
    });
    jstr(&mut env, out)
}

/// Two blocks parted by a blank line: `word TAB probability points` for personal words, `word TAB points` for favourites.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_setPersonal(mut env: JNIEnv, _c: JClass, h: jlong, t: JString) {
    let t = text(&mut env, &t);
    guard((), || {
        let Some(g) = glide(h) else { return };
        let mut blocks = t.split("\n\n");
        let (extras, boosts) = (blocks.next().unwrap_or(""), blocks.next().unwrap_or(""));
        let parse = |s: &str| -> Vec<(String, i32)> {
            s.lines().filter_map(|l| l.split_once('\t')).filter_map(|(w, p)| Some((w.to_string(), p.trim().parse().ok()?))).collect()
        };
        let boosts: HashMap<String, i32> = parse(boosts).into_iter().collect();
        g.set_personal(&parse(extras), &boosts);
    })
}

/// One personal word, available at once (a new word the user typed or added).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_addPersonal(
    mut env: JNIEnv, _c: JClass, h: jlong, word: JString, prob: jint, boost: jint,
) {
    let w = text(&mut env, &word);
    guard((), || {
        if let Some(g) = glide(h) {
            g.add_personal(&w, prob, boost);
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_removePersonal(mut env: JNIEnv, _c: JClass, h: jlong, word: JString) {
    let w = text(&mut env, &word);
    guard((), || {
        if let Some(g) = glide(h) {
            g.remove_personal(&w);
        }
    })
}

/// What the last decode did: `expansions walked afterPhase0 afterPhase1 attempt truncated`.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_stats<'a>(mut env: JNIEnv<'a>, _c: JClass, h: jlong) -> JString<'a> {
    let s = guard(String::new(), || {
        glide(h).map_or(String::new(), |g| {
            let s = g.stats;
            format!("{} {} {} {} {} {}", s.expansions, s.walked, s.after_phase0, s.after_phase1, s.attempt, s.truncated as i32)
        })
    });
    jstr(&mut env, s)
}

// ---- typing suggestions: a second, read-only mapping of the same dictionary file ----

fn dict_ref<'a>(h: jlong) -> Option<&'a Dict> {
    if h == 0 { None } else { Some(unsafe { &*(h as *const Dict) }) }
}

fn lines(v: Vec<Sug>) -> String {
    v.iter().map(|s| format!("{}\t{}\t{}\n", s.word, s.score, s.kind)).collect()
}

#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_suggestOpen(mut env: JNIEnv, _c: JClass, path: JString) -> jlong {
    let p = text(&mut env, &path);
    guard(0, || match Dict::open(Path::new(&p)) {
        Ok(d) => Box::into_raw(Box::new(d)) as jlong,
        Err(_) => 0,
    })
}

#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_suggestFree(_e: JNIEnv, _c: JClass, h: jlong) {
    if h != 0 {
        guard((), || drop(unsafe { Box::from_raw(h as *mut Dict) }));
    }
}

/// Probability 0..255 of the word, -1 when absent.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_suggestFrequency(mut env: JNIEnv, _c: JClass, h: jlong, word: JString) -> jint {
    let w = text(&mut env, &word);
    guard(-1, || dict_ref(h).map_or(-1, |d| frequency(d, &w)))
}

/// Lines `word TAB score TAB kind` for the typed prefix or word, best first.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_suggest<'a>(
    mut env: JNIEnv<'a>, _c: JClass, h: jlong, typed: JString, prev: JString, max: jint,
) -> JString<'a> {
    let (t, p) = (text(&mut env, &typed), text(&mut env, &prev));
    let out = guard(String::new(), || match dict_ref(h) {
        Some(d) => lines(suggest(d, &t, if p.is_empty() { None } else { Some(p.as_str()) }, max.max(1) as usize)),
        None => String::new(),
    });
    jstr(&mut env, out)
}

/// Lines `word TAB score TAB kind` of the words that usually follow `prev`.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_suggestNext<'a>(
    mut env: JNIEnv<'a>, _c: JClass, h: jlong, prev: JString, max: jint,
) -> JString<'a> {
    let p = text(&mut env, &prev);
    let out = guard(String::new(), || dict_ref(h).map_or(String::new(), |d| lines(next_words(d, &p, max.max(1) as usize))));
    jstr(&mut env, out)
}
