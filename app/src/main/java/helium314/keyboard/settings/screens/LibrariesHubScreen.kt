// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.settings.screens

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import helium314.keyboard.latin.BuildConfig
import helium314.keyboard.latin.R
import helium314.keyboard.latin.cjk.CjkPluginLoader
import helium314.keyboard.latin.common.Links
import helium314.keyboard.latin.settings.Defaults
import helium314.keyboard.latin.settings.Settings
import helium314.keyboard.latin.sound.SoundPackImporter
import helium314.keyboard.latin.sound.SoundPackUrls
import helium314.keyboard.latin.translation.TranslationLoader
import helium314.keyboard.latin.utils.getActivity
import helium314.keyboard.latin.utils.prefs
import helium314.keyboard.settings.NextScreenIcon
import helium314.keyboard.settings.SearchSettingsScreen
import helium314.keyboard.settings.SettingsActivity
import helium314.keyboard.settings.SettingsDestination
import helium314.keyboard.settings.preferences.Preference
import helium314.keyboard.settings.preferences.PreferenceCategory

@Composable
fun LibrariesHubScreen(
    onClickBack: () -> Unit,
    onClickTranslation: () -> Unit = {},
    onClickAIIntegration: () -> Unit = {},
    onClickSound: () -> Unit = {},
    onClickCjk: () -> Unit = { SettingsDestination.navigateTo(SettingsDestination.Cjk) },
) {
    val context = LocalContext.current
    val prefs = remember { context.prefs() }
    val uriHandler = LocalUriHandler.current

    val b = (context.getActivity() as? SettingsActivity)?.prefChanged?.collectAsState()
    if ((b?.value ?: 0) < 0) {
        // Trigger recomposition on preference changes
    }

    SearchSettingsScreen(
        onClickBack = onClickBack,
        title = stringResource(R.string.plugins_title),
        settings = emptyList(),
    ) {
        Column(
            Modifier
                .verticalScroll(rememberScrollState())
                .padding(vertical = 8.dp)
        ) {
                // Section 1: Active Plugin Engines
                Card(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.surfaceContainer
                    )
                ) {
                    Column {
                        PreferenceCategory(stringResource(R.string.libraries_active_engines_title))

                        // Offline AI Plugin (Only available in offline flavor)
                        val isOfflineAiSupported = BuildConfig.FLAVOR == "offline" &&
                            android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O
                        if (isOfflineAiSupported) {
                            val aiPluginInstalled = helium314.keyboard.latin.ai.OfflineAiLoader.hasPlugin(context)
                            val aiSummary = when {
                                aiPluginInstalled -> {
                                    val version = helium314.keyboard.latin.ai.OfflineAiLoader.getPluginVersion(context)
                                    if (version != null) "${stringResource(R.string.libraries_status_active)} (v$version)"
                                    else stringResource(R.string.libraries_status_active)
                                }
                                else -> stringResource(R.string.libraries_status_not_installed)
                            }
                            Preference(
                                name = stringResource(R.string.load_offline_ai_plugin),
                                description = aiSummary,
                                onClick = onClickAIIntegration,
                                icon = R.drawable.ic_proofread
                            ) { NextScreenIcon() }
                        }

                        // Translation Settings Screen (available for all flavors)
                        val isTranslationSupported = android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.N
                        val translationInstalled = isTranslationSupported && TranslationLoader.hasPlugin(context)
                        val translationSummary = when {
                            !isTranslationSupported -> stringResource(R.string.libraries_requires_android, "7.0+")
                            translationInstalled -> stringResource(R.string.libraries_status_active)
                            else -> stringResource(R.string.libraries_status_not_installed)
                        }
                        Preference(
                            name = stringResource(R.string.translation_settings_title),
                            description = translationSummary,
                            onClick = if (isTranslationSupported) onClickTranslation else ({}),
                            enabled = isTranslationSupported,
                            icon = R.drawable.ic_translate
                        ) { if (isTranslationSupported) NextScreenIcon() }

                        // CJK Input Plugin (Chinese, Japanese, Korean)
                        val cjkInstalled = CjkPluginLoader.hasPlugin(context)
                        val cjkVersion = remember(cjkInstalled) { CjkPluginLoader.getPluginVersion(context) }
                        val cjkSummary = when {
                            cjkInstalled -> {
                                if (cjkVersion != null) "${stringResource(R.string.libraries_status_active)} (v$cjkVersion)"
                                else stringResource(R.string.libraries_status_active)
                            }
                            else -> stringResource(R.string.libraries_status_not_installed)
                        }
                        Preference(
                            name = stringResource(R.string.cjk_settings_title),
                            description = cjkSummary,
                            onClick = onClickCjk,
                            icon = R.drawable.ic_settings_languages
                        ) { NextScreenIcon() }

                        // Keypress Audio & Sound Packs Plugin
                        val currentSoundStyle = prefs.getString(Settings.PREF_KEYPRESS_SOUND_STYLE, Defaults.PREF_KEYPRESS_SOUND_STYLE) ?: Defaults.PREF_KEYPRESS_SOUND_STYLE
                        val soundStyleName = when {
                            currentSoundStyle == SoundPackUrls.SYSTEM_DEFAULT_ID -> stringResource(R.string.prefs_keypress_sound_style_system)
                            else -> SoundPackImporter.getManifest(context, currentSoundStyle)?.name ?: currentSoundStyle
                        }
                        val soundEnabled = prefs.getBoolean(Settings.PREF_SOUND_ON, Defaults.PREF_SOUND_ON)
                        val soundSummary = if (soundEnabled) {
                            "${stringResource(R.string.libraries_status_active)} ($soundStyleName)"
                        } else {
                            stringResource(R.string.physical_keyboard_shortcut_disabled)
                        }
                        Preference(
                            name = stringResource(R.string.sound_packs_title),
                            description = soundSummary,
                            onClick = onClickSound,
                            icon = R.drawable.ic_play_arrow
                        ) { NextScreenIcon() }
                    }
                }

                // Section 2: Storage & Maintenance
                Card(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.surfaceContainer
                    )
                ) {
                    Column {
                        PreferenceCategory(stringResource(R.string.libraries_storage_category_title))

                        Preference(
                            name = stringResource(R.string.libraries_storage_cache_title),
                            description = stringResource(R.string.libraries_storage_cache_desc),
                            onClick = { SettingsDestination.navigateTo(SettingsDestination.Storage) },
                            icon = R.drawable.ic_settings_advanced
                        ) { NextScreenIcon() }
                    }
                }

                // Section 3: Documentation
                Card(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.surfaceContainer
                    )
                ) {
                    Column {
                        PreferenceCategory(stringResource(R.string.libraries_documentation_title))

                        Preference(
                            name = stringResource(R.string.libraries_features_guide_title),
                            description = stringResource(R.string.libraries_features_guide_desc),
                            onClick = { uriHandler.openUri(Links.FEATURES_URL) },
                            icon = R.drawable.ic_settings_about_wiki
                        ) { NextScreenIcon() }
                    }
                }
            }
        }
    }
