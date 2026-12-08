// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.settings.preferences

import android.content.Context
import helium314.keyboard.latin.glide.LeanGlideNative

/** The KeyIns glide engine ships in the APK; there is no library to install any more. */
@Suppress("UNUSED_PARAMETER")
fun isGestureLibInstalled(context: Context): Boolean = LeanGlideNative.loaded
