// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.latin.glide

import android.content.Context
import helium314.keyboard.keyboard.Keyboard
import helium314.keyboard.latin.DictionaryFacilitator
import helium314.keyboard.latin.dictionary.WordConsumer
import helium314.keyboard.latin.utils.Log
import java.io.BufferedWriter
import java.io.File
import java.lang.ref.WeakReference
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Glide typing with the Rust engine (Wisp's decoder over a Glissando-style trie search, see leantype-glide/).
 *
 * The swipe dictionary is `files/glide/<locale>.lgd` (compiled with tools/dict or `leantype-dictc`, takes precedence) or
 * `<locale>.auto.lgd`, which is built here from the main dictionary on a background thread the first time a language is swiped
 * and refreshed every [AUTO_MAX_AGE_DAYS] days. It is memory-mapped, never loaded into the heap.
 */
object LeanGlide {
    private const val TAG = "LeanGlide"
    private const val AUTO_MAX_AGE_DAYS = 14L
    private const val MIN_AUTO_WORDS = 1000
    private const val RETRY_MS = 30_000L
    private const val PERSONAL_REFRESH_MS = 10 * 60_000L
    private const val EXTRA_BASE_PROB = 90
    private const val EXTRA_POINTS = 50

    class Hit(val word: String, val cost: Float, val fit: Float, val prob: Int)

    private class Layout(val codes: IntArray, val xs: FloatArray, val ys: FloatArray, val kw: Float, val kh: Float)

    private val lock = Any()
    private val worker = Executors.newSingleThreadExecutor { r -> Thread(r, "leantype-glide-build").also { it.isDaemon = true; it.priority = Thread.MIN_PRIORITY } }
    private val building = AtomicBoolean(false)

    // guarded by lock
    private var handle = 0L
    private var handleTag: String? = null
    private var keyboardRef: WeakReference<Keyboard>? = null
    private var geometryOk = false
    private var nextAttempt = 0L
    private var personalStamp = 0L
    private var observed = 0
    private var lastX = IntArray(0)
    private var lastY = IntArray(0)
    private var lastN = 0

    val available: Boolean get() = LeanGlideNative.loaded

    private fun dir(context: Context) = File(context.filesDir, "glide").also { it.mkdirs() }

    /** Decodes a swipe. Null when the engine is not ready (still building, wrong keyboard page, library missing): the caller falls back. */
    fun decode(context: Context, facilitator: DictionaryFacilitator, locale: Locale, keyboard: Keyboard,
               xs: IntArray, ys: IntArray, n: Int, previous: String?): List<Hit>? {
        if (!LeanGlideNative.loaded || n < 2) return null
        val tag = locale.toString().ifEmpty { "und" }
        synchronized(lock) {
            if (handle == 0L || handleTag != tag) {
                scheduleBuild(context, facilitator, tag, keyboard)
                return null
            }
            if (keyboardRef?.get() !== keyboard) {
                val l = layoutOf(keyboard) ?: return null.also { geometryOk = false }
                geometryOk = LeanGlideNative.setLayout(handle, l.codes, l.xs, l.ys, l.kw, l.kh)
                keyboardRef = WeakReference(keyboard)
            }
            if (!geometryOk) return null
            val now = System.currentTimeMillis()
            if (now - personalStamp > PERSONAL_REFRESH_MS) { personalStamp = now; pushPersonal(facilitator) }
            lastX = xs.copyOf(n); lastY = ys.copyOf(n); lastN = n
            val text = LeanGlideNative.decode(handle, lastX, lastY, n, previous.orEmpty())
            return text.lineSequence().filter { it.isNotEmpty() }.mapNotNull {
                val f = it.split('\t')
                if (f.size < 4) null else Hit(f[0], f[1].toFloat(), f[2].toFloat(), f[3].toInt())
            }.toList()
        }
    }

    /** The swipe just made turned out to be [word]: learn how this person swipes. [strong]: picked or corrected by the user. */
    fun learn(context: Context, word: String, strong: Boolean) {
        synchronized(lock) {
            if (handle == 0L || lastN < 3) return
            LeanGlideNative.observe(handle, lastX, lastY, lastN, word, if (strong) 1f else 0.2f)
            if (++observed >= 10) saveStyle(context)
        }
    }

    fun flush(context: Context) { synchronized(lock) { if (handle != 0L && observed > 0) saveStyle(context) } }

    private fun saveStyle(context: Context) {
        observed = 0
        try {
            val f = File(dir(context), "style.txt")
            val tmp = File(f.path + ".tmp")
            tmp.writeText(LeanGlideNative.style(handle, null))
            if (!tmp.renameTo(f)) { f.delete(); tmp.renameTo(f) }
        } catch (e: Exception) { Log.w(TAG, "could not save swipe style", e) }
    }

    private fun pushPersonal(facilitator: DictionaryFacilitator) {
        try {
            val extras = StringBuilder(); val boosts = StringBuilder()
            facilitator.forEachPersonalWord(WordConsumer { w, f ->
                if (w.indexOf('\t') >= 0 || w.indexOf('\n') >= 0) return@WordConsumer
                val points = f.coerceIn(0, 255) * EXTRA_POINTS / 255
                extras.append(w).append('\t').append(EXTRA_BASE_PROB + points).append('\n')
                boosts.append(w).append('\t').append(points).append('\n')
            })
            LeanGlideNative.setPersonal(handle, extras.append('\n').append(boosts).toString())
        } catch (e: Exception) { Log.w(TAG, "could not set personal words", e) }
    }

    private fun layoutOf(kb: Keyboard): Layout? {
        val byLetter = sortedMapOf<Int, helium314.keyboard.keyboard.Key>()
        for (k in kb.sortedKeys) {
            val c = k.code
            if (c > 0 && Character.isLetter(c)) byLetter.putIfAbsent(Character.toLowerCase(c), k)
        }
        if (byLetter.size < 20) return null // symbols page, emoji, number pad
        val codes = byLetter.keys.toIntArray()
        val xs = FloatArray(codes.size) { byLetter[codes[it]]!!.let { k -> k.x + k.width / 2f } }
        val ys = FloatArray(codes.size) { byLetter[codes[it]]!!.let { k -> k.y + k.height / 2f } }
        return Layout(codes, xs, ys, kb.mMostCommonKeyWidth.toFloat(), kb.mMostCommonKeyHeight.toFloat())
    }

    private fun scheduleBuild(context: Context, facilitator: DictionaryFacilitator, tag: String, keyboard: Keyboard) {
        val now = System.currentTimeMillis()
        if (now < nextAttempt || !building.compareAndSet(false, true)) return
        nextAttempt = now + RETRY_MS
        val layout = layoutOf(keyboard)
        val app = context.applicationContext
        worker.execute {
            try {
                if (layout == null) return@execute
                val path = ensureDictionary(app, facilitator, tag) ?: return@execute
                val h = LeanGlideNative.open(path.absolutePath, layout.codes, layout.xs, layout.ys, layout.kw, layout.kh)
                if (h == 0L) { Log.w(TAG, "could not open $path"); if (path.name.endsWith(".auto.lgd")) path.delete(); return@execute }
                File(dir(app), "style.txt").takeIf { it.isFile }?.let { LeanGlideNative.style(h, it.readText()) }
                synchronized(lock) {
                    if (handle != 0L) LeanGlideNative.free(handle)
                    handle = h; handleTag = tag; keyboardRef = null; personalStamp = 0L
                }
            } catch (t: Throwable) {
                Log.w(TAG, "building the swipe dictionary failed", t)
            } finally { building.set(false) }
        }
    }

    /** The user's compiled dictionary if there is one, else the auto-built one (made or refreshed from the main dictionary). */
    private fun ensureDictionary(context: Context, facilitator: DictionaryFacilitator, tag: String): File? {
        val d = dir(context)
        val user = File(d, "$tag.lgd")
        if (user.isFile) return user
        val auto = File(d, "$tag.auto.lgd")
        val fresh = auto.isFile && System.currentTimeMillis() - auto.lastModified() < AUTO_MAX_AGE_DAYS * 86_400_000L
        if (fresh) return auto
        val tsv = File(context.cacheDir, "glide_words_$tag.tsv")
        var count = 0
        tsv.bufferedWriter().use { w: BufferedWriter ->
            facilitator.forEachMainDictionaryWord(WordConsumer { word, freq ->
                if (freq > 0 && word.indexOf('\t') < 0 && word.indexOf('\n') < 0) { w.write(word); w.write("\t"); w.write(freq.toString()); w.write("\n"); count++ }
            })
        }
        try {
            if (count < MIN_AUTO_WORDS) return auto.takeIf { it.isFile } // main dictionary not loaded yet: keep the old one or try again later
            val r = LeanGlideNative.compile(tsv.absolutePath, "", false, auto.absolutePath)
            if (!r.startsWith("OK")) { Log.w(TAG, "compile: $r"); return auto.takeIf { it.isFile } }
            return auto
        } finally { tsv.delete() }
    }
}
