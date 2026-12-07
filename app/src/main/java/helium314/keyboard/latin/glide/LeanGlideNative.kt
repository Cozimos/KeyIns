// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.latin.glide

/** JNI side of the LeanType glide engine (Rust, `leantype-glide/`). One handle = one decoder on one memory-mapped dictionary. */
object LeanGlideNative {
    /** False when the library is not in the APK (built without cargo-ndk) or cannot load: glide typing then falls back to the old path. */
    val loaded: Boolean by lazy {
        try { System.loadLibrary("leantype_glide"); true } catch (t: Throwable) { false }
    }

    /** Compiles word list files into a swipe dictionary. Returns "OK words nodes bytes" or "ERR message". */
    @JvmStatic external fun compile(words: String, bigrams: String, ranks: Boolean, out: String): String
    @JvmStatic external fun open(path: String, codes: IntArray, xs: FloatArray, ys: FloatArray, keyW: Float, keyH: Float): Long
    @JvmStatic external fun free(handle: Long)
    @JvmStatic external fun setLayout(handle: Long, codes: IntArray, xs: FloatArray, ys: FloatArray, keyW: Float, keyH: Float): Boolean
    /** Lines `word TAB cost TAB fit TAB prob`, best first. */
    @JvmStatic external fun decode(handle: Long, xs: IntArray, ys: IntArray, n: Int, previous: String): String
    @JvmStatic external fun observe(handle: Long, xs: IntArray, ys: IntArray, n: Int, word: String, weight: Float)
    @JvmStatic external fun style(handle: Long, set: String?): String
    @JvmStatic external fun setPersonal(handle: Long, text: String)
    @JvmStatic external fun stats(handle: Long): String
}
