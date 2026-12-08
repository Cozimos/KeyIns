// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.latin.glide

/** JNI side of the KeyIns glide engine (Rust, `leantype-glide/`). One handle = one decoder on one memory-mapped dictionary. */
object LeanGlideNative {
    /** False when the library is not in the APK (built without cargo-ndk) or cannot load: glide typing is then off. */
    val loaded: Boolean by lazy {
        try { System.loadLibrary("leantype_glide"); true } catch (t: Throwable) { false }
    }

    /** Adds the `word TAB probability` lines of [words] to the dictionary at [old] ("" for none), writes [out]. "OK words nodes bytes" or "ERR ...". */
    @JvmStatic external fun merge(old: String, words: String, out: String): String
    /** Checks every node of a dictionary file once. "OK words nodes bytes" or "ERR ...". */
    @JvmStatic external fun verify(path: String): String
    /** Maps the dictionary (header check only; [verify] new files first). The layout is set by [setLayout] before the first decode. */
    @JvmStatic external fun open(path: String): Long
    @JvmStatic external fun free(handle: Long)
    @JvmStatic external fun setLayout(handle: Long, codes: IntArray, xs: FloatArray, ys: FloatArray, keyW: Float, keyH: Float): Boolean
    /** Lines `word TAB cost TAB fit TAB prob`, best first. */
    @JvmStatic external fun decode(handle: Long, xs: IntArray, ys: IntArray, n: Int, previous: String): String
    @JvmStatic external fun observe(handle: Long, xs: IntArray, ys: IntArray, n: Int, word: String, weight: Float)
    @JvmStatic external fun style(handle: Long, set: String?): String
    @JvmStatic external fun setPersonal(handle: Long, text: String)
    @JvmStatic external fun addPersonal(handle: Long, word: String, prob: Int, boost: Int)
    @JvmStatic external fun removePersonal(handle: Long, word: String)
    @JvmStatic external fun stats(handle: Long): String
}
