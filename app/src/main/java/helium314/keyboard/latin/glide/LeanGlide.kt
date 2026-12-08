// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.latin.glide

import android.content.Context
import android.net.Uri
import helium314.keyboard.keyboard.Key
import helium314.keyboard.keyboard.Keyboard
import helium314.keyboard.latin.BuildConfig
import helium314.keyboard.latin.DictionaryFacilitator
import helium314.keyboard.latin.utils.Log
import java.io.File
import java.lang.ref.WeakReference
import java.util.Locale
import java.util.concurrent.Executors

/**
 * Glide typing with the Rust engine (Wisp's decoder over a Glissando-style trie search, see leantype-glide/).
 *
 * The swipe dictionary is a precompiled, memory-mapped `.lgd` per language in `files/KeyIns/glide/`: the one bundled in the APK
 * (`assets/glide/<lang>.lgd`) or the user's own (imported, or grown with "Add words" in the dictionary settings). It is opened in the
 * background when the dictionaries are loaded, so the first swipe is already served. Nothing rebuilds it behind the user's back;
 * a language with no `.lgd` at all is compiled once from its main dictionary. New words are an overlay in the engine ([addWord]).
 */
object LeanGlide {
    private const val TAG = "KeyIns.glide"
    const val STORAGE = "KeyIns"
    private const val MIN_COMPILE_WORDS = 1000
    private const val EXTRA_BASE_PROB = 90
    private const val EXTRA_POINTS = 50

    class Hit(val word: String, val cost: Float, val fit: Float, val prob: Int)
    class Status(val words: Int, val bytes: Long, val bundled: Boolean)

    private class Layout(val codes: IntArray, val xs: FloatArray, val ys: FloatArray, val kw: Float, val kh: Float)

    private val lock = Any()
    private val worker = Executors.newSingleThreadExecutor { r -> Thread(r, "KeyIns-glide").also { it.isDaemon = true; it.priority = Thread.MIN_PRIORITY } }

    // guarded by lock
    private var handle = 0L
    private var handleTag: String? = null
    private var opening: String? = null
    private var keyboardRef: WeakReference<Keyboard>? = null
    private var geometryOk = false
    private var observed = 0
    private var lastX = IntArray(0)
    private var lastY = IntArray(0)
    private var lastN = 0

    val available: Boolean get() = LeanGlideNative.loaded

    @Volatile private var lastError: String? = null

    /** What the typing dictionary did the last time it was opened, for the dictionary settings. */
    @Volatile var typingNote: String = "typing: not loaded yet"

    /** One line saying what the engine is doing, for the dictionary settings: why swiping might not work. */
    fun state(): String = when {
        !LeanGlideNative.loaded -> "Engine library missing from this build: ${LeanGlideNative.loadError}"
        lastError != null -> "Error: $lastError"
        synchronized(lock) { handle != 0L } -> "Engine ready (${synchronized(lock) { handleTag }})"
        else -> "Engine not open yet: no swipe dictionary for this language"
    } + "\n" + typingNote

    /** The language a dictionary file is named after: "en_US", "id" (Android still reports Indonesian as "in"). */
    fun tagOf(locale: Locale): String {
        val lang = when (locale.language) { "in" -> "id"; "iw" -> "he"; "ji" -> "yi"; else -> locale.language }.ifEmpty { "und" }
        return if (locale.country.isEmpty()) lang else "${lang}_${locale.country}"
    }

    private fun candidates(tag: String) = listOfNotNull(tag, tag.substringBefore('_').takeIf { it != tag })

    private fun dir(context: Context) = File(context.filesDir, "$STORAGE/glide").also { it.mkdirs() }
    private fun file(context: Context, tag: String) = File(dir(context), "$tag.lgd")
    private fun marker(f: File) = File(f.path + ".ok")

    /** The dictionary file for a language: its own, else the language alone ("en" for "en_GB"). */
    fun existingFile(context: Context, locale: Locale): File? =
        candidates(tagOf(locale)).map { file(context, it) }.firstOrNull { it.isFile }

    fun status(context: Context, locale: Locale): Status? {
        val f = existingFile(context, locale) ?: return null
        val words = readMarker(f)["words"]?.toIntOrNull() ?: 0
        return Status(words, f.length(), readMarker(f)["origin"] != "user")
    }

    private fun readMarker(f: File): Map<String, String> = try {
        marker(f).readLines().mapNotNull { l -> l.split('=', limit = 2).takeIf { it.size == 2 }?.let { it[0] to it[1] } }.toMap()
    } catch (e: Exception) { emptyMap() }

    private fun writeMarker(f: File, origin: String, words: Int) {
        marker(f).writeText("origin=$origin\nversion=${BuildConfig.VERSION_CODE}\nlen=${f.length()}\nwords=$words\n")
    }

    /** Makes sure the language has a verified dictionary file (copied from the APK on first run) and opens it. Runs on a background thread. */
    fun warmUp(context: Context, facilitator: DictionaryFacilitator, locale: Locale) {
        if (!LeanGlideNative.loaded) return
        val tag = tagOf(locale)
        synchronized(lock) {
            if (handleTag == tag && handle != 0L || opening == tag) return
            opening = tag
        }
        val app = context.applicationContext
        worker.execute {
            try {
                val f = prepare(app, facilitator, locale) ?: return@execute
                val h = LeanGlideNative.open(f.absolutePath)
                if (h == 0L) { lastError = "could not open ${f.name}"; Log.w(TAG, "could not open $f"); f.delete(); marker(f).delete(); return@execute }
                File(dir(app), "style.txt").takeIf { it.isFile }?.let { LeanGlideNative.style(h, it.readText()) }
                pushLearned(h, facilitator, locale)
                synchronized(lock) {
                    if (handle != 0L) LeanGlideNative.free(handle)
                    handle = h; handleTag = tag; keyboardRef = null
                }
                lastError = null
            } catch (t: Throwable) {
                lastError = "${t.javaClass.simpleName}: ${t.message}"
                Log.w(TAG, "opening the swipe dictionary failed", t)
            } finally { synchronized(lock) { opening = null } }
        }
    }

    /** Picks, copies and verifies the file to open. Synchronised: the swipe engine and the typing dictionary both come here at start. */
    @Synchronized
    private fun prepare(context: Context, facilitator: DictionaryFacilitator?, locale: Locale): File? {
        val tag = tagOf(locale)
        var f = existingFile(context, locale)
        val bundled = candidates(tag).firstOrNull { name ->
            try { context.assets.open("glide/$name.lgd").close(); true } catch (e: Exception) { false }
        }
        val info = f?.let { readMarker(it) }.orEmpty()
        val needsCopy = bundled != null && (f == null || (info["origin"] == "bundled" && info["version"] != BuildConfig.VERSION_CODE.toString()))
        if (needsCopy) {
            val target = file(context, bundled!!)
            val tmp = File(target.path + ".tmp")
            context.assets.open("glide/$bundled.lgd").use { i -> tmp.outputStream().use { o -> i.copyTo(o, 64 * 1024) } }
            if (!tmp.renameTo(target)) { target.delete(); tmp.renameTo(target) }
            marker(target).delete()
            f = target
        }
        if (f == null && facilitator != null) f = compileFromMainDictionary(context, facilitator, locale) // a language nobody curated yet: once, then it is yours
        if (f == null) return null
        if (readMarker(f)["len"] != f.length().toString()) { // new file: check every node once, then trust it
            val r = LeanGlideNative.verify(f.absolutePath)
            if (!r.startsWith("OK")) { Log.w(TAG, "$f: $r"); f.delete(); marker(f).delete(); return null }
            writeMarker(f, if (needsCopy) "bundled" else readMarker(f)["origin"] ?: "user", r.split(' ')[1].toInt())
        }
        return f
    }

    /** The language's checked dictionary file, copied from the APK if needed (for typing suggestions). Null when there is none. */
    fun fileFor(context: Context, locale: Locale): File? = try {
        prepare(context.applicationContext, null, locale)
    } catch (t: Throwable) { lastError = "${t.javaClass.simpleName}: ${t.message}"; null }

    /** Writes every word of the language's main dictionary as `word TAB probability` and adds it to the swipe dictionary (made if absent). */
    fun compileFromMainDictionary(context: Context, facilitator: DictionaryFacilitator, locale: Locale): File? {
        val tsv = File(context.cacheDir, "keyins_words.tsv")
        var count = 0
        tsv.bufferedWriter().use { w ->
            facilitator.forEachMainDictionaryWord(helium314.keyboard.latin.dictionary.WordConsumer { word, freq ->
                if (freq > 0 && word.indexOf('\t') < 0 && word.indexOf('\n') < 0) { w.write(word); w.write("\t"); w.write(freq.toString()); w.write("\n"); count++ }
            })
        }
        try {
            if (count < MIN_COMPILE_WORDS) return null // main dictionary not loaded (yet)
            return mergeInto(context, locale, tsv)
        } finally { tsv.delete() }
    }

    /** Adds the `word TAB probability` lines of [words] to the language's dictionary (words in both: the new probability counts double). Null on failure. */
    fun mergeInto(context: Context, locale: Locale, words: File): File? {
        val f = existingFile(context, locale) ?: file(context, tagOf(locale))
        val r = LeanGlideNative.merge(if (f.isFile) f.absolutePath else "", words.absolutePath, f.absolutePath)
        if (!r.startsWith("OK")) { Log.w(TAG, "merge: $r"); return null }
        writeMarker(f, "user", r.split(' ')[1].toInt())
        return f
    }

    /** Replaces the language's dictionary with a file picked by the user, after checking it. Returns an error text or null. */
    fun importFile(context: Context, locale: Locale, uri: Uri): String? {
        val tmp = File(dir(context), "import.tmp")
        try {
            context.contentResolver.openInputStream(uri)?.use { i -> tmp.outputStream().use { o -> i.copyTo(o, 64 * 1024) } } ?: return "cannot read file"
            val r = LeanGlideNative.verify(tmp.absolutePath)
            if (!r.startsWith("OK")) return r.removePrefix("ERR ")
            val target = existingFile(context, locale) ?: file(context, tagOf(locale))
            if (!tmp.renameTo(target)) { target.delete(); tmp.renameTo(target) }
            writeMarker(target, "user", r.split(' ')[1].toInt())
            return null
        } finally { tmp.delete() }
    }

    fun exportFile(context: Context, locale: Locale, uri: Uri): Boolean {
        val f = existingFile(context, locale) ?: return false
        return try {
            context.contentResolver.openOutputStream(uri)?.use { o -> f.inputStream().use { it.copyTo(o, 64 * 1024) } } != null
        } catch (e: Exception) { false }
    }

    /** Goes back to the dictionary bundled in the APK (deletes the user's file). */
    fun resetToBundled(context: Context, locale: Locale) {
        existingFile(context, locale)?.let { it.delete(); marker(it).delete() }
        reload(locale)
    }

    /** Makes the engine open the language's file again (after a merge, import or reset). */
    fun reload(locale: Locale) = synchronized(lock) {
        if (handleTag == tagOf(locale)) { if (handle != 0L) LeanGlideNative.free(handle); handle = 0L; handleTag = null; keyboardRef = null }
    }

    /** Decodes a swipe. Null when the engine is not ready (still opening, symbols page, library missing). */
    fun decode(context: Context, facilitator: DictionaryFacilitator, locale: Locale, keyboard: Keyboard,
               xs: IntArray, ys: IntArray, n: Int, previous: String?): List<Hit>? {
        if (!LeanGlideNative.loaded || n < 2) return null
        synchronized(lock) {
            if (handle == 0L || handleTag != tagOf(locale)) {
                warmUp(context, facilitator, locale)
                return null
            }
            if (keyboardRef?.get() !== keyboard) {
                val l = layoutOf(keyboard)
                if (l == null) { geometryOk = false; return null }
                geometryOk = LeanGlideNative.setLayout(handle, l.codes, l.xs, l.ys, l.kw, l.kh)
                keyboardRef = WeakReference(keyboard)
            }
            if (!geometryOk) return null
            lastX = xs.copyOf(n); lastY = ys.copyOf(n); lastN = n
            val text = LeanGlideNative.decode(handle, lastX, lastY, n, previous.orEmpty())
            return text.lineSequence().filter { it.isNotEmpty() }.mapNotNull {
                val f = it.split('\t')
                if (f.size < 4) null else Hit(f[0], f[1].toFloat(), f[2].toFloat(), f[3].toInt())
            }.toList()
        }
    }

    /** A word was learned or added: swipeable at once, no dictionary rebuild. */
    fun addWord(word: String, count: Int = 1) {
        synchronized(lock) {
            if (handle == 0L || word.length < 2) return
            val points = (count.coerceAtLeast(1) * 5).coerceAtMost(EXTRA_POINTS)
            LeanGlideNative.addPersonal(handle, word, EXTRA_BASE_PROB + points, points)
        }
    }

    fun removeWord(word: String) { synchronized(lock) { if (handle != 0L) LeanGlideNative.removePersonal(handle, word) } }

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

    /** The learned words, once, through the facilitator's own (thread-safe) accessor; later ones arrive one by one through [addWord]. */
    private fun pushLearned(h: Long, facilitator: DictionaryFacilitator, locale: Locale) {
        try {
            val extras = StringBuilder(); val boosts = StringBuilder()
            for (w in facilitator.getLearnedWords()) {
                if (w.locale != locale || w.word.indexOf('\t') >= 0 || w.word.indexOf('\n') >= 0) continue
                val points = (w.count.coerceAtLeast(1) * 5).coerceAtMost(EXTRA_POINTS)
                extras.append(w.word).append('\t').append(EXTRA_BASE_PROB + points).append('\n')
                boosts.append(w.word).append('\t').append(points).append('\n')
            }
            LeanGlideNative.setPersonal(h, extras.append('\n').append(boosts).toString())
        } catch (e: Exception) { Log.w(TAG, "could not set learned words", e) }
    }

    private fun layoutOf(kb: Keyboard): Layout? {
        val byLetter = sortedMapOf<Int, Key>()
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
}
