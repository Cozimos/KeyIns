// SPDX-License-Identifier: GPL-3.0-only

package helium314.keyboard.latin

import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.text.InputType
import android.text.TextUtils
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import androidx.core.view.isGone
import helium314.keyboard.compat.ClipboardManagerCompat
import helium314.keyboard.event.HapticEvent
import helium314.keyboard.keyboard.internal.keyboard_parser.floris.KeyCode
import helium314.keyboard.latin.common.ColorType
import helium314.keyboard.latin.common.isValidNumber
import helium314.keyboard.latin.database.ClipboardDao
import helium314.keyboard.latin.databinding.ClipboardSuggestionBinding
import helium314.keyboard.latin.utils.InputTypeUtils
import helium314.keyboard.latin.utils.ToolbarKey
import android.os.Handler
import android.os.Looper
import kotlin.concurrent.thread
import helium314.keyboard.latin.utils.ExecutorUtils
import helium314.keyboard.latin.utils.prefs

class ClipboardHistoryManager(
        private val latinIME: LatinIME
) : ClipboardManager.OnPrimaryClipChangedListener {

    private lateinit var clipboardManager: ClipboardManager
    // Cache the main-thread Handler. ClipboardHistoryManager is a
    // singleton scoped to the IME service, so a single Handler bound
    // to the main Looper is fine for the whole process. This avoids
    // allocating a fresh Handler on every postDelayed().
    private val mainHandler = Handler(Looper.getMainLooper())
    private var clipboardSuggestionView: View? = null
    private var _clipboardDao: ClipboardDao? = null
    private var clipboardDao: ClipboardDao?
        get() {
            if (_clipboardDao == null || _clipboardDao?.isClosed == true) {
                _clipboardDao = ClipboardDao.getInstance(latinIME)
            }
            return _clipboardDao
        }
        set(value) {
            _clipboardDao = value
        }
    private var dontShowCurrentSuggestion: Boolean = false
    // ponytail: track last clip state to avoid resetting dismiss state on duplicate events
    private var lastPrimaryClipText: String? = null
    private var lastPrimaryClipUri: String? = null
    private var lastPrimaryClipTimestamp: Long = 0L
    private var isListening = false


    fun stopListening() {
        try {
            if (::clipboardManager.isInitialized) {
                clipboardManager.removePrimaryClipChangedListener(this)
            }
        } catch (e: Exception) {
            // Ignore
        }
        isListening = false
    }

    /** Registers or removes the clip change listener to match the setting, which can change while the service runs. */
    private fun updateListener() {
        val enabled = latinIME.prefs().getBoolean(helium314.keyboard.latin.settings.Settings.PREF_ENABLE_CLIPBOARD_LISTENER,
            helium314.keyboard.latin.settings.Defaults.PREF_ENABLE_CLIPBOARD_LISTENER)
        if (enabled == isListening) return
        if (enabled) {
            clipboardManager.addPrimaryClipChangedListener(this)
            isListening = true
        } else {
            stopListening()
        }
    }

    fun onCreate() {
        clipboardManager = latinIME.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        updateListener()
        clipboardDao = ClipboardDao.getInstance(latinIME)
        // ponytail: initialize last clip state
        try {
            val clipData = clipboardManager.primaryClip
            if (clipData != null && clipData.itemCount > 0) {
                lastPrimaryClipText = clipData.getItemAt(0)?.coerceToText(latinIME)?.toString()
                lastPrimaryClipUri = clipData.getItemAt(0)?.uri?.toString()
                lastPrimaryClipTimestamp = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) clipData.description.timestamp else 0L
            }
        } catch (e: Exception) {
            // Ignore
        }
        if (latinIME.mSettings.current.mClipboardHistoryEnabled)
            ExecutorUtils.getBackgroundExecutor(ExecutorUtils.KEYBOARD).execute { fetchPrimaryClip() }
        ExecutorUtils.getBackgroundExecutor(ExecutorUtils.KEYBOARD).execute { cleanUpImageCache() }
    }

    fun onStartInputView() {
        updateListener()
        val clipData = try {
            clipboardManager.primaryClip
        } catch (e: Exception) {
            null
        }
        val currentText = if (clipData != null && clipData.itemCount > 0) {
            clipData.getItemAt(0)?.coerceToText(latinIME)?.toString()
        } else {
            null
        }
        val lastDismissedClipboard = latinIME.prefs().getString("last_dismissed_clipboard_text", "")
        if (!currentText.isNullOrEmpty() && currentText != lastDismissedClipboard && currentText != lastPrimaryClipText) {
            dontShowCurrentSuggestion = false
        }
    }

    fun onFinishInputView() {
        mainHandler.removeCallbacksAndMessages(null)
    }

    fun onWindowHidden() {
        mainHandler.removeCallbacksAndMessages(null)
    }

    private fun cleanUpImageCache() {
        try {
            val cacheDir = java.io.File(latinIME.cacheDir, "clipboard_images")
            if (!cacheDir.exists()) return
            
            val validUris = clipboardDao?.getClips()?.mapNotNull { it.imageUri }?.toSet() ?: emptySet()
            
            cacheDir.listFiles()?.forEach { file ->
                if (!validUris.contains(file.absolutePath)) {
                    file.delete()
                }
            }
        } catch (e: Exception) {
            helium314.keyboard.latin.utils.Log.e("ClipboardHistoryManager", "Failed to clean up image cache: " + e.message)
        }
    }

    fun onDestroy() {
        stopListening()
        mainHandler.removeCallbacksAndMessages(null)
        ClipboardDao.closeInstance()
    }

    override fun onPrimaryClipChanged() {
        // Read clipboard content if history or suggestion setting is enabled
        if (latinIME.mSettings.current.mClipboardHistoryEnabled || latinIME.mSettings.current.mSuggestClipboardContent) {
            // ponytail: ignore duplicate events where clipboard contents didn't actually change
            val clipData = try {
                clipboardManager.primaryClip
            } catch (e: Exception) {
                helium314.keyboard.latin.utils.Log.w("ClipboardHistoryManager", "can't read clip on change: ${e.message}")
                null
            }
            // some systems deny clipboard access while the keyboard is hidden, then such clips can't be added to history (#911)
            if (clipData == null)
                helium314.keyboard.latin.utils.Log.w("ClipboardHistoryManager", "clip changed, but no readable clip")
            val currentText = if (clipData != null && clipData.itemCount > 0) {
                clipData.getItemAt(0)?.coerceToText(latinIME)?.toString()
            } else {
                null
            }
            val currentUri = if (clipData != null && clipData.itemCount > 0) {
                clipData.getItemAt(0)?.uri?.toString()
            } else {
                null
            }
            val currentTimestamp = if (clipData != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                clipData.description.timestamp
            } else {
                0L
            }

            val hasChanged = currentText != lastPrimaryClipText
                    || currentUri != lastPrimaryClipUri
                    || (currentTimestamp != 0L && currentTimestamp != lastPrimaryClipTimestamp)

            if (hasChanged) {
                lastPrimaryClipText = currentText
                lastPrimaryClipUri = currentUri
                lastPrimaryClipTimestamp = currentTimestamp
                dontShowCurrentSuggestion = false
                val prefs = latinIME.prefs()
                prefs.edit().remove("last_dismissed_clipboard_text").apply()

                // Immediately update suggestion strip on UI thread without waiting for background DB I/O
                mainHandler.post {
                    if (latinIME.isInputViewShown) {
                        latinIME.tryShowClipboardSuggestion()
                    }
                }

                if (latinIME.mSettings.current.mClipboardHistoryEnabled) {
                    ExecutorUtils.getBackgroundExecutor(ExecutorUtils.KEYBOARD).execute {
                        fetchPrimaryClip()
                    }
                }
            }
        }
    }

    private fun fetchPrimaryClip() {
        val clipData = try {
            clipboardManager.primaryClip
        } catch (e: Exception) {
            null
        }
        
        if (clipData == null || clipData.itemCount == 0) return
        
        var hasText = clipData.description?.hasMimeType("text/*") == true || clipData.description?.hasMimeType("text/plain") == true || clipData.description?.hasMimeType("text/html") == true
        var hasImage = clipData.description?.hasMimeType("image/*") == true
        
        if (!hasImage && clipData.itemCount > 0) {
            val uri = clipData.getItemAt(0)?.uri
            if (uri != null) {
                val type = latinIME.contentResolver.getType(uri)
                if (type?.startsWith("image/") == true) {
                    hasImage = true
                }
            }
        }
        
        if (!hasText && !hasImage) return
        
        clipData.getItemAt(0)?.let { clipItem ->
            val timeStamp = ClipboardManagerCompat.getClipTimestamp(clipData)
            var content = ""
            var imageUri: String? = null
            
            if (hasImage && clipItem.uri != null) {
                // Determine mime type and copy to local cache
                imageUri = cacheImage(clipItem.uri)
                if (imageUri != null) {
                    content = "[Image]"
                }
            }
            if (hasText && imageUri == null) {
                content = clipItem.coerceToText(latinIME)?.toString() ?: ""
            }
            
            if (TextUtils.isEmpty(content) && imageUri == null) return
            // passwords (marked as sensitive by the copying app) and one-time codes are not kept in the history
            if (latinIME.mSettings.current.mClipboardSkipSensitive && imageUri == null
                && isSensitiveForHistory(clipData.description, content)) return
            clipboardDao?.addClip(timeStamp, false, content, imageUri)
        }
    }

    private fun cacheImage(uri: android.net.Uri): String? {
        try {
            val resolver = latinIME.contentResolver
            val cacheDir = java.io.File(latinIME.cacheDir, "clipboard_images")
            if (!cacheDir.exists()) cacheDir.mkdirs()
            
            val md = java.security.MessageDigest.getInstance("MD5")
            val digest = md.digest(uri.toString().toByteArray())
            val hash = digest.joinToString("") { "%02x".format(it) }
            val file = java.io.File(cacheDir, "img_${hash}.jpg")
            if (file.exists() && file.length() > 0) {
                return file.absolutePath
            }
            
            resolver.openInputStream(uri)?.use { input ->
                val options = android.graphics.BitmapFactory.Options().apply {
                    inJustDecodeBounds = true
                }
                android.graphics.BitmapFactory.decodeStream(input, null, options)
                
                resolver.openInputStream(uri)?.use { actualInput ->
                    val reqWidth = 1024
                    val reqHeight = 1024
                    var inSampleSize = 1
                    if (options.outHeight > reqHeight || options.outWidth > reqWidth) {
                        val halfHeight = options.outHeight / 2
                        val halfWidth = options.outWidth / 2
                        while (halfHeight / inSampleSize >= reqHeight && halfWidth / inSampleSize >= reqWidth) {
                            inSampleSize *= 2
                        }
                    }
                    
                    val decodeOptions = android.graphics.BitmapFactory.Options().apply {
                        this.inSampleSize = inSampleSize
                    }
                    val bitmap = android.graphics.BitmapFactory.decodeStream(actualInput, null, decodeOptions)
                    if (bitmap != null) {
                        file.outputStream().use { output ->
                            bitmap.compress(android.graphics.Bitmap.CompressFormat.JPEG, 80, output)
                        }
                        bitmap.recycle()
                        return file.absolutePath
                    }
                }
            }
            return null
        } catch (e: Exception) {
            return null
        }
    }

    fun toggleClipPinned(id: Long) {
        clipboardDao?.togglePinned(id)
    }

    fun clearHistory() {
        clipboardDao?.clearNonPinned()
        ClipboardManagerCompat.clearPrimaryClip(clipboardManager)
        removeClipboardSuggestion()
    }


    fun canRemove(index: Int) = clipboardDao?.isPinned(index) == false

    fun removeEntry(index: Int): ClipboardHistoryEntry? {
        if (!canRemove(index)) return null
        val entry = clipboardDao?.deleteClipAt(index)
        if (entry != null) {
            try {
                val primaryText = retrieveClipboardContent().toString()
                if (primaryText == entry.text) {
                    ClipboardManagerCompat.clearPrimaryClip(clipboardManager)
                }
            } catch (e: Exception) {
                // Ignore
            }
        }
        return entry
    }

    fun deleteEntryById(id: Long): ClipboardHistoryEntry? {
        val entry = clipboardDao?.deleteClipById(id) ?: return null
        try {
            val primaryText = retrieveClipboardContent().toString()
            if (primaryText == entry.text) {
                ClipboardManagerCompat.clearPrimaryClip(clipboardManager)
            }
        } catch (_: Exception) {}
        return entry
    }

    fun deleteEntries(ids: Collection<Long>): List<ClipboardHistoryEntry> {
        return ids.mapNotNull { deleteEntryById(it) }
    }

    fun setClipsPinned(ids: Collection<Long>, pinned: Boolean) {
        ids.forEach { clipboardDao?.setPinned(it, pinned) }
        sortHistoryEntries()
    }

    fun restoreEntry(entry: ClipboardHistoryEntry) {
        clipboardDao?.restoreClip(entry)
    }

    fun updateClipText(id: Long, newText: String) {
        clipboardDao?.updateClipText(id, newText)
    }

    fun sortHistoryEntries() {
        clipboardDao?.sort()
    }

    // We do not want to update history while user is visualizing it, so we check retention only
    // when history is about to be shown
    fun prepareClipboardHistory() = clipboardDao?.clearOldClips(true)

    fun getHistorySize() = clipboardDao?.count() ?: 0

    fun getClips() = clipboardDao?.getClips() ?: emptyList()

    fun getHistoryEntry(position: Int) = clipboardDao?.getAt(position)

    fun getHistoryEntryContent(id: Long) = clipboardDao?.get(id)

    fun setHistoryChangeListener(listener: ClipboardDao.Listener?) {
        clipboardDao?.listener = listener
    }

    fun retrieveClipboardContent(): CharSequence {
        val clipData = clipboardManager.primaryClip ?: return ""
        if (clipData.itemCount == 0) return ""
        return clipData.getItemAt(0)?.coerceToText(latinIME) ?: ""
    }

    /** Clip marked as sensitive (e.g. by password managers), or a one-time code (4 to 8 digits) */
    private fun isSensitiveForHistory(description: android.content.ClipDescription?, content: String): Boolean =
        ClipboardManagerCompat.getClipSensitivity(description) == true || isOneTimeCode(content)

    private fun isClipSensitive(inputType: Int): Boolean {
        ClipboardManagerCompat.getClipSensitivity(clipboardManager.primaryClip?.description)?.let { return it }
        return InputTypeUtils.isPasswordInputType(inputType)
    }

    fun getClipboardSuggestionView(editorInfo: EditorInfo?, parent: ViewGroup?): View? {
        clipboardSuggestionView = null
        if (dontShowCurrentSuggestion) return null
        if (parent == null) return null

        val suggestText = latinIME.mSettings.current.mSuggestClipboardContent

        // Check text clip availability and timestamp
        val inputType = editorInfo?.inputType ?: InputType.TYPE_NULL
        var textClipContent: CharSequence? = null
        var textClipTimestamp: Long = 0L
        if (suggestText) {
            val clipData = clipboardManager.primaryClip
            if (clipData != null && clipData.itemCount > 0 && clipData.description?.hasMimeType("text/*") != false) {
                val clipItem = clipData.getItemAt(0)
                val timeStamp = ClipboardManagerCompat.getClipTimestamp(clipData)
                if (System.currentTimeMillis() - timeStamp <= RECENT_TIME_MILLIS) {
                    val content = clipItem?.coerceToText(latinIME)
                    val prefs = latinIME.prefs()
                    val lastDismissedText = prefs.getString("last_dismissed_clipboard_text", "")
                    val numberOk = !InputTypeUtils.isNumberInputType(inputType) || content?.isValidNumber() == true
                    if (!TextUtils.isEmpty(content) && content.toString() != lastDismissedText && numberOk) {
                        textClipContent = content
                        textClipTimestamp = timeStamp
                    }
                }
            }
        }


        // Otherwise show text if available
        if (textClipContent != null) {
            val view = buildTextClipboardSuggestionView(textClipContent, inputType, parent)
            clipboardSuggestionView = view
            return view
        }


        return null
    }

    private fun buildTextClipboardSuggestionView(content: CharSequence, inputType: Int, parent: ViewGroup): View {
        val binding = ClipboardSuggestionBinding.inflate(LayoutInflater.from(latinIME), parent, false)
        val textView = binding.clipboardSuggestionText
        latinIME.mSettings.getCustomTypeface()?.let { textView.typeface = it }
        textView.text = (if (isClipSensitive(inputType)) "*".repeat(content.length) else content)
            .take(200) // truncate displayed text for performance reasons
        textView.setOnClickListener {
            dontShowCurrentSuggestion = true
            latinIME.onTextInput(content.toString())
            AudioAndHapticFeedbackManager.getInstance().performHapticAndAudioFeedback(KeyCode.NOT_SPECIFIED, it, HapticEvent.KEY_PRESS)
            // not only hide the view: this also removes the external suggestion from the strip and brings the toolbar back
            removeClipboardSuggestion()
        }
        val closeButton = binding.clipboardSuggestionClose
        closeButton.setImageDrawable(latinIME.mKeyboardSwitcher.keyboard?.mIconsSet?.getIconDrawable(ToolbarKey.CLOSE_HISTORY.name.lowercase()))
        closeButton.setOnClickListener {
            val prefs = latinIME.prefs()
            prefs.edit().putString("last_dismissed_clipboard_text", content.toString()).apply()
            AudioAndHapticFeedbackManager.getInstance().performHapticAndAudioFeedback(KeyCode.NOT_SPECIFIED, it, HapticEvent.KEY_PRESS)
            binding.root.isGone = true
            removeClipboardSuggestion()
        }

        val colors = latinIME.mSettings.current.mColors
        textView.setTextColor(colors.get(ColorType.KEY_TEXT))
        colors.setColor(closeButton, ColorType.REMOVE_SUGGESTION_ICON)

        return binding.root
    }


    private fun removeClipboardSuggestion() {
        dontShowCurrentSuggestion = true
        clipboardSuggestionView?.isGone = true
        clipboardSuggestionView = null
        latinIME.removeExternalSuggestions()
    }

    companion object {
        const val RECENT_TIME_MILLIS = 1 * 60 * 1000L // 1 minute (for clipboard suggestions)
        private val ONE_TIME_CODE = Regex("\\d{4,8}")
        fun isOneTimeCode(text: String) = ONE_TIME_CODE.matches(text.trim())
    }

}
