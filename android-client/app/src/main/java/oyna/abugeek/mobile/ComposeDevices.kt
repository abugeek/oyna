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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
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
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

enum class DeviceAction { Open, Wake, SendFiles, Rename, Access, Remove }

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
    /** One of the person's own devices (My Devices); a known one that is not is Saved. */
    val mine: Boolean,
    /** In the trust store, so it has a nickname, access and files. */
    val paired: Boolean,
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
    val (known, nearby) = state.cards.partition { it.known }
    val (mine, saved) = known.partition { it.mine }
    val featured = (mine + saved).firstOrNull()?.id
    val mineTitle = stringResource(R.string.my_devices_title)
    val savedTitle = stringResource(R.string.saved_devices_title)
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
            section(mineTitle, mine, featured, onAction)
            section(savedTitle, saved, featured, onAction)
            section(nearbyTitle, nearby, featured, onAction)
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
        Button(onClick = onScan) { Text(stringResource(R.string.add_scan)) }
        if (!failed) LookingNearby()
        TextButton(onClick = onAddress) { Text(stringResource(R.string.settings_open_address)) }
    }
}

@Composable
private fun LookingNearby() {
    Row(
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
        Text(stringResource(R.string.empty_looking))
    }
}

/** Every way to add or reach a device, behind the one + on Devices (§4). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AddDeviceSheet(
    nearby: List<DeviceCardUi>,
    onClose: () -> Unit,
    onScan: () -> Unit,
    onAdd: (String) -> Unit,
    onHelpOnce: () -> Unit,
    onAddress: () -> Unit,
    onShowCode: () -> Unit,
) {
    fun closing(action: () -> Unit): () -> Unit = { onClose(); action() }
    ModalBottomSheet(onDismissRequest = onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(start = 20.dp, end = 20.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Heading(stringResource(R.string.this_device_add))
            Button(closing(onScan), Modifier.fillMaxWidth().heightIn(min = 56.dp)) {
                Icon(painterResource(R.drawable.ic_qr_scanner), null, Modifier.padding(end = 8.dp))
                Text(stringResource(R.string.add_scan))
            }
            Text(
                stringResource(R.string.scan_qr_prompt),
                Modifier.fillMaxWidth(),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
            Section(R.string.devices_nearby)
            if (nearby.isEmpty()) LookingNearby()
            else RowGroup {
                nearby.forEach { card ->
                    val add = closing { onAdd(card.id) }
                    RowItem(
                        card.name,
                        icon = if (card.handheld) R.drawable.ic_place_this_device else R.drawable.ic_place_devices,
                        trailing = { AddButton(add) },
                        click = add,
                    )
                }
            }
            Section(R.string.add_other_ways)
            RowGroup {
                RowItem(stringResource(R.string.add_help_once), stringResource(R.string.add_help_once_detail),
                    icon = R.drawable.ic_group, click = closing(onHelpOnce))
                RowItem(stringResource(R.string.settings_open_address), icon = R.drawable.ic_public, click = closing(onAddress))
                RowItem(stringResource(R.string.add_show_code), stringResource(R.string.add_show_code_detail),
                    icon = R.drawable.ic_place_this_device, click = closing(onShowCode))
            }
        }
    }
}

/** The visible half of a row that is itself the button, so TalkBack stops once. */
@Composable
private fun AddButton(click: () -> Unit) {
    FilledTonalButton(click, Modifier.clearAndSetSemantics {}) { Text(stringResource(R.string.card_add)) }
}

private fun androidx.compose.foundation.lazy.grid.LazyGridScope.section(
    title: String,
    cards: List<DeviceCardUi>,
    featured: String?,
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
        DeviceCard(
            card,
            featured = card.id == featured,
            onOpen = { onAction(card.id, DeviceAction.Open) },
            onMenu = { expanded = true },
        ) {
            // The menu opens from the button, whichever way it was asked for.
            Box {
                IconButton({ expanded = true }, Modifier.clearAndSetSemantics {}) {
                    Icon(painterResource(R.drawable.ic_sym_more_horiz), null)
                }
                DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                    @Composable
                    fun action(label: Int, action: DeviceAction) {
                        DropdownMenuItem(
                            text = { Text(stringResource(label)) },
                            onClick = { expanded = false; onAction(card.id, action) },
                        )
                    }
                    action(R.string.card_open, DeviceAction.Open)
                    if (card.canWake) action(R.string.card_wake, DeviceAction.Wake)
                    if (card.paired && card.online && !card.loginWindow) action(R.string.files_send, DeviceAction.SendFiles)
                    if (card.paired) {
                        action(R.string.card_rename, DeviceAction.Rename)
                        action(R.string.card_access, DeviceAction.Access)
                    }
                    if (card.paired) action(R.string.card_remove_device, DeviceAction.Remove)
                    else if (card.removable) action(R.string.card_remove, DeviceAction.Remove)
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DeviceCard(
    card: DeviceCardUi,
    featured: Boolean,
    onOpen: () -> Unit,
    onMenu: () -> Unit,
    menu: @Composable () -> Unit,
) {
    val openLabel = stringResource(if (card.known) R.string.card_action_open else R.string.card_add)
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
            onLongClick = if (card.known) onMenu else null,
            onClickLabel = openLabel,
            onLongClickLabel = if (card.known) moreLabel else null,
        )
        .semantics(mergeDescendants = true) {
            if (card.known) customActions = listOf(
                androidx.compose.ui.semantics.CustomAccessibilityAction(moreLabel) {
                    onMenu()
                    true
                },
            )
            if (card.busy) stateDescription = busyLabel
        }
    val body: @Composable () -> Unit = { CardBody(card, featured) { if (card.known) menu() else AddButton(onOpen) } }
    if (card.known) {
        ElevatedCard(modifier = clicks) { body() }
    } else {
        OutlinedCard(modifier = clicks, colors = CardDefaults.outlinedCardColors()) { body() }
    }
}

@Composable
private fun CardBody(card: DeviceCardUi, featured: Boolean, trailing: @Composable () -> Unit) {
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
    val label: @Composable (Modifier) -> Unit = { modifier ->
        Column(modifier.padding(horizontal = 14.dp, vertical = 10.dp)) {
            Text(card.name, style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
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
    val end = Modifier.padding(end = 8.dp)
    if (featured) {
        Column {
            picture()
            Row(end, verticalAlignment = Alignment.CenterVertically) { label(Modifier.weight(1f)); trailing() }
        }
    } else {
        Row(end.padding(start = 12.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            picture()
            label(Modifier.weight(1f))
            trailing()
        }
    }
}
