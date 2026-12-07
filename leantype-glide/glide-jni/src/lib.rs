//! JNI marshalling only; the logic lives in `glide-core`. A `Glide` lives behind a `jlong` handle owned by Kotlin's
//! `LeanGlideNative`. Kotlin serialises all calls on one handle.

use glide_core::dict::{compile_files, Dict};
use glide_core::engine::{Geometry, Glide, Style, MAX_POINTS};
use jni::objects::{JClass, JFloatArray, JIntArray, JString};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::JNIEnv;
use std::collections::HashMap;
use std::path::Path;

fn text(env: &mut JNIEnv, s: &JString) -> String {
    if s.is_null() { return String::new(); }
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

/// Compiles word list files into a dictionary. Returns "OK words nodes bytes" or "ERR message".
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_compile<'a>(
    mut env: JNIEnv<'a>, _c: JClass, words: JString, bigrams: JString, ranks: jboolean, out: JString,
) -> JString<'a> {
    let (w, b, o) = (text(&mut env, &words), text(&mut env, &bigrams), text(&mut env, &out));
    let r = compile_files(Path::new(&w), if b.is_empty() { None } else { Some(Path::new(&b)) }, ranks != 0, Path::new(&o));
    let s = match r {
        Ok(s) => format!("OK {} {} {}", s.words, s.nodes, s.bytes),
        Err(e) => format!("ERR {e}"),
    };
    jstr(&mut env, s)
}

/// Maps the dictionary and creates a decoder on the given layout; 0 when the file is unusable.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_open(
    mut env: JNIEnv, _c: JClass, path: JString, codes: JIntArray, xs: JFloatArray, ys: JFloatArray, kw: jfloat, kh: jfloat,
) -> jlong {
    let p = text(&mut env, &path);
    let Some((alphabet, geo)) = layout(&env, &codes, &xs, &ys, kw, kh) else { return 0 };
    match Dict::open(Path::new(&p)) {
        Ok(d) => Box::into_raw(Box::new(Glide::new(d, &alphabet, geo))) as jlong,
        Err(_) => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_free(_e: JNIEnv, _c: JClass, h: jlong) {
    if h != 0 {
        drop(unsafe { Box::from_raw(h as *mut Glide) });
    }
}

/// True when every letter has a key on the layout.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_setLayout(
    env: JNIEnv, _c: JClass, h: jlong, codes: JIntArray, xs: JFloatArray, ys: JFloatArray, kw: jfloat, kh: jfloat,
) -> jboolean {
    let Some(g) = glide(h) else { return 0 };
    let Some((alphabet, geo)) = layout(&env, &codes, &xs, &ys, kw, kh) else { return 0 };
    g.set_layout(&alphabet, geo) as jboolean
}

/// Lines `word TAB cost TAB fit TAB prob`, best first. `prev` is the word written just before (empty for none).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_decode<'a>(
    mut env: JNIEnv<'a>, _c: JClass, h: jlong, xs: JIntArray, ys: JIntArray, n: jint, prev: JString,
) -> JString<'a> {
    let mut out = String::new();
    let prev = text(&mut env, &prev);
    if let Some(g) = glide(h) {
        let (x, y) = points(&env, &xs, &ys, n);
        let hits: Vec<_> = g.decode_after(&x, &y, if prev.is_empty() { None } else { Some(prev.as_str()) }).to_vec();
        for hit in hits {
            out.push_str(&format!("{}\t{}\t{}\t{}\n", g.word(hit.id), hit.cost, g.fit(&hit), g.prob(hit.id)));
        }
    }
    jstr(&mut env, out)
}

/// Learns the swiping habit from a swipe of `word` (`weight` about 3 for practice, 0.2 to 1 in ordinary use).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_observe(
    mut env: JNIEnv, _c: JClass, h: jlong, xs: JIntArray, ys: JIntArray, n: jint, word: JString, weight: jfloat,
) {
    let Some(g) = glide(h) else { return };
    let (x, y) = points(&env, &xs, &ys, n);
    let w = text(&mut env, &word);
    g.observe(&x, &y, &w, weight);
}

/// The swiping habit as text; with a non-null `set`, replaces it first (an empty string resets it).
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_style<'a>(
    mut env: JNIEnv<'a>, _c: JClass, h: jlong, set: JString,
) -> JString<'a> {
    let mut out = String::new();
    if let Some(g) = glide(h) {
        if !set.is_null() {
            let t = text(&mut env, &set);
            g.style = if t.trim().is_empty() { Style::default() } else { Style::from_text(&t) };
        }
        out = g.style.to_text();
    }
    jstr(&mut env, out)
}

/// Two blocks parted by a blank line: `word TAB probability points` for personal words, `word TAB points` for favourites.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_setPersonal(mut env: JNIEnv, _c: JClass, h: jlong, t: JString) {
    let Some(g) = glide(h) else { return };
    let t = text(&mut env, &t);
    let mut blocks = t.split("\n\n");
    let (extras, boosts) = (blocks.next().unwrap_or(""), blocks.next().unwrap_or(""));
    let parse = |s: &str| -> Vec<(String, i32)> {
        s.lines().filter_map(|l| l.split_once('\t')).filter_map(|(w, p)| Some((w.to_string(), p.trim().parse().ok()?))).collect()
    };
    let boosts: HashMap<String, i32> = parse(boosts).into_iter().collect();
    g.set_personal(&parse(extras), &boosts);
}

/// What the last decode did: `expansions walked afterPhase0 afterPhase1 attempt truncated`.
#[no_mangle]
pub extern "system" fn Java_helium314_keyboard_latin_glide_LeanGlideNative_stats<'a>(mut env: JNIEnv<'a>, _c: JClass, h: jlong) -> JString<'a> {
    let s = glide(h).map_or(String::new(), |g| {
        let s = g.stats;
        format!("{} {} {} {} {} {}", s.expansions, s.walked, s.after_phase0, s.after_phase1, s.attempt, s.truncated as i32)
    });
    jstr(&mut env, s)
}
