// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.latin.glide

import android.content.Context
import helium314.keyboard.latin.NgramContext
import helium314.keyboard.latin.SuggestedWords.SuggestedWordInfo
import helium314.keyboard.latin.common.ComposedData
import helium314.keyboard.latin.dictionary.Dictionary
import helium314.keyboard.latin.settings.SettingsValuesForSuggestion
import java.util.Locale
import java.util.concurrent.locks.ReentrantReadWriteLock
import kotlin.concurrent.read
import kotlin.concurrent.write

/**
 * The keyboard's main dictionary for typing, read from the same `.lgd` the swipe engine uses (Rust): completions, corrections,
 * next-word prediction and word validity. Nothing is downloaded. Suggestions start with the second letter typed.
 */
class LgdDictionary private constructor(locale: Locale, private var handle: Long) : Dictionary(TYPE_MAIN, locale) {
    private val lock = ReentrantReadWriteLock()

    override fun getSuggestions(
        composedData: ComposedData, ngramContext: NgramContext, proximityInfoHandle: Long,
        settingsValuesForSuggestion: SettingsValuesForSuggestion, sessionId: Int, weightForLocale: Float,
        inOutWeightOfLangModelVsSpatialModel: FloatArray?
    ): ArrayList<SuggestedWordInfo>? {
        if (composedData.mIsBatchMode) return null // swipe is the glide engine's job
        val typed = composedData.mTypedWord
        val prev = if (ngramContext.isNthPrevWordBeginningOfSentence(1)) "" else ngramContext.getNthPrevWord(1)?.toString().orEmpty()
        val text = lock.read {
            if (handle == 0L) return null
            when {
                typed.isEmpty() -> LeanGlideNative.suggestNext(handle, prev, MAX_NEXT)
                typed.codePointCount(0, typed.length) < 2 -> "" // one letter: too early to suggest
                else -> LeanGlideNative.suggest(handle, typed, prev, MAX_TYPED)
            }
        }
        if (text.isEmpty()) return null
        val out = ArrayList<SuggestedWordInfo>()
        for (line in text.lineSequence()) {
            val f = line.split('\t')
            if (f.size < 3) continue
            val kind = when (f[2]) {
                "0" -> SuggestedWordInfo.KIND_TYPED
                "1" -> SuggestedWordInfo.KIND_CORRECTION
                "2" -> SuggestedWordInfo.KIND_COMPLETION
                else -> SuggestedWordInfo.KIND_PREDICTION
            }
            out.add(SuggestedWordInfo(f[0], "", (f[1].toInt() * weightForLocale).toInt(), kind, this,
                SuggestedWordInfo.NOT_AN_INDEX, SuggestedWordInfo.NOT_A_CONFIDENCE))
        }
        return out
    }

    override fun isInDictionary(word: String): Boolean = getFrequency(word) >= 0

    override fun isValidWord(word: String): Boolean = isInDictionary(word)

    override fun getFrequency(word: String): Int =
        lock.read { if (handle == 0L) NOT_A_PROBABILITY else LeanGlideNative.suggestFrequency(handle, word) }

    override fun getMaxFrequencyOfExactMatches(word: String): Int = getFrequency(word)

    override fun close() {
        lock.write { if (handle != 0L) LeanGlideNative.suggestFree(handle); handle = 0L }
    }

    companion object {
        private const val MAX_TYPED = 12
        private const val MAX_NEXT = 8

        /** The language's swipe dictionary opened for typing, or null when there is none (or the library is missing). */
        fun open(context: Context, locale: Locale): LgdDictionary? {
            if (!LeanGlideNative.loaded) { LeanGlide.typingNote = "typing: library missing: ${LeanGlideNative.loadError}"; return null }
            val file = LeanGlide.fileFor(context, locale)
            if (file == null) { LeanGlide.typingNote = "typing: no dictionary for ${LeanGlide.tagOf(locale)}"; return null }
            val h = LeanGlideNative.suggestOpen(file.absolutePath)
            if (h == 0L) { LeanGlide.typingNote = "typing: could not open ${file.name}"; return null }
            LeanGlide.typingNote = "typing: ready (${LeanGlide.tagOf(locale)})"
            return LgdDictionary(locale, h)
        }
    }
}
