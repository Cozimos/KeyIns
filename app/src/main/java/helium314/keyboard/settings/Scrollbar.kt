// SPDX-License-Identifier: GPL-3.0-only
package helium314.keyboard.settings

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp

/** A thin scroll thumb at the right edge of a lazy list (shown only when the list is longer than the screen). */
fun Modifier.verticalScrollbar(state: LazyListState, color: Color): Modifier = drawWithContent {
    drawContent()
    val info = state.layoutInfo
    val total = info.totalItemsCount
    val visible = info.visibleItemsInfo.size
    if (total > 0 && visible in 1 until total) {
        val thumb = (size.height * visible / total).coerceAtLeast(24.dp.toPx())
        val top = (size.height - thumb) * state.firstVisibleItemIndex / (total - visible).coerceAtLeast(1)
        drawRoundRect(color, Offset(size.width - 6.dp.toPx(), top), Size(4.dp.toPx(), thumb), CornerRadius(2.dp.toPx()))
    }
}
