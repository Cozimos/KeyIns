/*
 * Copyright (C) 2012 The Android Open Source Project
 * modified
 * SPDX-License-Identifier: Apache-2.0 AND GPL-3.0-only
 */

package helium314.keyboard.latin.utils

import android.annotation.SuppressLint
import helium314.keyboard.latin.glide.LeanGlideNative

/** Loads the native libraries: the dictionary library, and the KeyIns glide engine, the only swipe decoder. */
@SuppressLint("PrivateApi")
object JniUtils {
    private const val TAG = "JniUtils"
    const val JNI_LIB_NAME = "jni_latinime"

    /** Glide typing is possible: the Rust engine is in the APK. */
    var sHaveGestureLib: Boolean = false

    var sHaveNativeGestureLib: Boolean = false

    init {
        try {
            System.loadLibrary(JNI_LIB_NAME)
        } catch (ul: UnsatisfiedLinkError) {
            Log.w(TAG, "Could not load native library $JNI_LIB_NAME", ul)
        }
        sHaveGestureLib = LeanGlideNative.loaded
        sHaveNativeGestureLib = sHaveGestureLib
    }

    fun loadNativeLibrary() {
        // Ensures the static initializer is called
    }
}
