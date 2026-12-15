package oyna.abugeek.mobile

import android.content.Context
import android.os.Build
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

/**
 * The Compose version of the Devices page, behind a flag while it is new.
 *
 * Off by default: the View version stays what people see until this one has
 * been built and checked on devices. Turn it on with the link
 * `oyna://labs/compose?on=1` (and off with `on=0`), for example
 * `adb shell am start -a android.intent.action.VIEW -d "oyna://labs/compose?on=1"`.
 */
object ComposeFlag {
    private const val PREFS = "oyna_labs"
    private const val KEY = "compose_devices"

    fun isOn(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY, false)

    fun set(context: Context, on: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(KEY, on).apply()
    }
}

/** What one card shows; the activity keeps the data and the actions. */
data class DeviceCardUi(
    val id: String,
    val name: String,
    val status: String,
    val known: Boolean,
    val handheld: Boolean,
    val busy: Boolean,
    /** The last still picture of the device's screen, for the person's own devices. */
    val preview: android.graphics.Bitmap? = null,
)

@Composable
fun OynaComposeTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val context = LocalContext.current
    val scheme = when {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
            if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        dark -> darkColorScheme(primary = Color(ConsoleStyle.accent(context)))
        else -> lightColorScheme(primary = Color(ConsoleStyle.accent(context)))
    }
    MaterialTheme(colorScheme = scheme, content = content)
}

/** Your devices first, then nearby ones to add, as an adaptive grid. */
@Composable
fun DevicesGrid(
    yoursTitle: String,
    nearbyTitle: String,
    yours: List<DeviceCardUi>,
    nearby: List<DeviceCardUi>,
    onOpen: (String) -> Unit,
    onMenu: (String) -> Unit,
) {
    LazyVerticalGrid(
        columns = GridCells.Adaptive(minSize = 220.dp),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier.fillMaxSize(),
    ) {
        section(yoursTitle, yours, onOpen, onMenu)
        section(nearbyTitle, nearby, onOpen, onMenu)
    }
}

private fun androidx.compose.foundation.lazy.grid.LazyGridScope.section(
    title: String,
    cards: List<DeviceCardUi>,
    onOpen: (String) -> Unit,
    onMenu: (String) -> Unit,
) {
    if (cards.isEmpty()) return
    item(span = { GridItemSpan(maxLineSpan) }, key = "header:$title") {
        Text(
            text = title,
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier
                .padding(start = 4.dp, top = 16.dp, bottom = 4.dp)
                .semantics { heading() },
        )
    }
    items(cards, key = { it.id }) { card ->
        DeviceCard(card, onOpen = { onOpen(card.id) }, onMenu = { onMenu(card.id) })
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DeviceCard(card: DeviceCardUi, onOpen: () -> Unit, onMenu: () -> Unit) {
    val openLabel = androidx.compose.ui.res.stringResource(R.string.card_action_open)
    val moreLabel = androidx.compose.ui.res.stringResource(R.string.card_action_more)
    val busyLabel = androidx.compose.ui.res.stringResource(R.string.card_state_busy)
    // One TalkBack stop per card: its name and status are read together, a
    // double tap opens it, and the long-press menu is a named action rather
    // than a gesture someone using TalkBack has to guess.
    val clicks = Modifier
        .fillMaxWidth()
        .combinedClickable(
            onClick = onOpen,
            onLongClick = onMenu,
            onClickLabel = openLabel,
            onLongClickLabel = moreLabel,
        )
        .semantics(mergeDescendants = true) {
            customActions = listOf(
                androidx.compose.ui.semantics.CustomAccessibilityAction(moreLabel) {
                    onMenu()
                    true
                },
            )
            if (card.busy) stateDescription = busyLabel
        }
    val body: @Composable () -> Unit = { CardBody(card) }
    if (card.known) {
        ElevatedCard(modifier = clicks) { body() }
    } else {
        OutlinedCard(modifier = clicks, colors = CardDefaults.outlinedCardColors()) { body() }
    }
}

@Composable
private fun CardBody(card: DeviceCardUi) {
    val accent = MaterialTheme.colorScheme.primary
    Column {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .fillMaxWidth()
                .aspectRatio(16f / 9f)
                .background(
                    Brush.linearGradient(
                        listOf(
                            accent.copy(alpha = if (card.known) 0.55f else 0.16f),
                            accent.copy(alpha = if (card.known) 0.2f else 0.05f),
                        ),
                    ),
                ),
        ) {
            card.preview?.let { bitmap ->
                androidx.compose.foundation.Image(
                    bitmap = bitmap.asImageBitmap(),
                    contentDescription = null,
                    contentScale = androidx.compose.ui.layout.ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            }
            if (card.busy) {
                CircularProgressIndicator()
            } else if (card.preview == null) {
                Icon(
                    painter = painterResource(if (card.handheld) R.drawable.ic_place_this_device else R.drawable.ic_place_devices),
                    contentDescription = null,
                    tint = if (card.known) Color.White.copy(alpha = 0.9f) else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        Column(modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)) {
            Text(
                text = card.name,
                style = MaterialTheme.typography.titleMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = card.status,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
            )
        }
    }
}
