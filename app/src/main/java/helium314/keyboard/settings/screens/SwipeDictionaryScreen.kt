// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.settings.screens

import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import helium314.keyboard.latin.LatinIME
import helium314.keyboard.latin.glide.LeanGlide
import helium314.keyboard.latin.utils.SubtypeSettings
import helium314.keyboard.latin.utils.locale
import helium314.keyboard.settings.SearchScreen
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.util.Locale

private const val TOP_WORDS = 60

private class Candidate(val word: String, val count: Int) {
    /** 120..255 from how often it was used; merged with what the dictionary already has (new counts double) */
    val prob: Int get() = (120 + count * 3).coerceAtMost(255)
}

/** Dictionary settings: the swipe dictionary of each language: compile, curate (swipe a word away, add the top 60), export, import. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SwipeDictionaryScreen(onClickBack: () -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val locales = remember { SubtypeSettings.getEnabledSubtypes(true).map { it.locale() }.distinctBy { LeanGlide.tagOf(it) } }
    var selected: Locale? by remember { mutableStateOf(locales.firstOrNull()) }
    var refresh by remember { mutableStateOf(0) }
    var busy by remember { mutableStateOf(false) }
    val candidates = remember { mutableStateListOf<Candidate>() }
    val status = remember(selected, refresh) { selected?.let { LeanGlide.status(ctx, it) } }

    fun toast(text: String) = Toast.makeText(ctx, text, Toast.LENGTH_SHORT).show()

    // the most used learned words of this language, not yet judged
    LaunchedEffect(selected, refresh) {
        val loc = selected ?: return@LaunchedEffect
        val words = withContext(Dispatchers.IO) { LatinIME.getInstance()?.getDictionaryFacilitator()?.getLearnedWords().orEmpty() }
        candidates.clear()
        candidates.addAll(words.filter { LeanGlide.tagOf(it.locale) == LeanGlide.tagOf(loc) && it.word.length >= 2 }
            .sortedByDescending { it.count }.take(TOP_WORDS).map { Candidate(it.word, it.count) })
    }

    val exporter = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        val loc = selected
        if (uri != null && loc != null) scope.launch {
            val ok = withContext(Dispatchers.IO) { LeanGlide.exportFile(ctx, loc, uri) }
            toast(if (ok) "Exported" else "Export failed")
        }
    }
    val importer = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val loc = selected
        if (uri != null && loc != null) scope.launch {
            busy = true
            val error = withContext(Dispatchers.IO) { LeanGlide.importFile(ctx, loc, uri) }
            LeanGlide.reload(loc)
            busy = false; refresh++
            toast(error ?: "Imported")
        }
    }

    val rows: List<Any> = listOf(Head) + candidates.toList()
    SearchScreen(
        onClickBack = onClickBack,
        title = { Text("Swipe dictionary", style = MaterialTheme.typography.titleLarge) },
        filteredItems = { term -> rows.filter { it === Head || (it as Candidate).word.startsWith(term, ignoreCase = true) } },
        itemContent = { row ->
            if (row === Head) {
                Column {
                    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        locales.forEach { loc ->
                            FilterChip(selected = loc == selected, onClick = { selected = loc }, label = { Text(loc.getDisplayLanguage(loc).replaceFirstChar { it.titlecase(loc) }) })
                        }
                    }
                    Text(LeanGlide.state(), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 16.dp))
                    Text(
                        when {
                            selected == null -> "No language enabled"
                            status == null -> "No swipe dictionary yet: it is compiled from the keyboard dictionary the first time you swipe."
                            else -> "${status.words} words, ${status.bytes / 1024} KB, ${if (status.bundled) "bundled with the app" else "your own compile"}"
                        },
                        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 16.dp)
                    )
                    ActionRows(
                        busy = busy, canAdd = candidates.isNotEmpty(), count = candidates.size,
                        onCompile = {
                            val loc = selected ?: return@ActionRows
                            scope.launch {
                                busy = true
                                val f = withContext(Dispatchers.IO) {
                                    LatinIME.getInstance()?.getDictionaryFacilitator()?.let { LeanGlide.compileFromMainDictionary(ctx, it, loc) }
                                }
                                LeanGlide.reload(loc); busy = false; refresh++
                                toast(if (f != null) "Compiled: added the keyboard dictionary's words" else "Dictionary not loaded yet, try again")
                            }
                        },
                        onAdd = {
                            val loc = selected ?: return@ActionRows
                            scope.launch {
                                busy = true
                                val tsv = File(ctx.cacheDir, "keyins_curated.tsv")
                                val n = candidates.size
                                val f = withContext(Dispatchers.IO) {
                                    tsv.writeText(candidates.joinToString("") { "${it.word}\t${it.prob}\n" })
                                    LeanGlide.mergeInto(ctx, loc, tsv).also { tsv.delete() }
                                }
                                LeanGlide.reload(loc); busy = false; refresh++
                                toast(if (f != null) "Added $n words" else "Could not add words")
                            }
                        },
                        onExport = { selected?.let { exporter.launch("KeyIns_${LeanGlide.tagOf(it)}.lgd") } },
                        onImport = { importer.launch(arrayOf("*/*")) },
                        onReset = { selected?.let { LeanGlide.resetToBundled(ctx, it); refresh++; toast("Back to the bundled dictionary") } },
                    )
                    Text("Top $TOP_WORDS learned words: swipe a word away to leave it out, then add the rest. Adding never removes words; a word already in the dictionary counts double toward the new value.",
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
                }
            } else {
                val c = row as Candidate
                val state = rememberSwipeToDismissBoxState(confirmValueChange = { v ->
                    if (v != SwipeToDismissBoxValue.Settled) { candidates.remove(c); true } else false
                })
                SwipeToDismissBox(state = state, backgroundContent = {
                    Box(Modifier.fillMaxSize().padding(horizontal = 16.dp), contentAlignment = Alignment.CenterEnd) {
                        Text("Leave out", color = MaterialTheme.colorScheme.error)
                    }
                }) {
                    Surface(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.surface) {
                        Row(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                            Text(c.word, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                            Text("×${c.count}", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }
        }
    )
}

private object Head

@Composable
private fun ActionRows(
    busy: Boolean, canAdd: Boolean, count: Int,
    onCompile: () -> Unit, onAdd: () -> Unit, onExport: () -> Unit, onImport: () -> Unit, onReset: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button(onClick = onAdd, enabled = !busy && canAdd) { Text("Add $count words") }
        OutlinedButton(onClick = onCompile, enabled = !busy) { Text("Compile") }
    }
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedButton(onClick = onExport, enabled = !busy) { Text("Export") }
        OutlinedButton(onClick = onImport, enabled = !busy) { Text("Import") }
        OutlinedButton(onClick = onReset, enabled = !busy) { Text("Reset") }
    }
}
