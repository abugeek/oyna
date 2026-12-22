package oyna.abugeek.mobile

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

enum class DeviceAction { Open, Wake, Remove }

data class DevicesUi(
    val cards: List<DeviceCardUi> = emptyList(),
    val discoveryFailed: Boolean = false,
    val showPermissions: Boolean = false,
)

/** What one card shows; the activity keeps the data and the actions. */
data class DeviceCardUi(
    val id: String,
    val name: String,
    val status: String,
    val known: Boolean,
    val handheld: Boolean,
    val busy: Boolean,
    val online: Boolean,
    val loginWindow: Boolean,
    val canWake: Boolean,
    val removable: Boolean,
    /** The last still picture of the device's screen, for the person's own devices. */
    val preview: android.graphics.Bitmap? = null,
)

@Composable
fun DevicesScreen(
    state: DevicesUi,
    onScan: () -> Unit,
    onAddress: () -> Unit,
    onDismiss: () -> Unit,
    onReview: () -> Unit,
    onAction: (String, DeviceAction) -> Unit,
) {
    val (yours, nearby) = state.cards.partition { it.known }
    val yoursTitle = stringResource(R.string.devices_yours)
    val nearbyTitle = stringResource(R.string.devices_nearby)
    LazyVerticalGrid(
        columns = GridCells.Adaptive(minSize = 220.dp),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier.fillMaxSize(),
    ) {
        if (state.showPermissions) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                PermissionsBanner(onDismiss, onReview)
            }
        }
        if (state.cards.isEmpty()) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                EmptyDevices(state.discoveryFailed, onScan, onAddress)
            }
        } else {
            section(yoursTitle, yours, onAction)
            section(nearbyTitle, nearby, onAction)
        }
    }
}

@Composable
private fun PermissionsBanner(onDismiss: () -> Unit, onReview: () -> Unit) {
    Surface(
        modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp),
        shape = MaterialTheme.shapes.large,
    ) {
        Column(Modifier.padding(16.dp)) {
            Text(stringResource(R.string.home_permissions_banner), style = MaterialTheme.typography.bodyMedium)
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextButton(onClick = onDismiss) { Text(stringResource(R.string.home_permissions_dismiss)) }
                OutlinedButton(onClick = onReview) { Text(stringResource(R.string.home_permissions_review)) }
            }
        }
    }
}

@Composable
private fun EmptyDevices(failed: Boolean, onScan: () -> Unit, onAddress: () -> Unit) {
    val background = if (isSystemInDarkTheme()) MaterialTheme.colorScheme.surface else Color(ConsoleStyle.ivory(LocalContext.current))
    Column(
        Modifier.fillMaxWidth().background(background, RoundedCornerShape(28.dp))
            .padding(32.dp, 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
    ) {
        Image(painterResource(R.drawable.ic_console_mark), null, Modifier.size(64.dp))
        Text(stringResource(R.string.empty_title), style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
        Text(
            stringResource(if (failed) R.string.empty_no_network else R.string.empty_body),
            style = MaterialTheme.typography.bodyMedium,
            textAlign = TextAlign.Center,
        )
        Button(onClick = onScan) { Text(stringResource(R.string.scan_qr_code)) }
        TextButton(onClick = onAddress) { Text(stringResource(R.string.settings_open_address)) }
        if (!failed) {
            Row(
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                Text(stringResource(R.string.empty_looking))
            }
        }
    }
}

private fun androidx.compose.foundation.lazy.grid.LazyGridScope.section(
    title: String,
    cards: List<DeviceCardUi>,
    onAction: (String, DeviceAction) -> Unit,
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
        var expanded by remember { mutableStateOf(false) }
        Box {
            DeviceCard(
                card,
                featured = card.known && card.id == cards.first().id,
                onOpen = { onAction(card.id, DeviceAction.Open) },
                onMenu = { expanded = true },
            )
            DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                @Composable
                fun action(label: Int, action: DeviceAction) {
                    DropdownMenuItem(
                        text = { Text(stringResource(label)) },
                        onClick = { expanded = false; onAction(card.id, action) },
                    )
                }
                action(if (card.known) R.string.card_open else R.string.card_add, DeviceAction.Open)
                if (card.canWake) action(R.string.card_wake, DeviceAction.Wake)
                if (card.removable) action(R.string.card_remove, DeviceAction.Remove)
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DeviceCard(card: DeviceCardUi, featured: Boolean, onOpen: () -> Unit, onMenu: () -> Unit) {
    val openLabel = androidx.compose.ui.res.stringResource(R.string.card_action_open)
    val moreLabel = androidx.compose.ui.res.stringResource(R.string.card_action_more)
    val busyLabel = androidx.compose.ui.res.stringResource(R.string.card_state_busy)
    // One TalkBack stop per card: its name and status are read together, a
    // double tap opens it, and the long-press menu is a named action rather
    // than a gesture someone using TalkBack has to guess.
    val clicks = Modifier
        .fillMaxWidth()
        .testTag(if (card.known) "connectButton" else "nearbyDevice")
        .alpha(if (card.online) 1f else 0.75f)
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
    val body: @Composable () -> Unit = { CardBody(card, featured) }
    if (card.known) {
        ElevatedCard(modifier = clicks) { body() }
    } else {
        OutlinedCard(modifier = clicks, colors = CardDefaults.outlinedCardColors()) { body() }
    }
}

@Composable
private fun CardBody(card: DeviceCardUi, featured: Boolean) {
    val accent = MaterialTheme.colorScheme.primary
    val picture: @Composable () -> Unit = {
        Box(
            contentAlignment = Alignment.Center,
            modifier = (if (featured) Modifier.fillMaxWidth().height(144.dp) else Modifier.size(52.dp))
                .background(
                    Brush.linearGradient(listOf(accent.copy(alpha = 0.30f), accent.copy(alpha = 0.04f))),
                    MaterialTheme.shapes.medium,
                ),
        ) {
            val bitmap = card.preview
            if (card.busy) {
                CircularProgressIndicator()
            } else if (featured && bitmap != null) {
                Image(
                    bitmap = bitmap.asImageBitmap(),
                    contentScale = ContentScale.Crop,
                    contentDescription = null,
                    modifier = Modifier.fillMaxSize(),
                )
            } else {
                Icon(
                    painter = painterResource(if (card.handheld) R.drawable.ic_place_this_device else R.drawable.ic_place_devices),
                    contentDescription = null,
                    tint = accent,
                    modifier = Modifier.size(if (featured) 64.dp else 32.dp),
                )
            }
        }
    }
    val label: @Composable () -> Unit = {
        Column(modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(card.name, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (!card.known) Text(stringResource(R.string.devices_nearby_tag), style = MaterialTheme.typography.labelSmall)
            }
            val dot = when {
                card.loginWindow -> Color(0xFFF59E0B)
                !card.known -> Color(0xFF55C6BE)
                card.online -> Color(0xFF22C55E)
                else -> Color(0xFF8A949E)
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Box(Modifier.size(8.dp).background(dot, CircleShape))
                Text(card.status, style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
    }
    if (featured) {
        Column { picture(); label() }
    } else {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(start = 12.dp, top = 4.dp, bottom = 4.dp)) {
            picture()
            label()
        }
    }
}
