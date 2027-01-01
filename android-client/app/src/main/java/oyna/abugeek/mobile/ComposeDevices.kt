package oyna.abugeek.mobile

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.AnchoredDraggableState
import androidx.compose.foundation.gestures.DraggableAnchors
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.anchoredDraggable
import androidx.compose.foundation.gestures.animateTo
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.colorResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

enum class DeviceAction { Open, Listen, Shared, Quick, Wake, SendFiles, ShowHere, Rename, Access, Remove }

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
    /** It takes a photo through Drop right now. */
    val takesFiles: Boolean = false,
    val shared: Boolean = false,
    val quick: Boolean = false,
    val batteryKey: List<Byte>? = null,
    /** It can be asked to open this phone's screen right now. */
    val takesScreen: Boolean = false,
    /** Sending files is all it is here for. */
    val filesOnly: Boolean = false,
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
    val swiped = remember { mutableStateOf<String?>(null) }
    val source by ListenService.source
    val context = LocalContext.current
    LazyVerticalGrid(
        columns = GridCells.Adaptive(minSize = 220.dp),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier.fillMaxSize(),
    ) {
        source?.let { name ->
            item(span = { GridItemSpan(maxLineSpan) }) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(name, Modifier.weight(1f), maxLines = 1)
                    TextButton(onClick = {
                        context.stopService(android.content.Intent(context, ListenService::class.java))
                    }) { Text(stringResource(R.string.stop_listening)) }
                }
            }
        }
        if (state.showPermissions) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                PermissionsBanner(onDismiss, onReview)
            }
        }
        if (UniversalClipboard.canShare) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                TextButton(onClick = UniversalClipboard::share) { Text(stringResource(R.string.copy_share)) }
            }
        }
        if (state.cards.isEmpty()) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                EmptyDevices(state.discoveryFailed, onScan, onAddress)
            }
        } else {
            section(mineTitle, mine, featured, swiped, onAction)
            section(savedTitle, saved, featured, swiped, onAction)
            section(nearbyTitle, nearby, featured, swiped, onAction)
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

private const val EMPTY_HELP_AFTER_MS = 20_000L

@Composable
private fun EmptyDevices(failed: Boolean, onScan: () -> Unit, onAddress: () -> Unit) {
    val background = if (isSystemInDarkTheme()) MaterialTheme.colorScheme.surface else Color(ConsoleStyle.ivory(LocalContext.current))
    Column(
        Modifier.fillMaxWidth().background(background, MaterialTheme.shapes.large)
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
        if (!failed) {
            LookingNearby()
            // After a while with nothing found, say what usually fixes it.
            var waited by remember { mutableStateOf(false) }
            LaunchedEffect(Unit) {
                kotlinx.coroutines.delay(EMPTY_HELP_AFTER_MS)
                waited = true
            }
            if (waited) Text(stringResource(R.string.empty_help),
                style = MaterialTheme.typography.bodySmall, textAlign = TextAlign.Center)
        }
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
    swiped: MutableState<String?>,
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
        val sendsFiles = card.takesFiles || (card.paired && card.online && !card.loginWindow)
        SwipeActions(
            card.id,
            swiped,
            start = listOfNotNull(
                SwipeAction(R.string.files_send, R.drawable.ic_sym_upload, DeviceAction.SendFiles).takeIf { card.known && sendsFiles },
                SwipeAction(R.string.card_show_here, R.drawable.ic_sym_desktop_windows, DeviceAction.ShowHere).takeIf { card.known && card.takesScreen },
            ),
            end = listOfNotNull(
                SwipeAction(R.string.card_rename, R.drawable.ic_sym_edit, DeviceAction.Rename).takeIf { card.paired },
                SwipeAction(R.string.card_remove_device, R.drawable.ic_sym_delete, DeviceAction.Remove).takeIf { card.paired || card.removable },
            ),
            onAction = { onAction(card.id, it) },
        ) {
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
                        if (!card.filesOnly) action(R.string.card_open, DeviceAction.Open)
                        if (card.mine && card.online && !card.filesOnly && !card.loginWindow) action(R.string.listen_here, DeviceAction.Listen)
                        if (card.mine) card.batteryKey?.let { key ->
                            UniversalClipboard.ages[key]?.let { age ->
                                DropdownMenuItem(
                                    text = { Column {
                                        Text(stringResource(R.string.copy_from, card.name))
                                        Text(stringResource(age), style = MaterialTheme.typography.bodySmall)
                                    } },
                                    onClick = { expanded = false; UniversalClipboard.paste(key, card.name) },
                                )
                            }
                        }
                        if (card.shared) action(R.string.sharebox_shared, DeviceAction.Shared)
                        if (card.quick) action(R.string.quick_quick, DeviceAction.Quick)
                        if (card.canWake) action(R.string.card_wake, DeviceAction.Wake)
                        if (sendsFiles) action(R.string.files_send, DeviceAction.SendFiles)
                        if (card.takesScreen) action(R.string.card_show_here, DeviceAction.ShowHere)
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
}

private class SwipeAction(val label: Int, val icon: Int, val action: DeviceAction)

private enum class Swiped { Start, Closed, End }

private val SWIPE_ACTION_WIDTH = 112.dp

/**
 * A card that slides sideways to show its common actions: sending to the right,
 * rename and remove to the left. Everything here is also behind ⋯, so nobody
 * needs the gesture. One card is open at a time.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SwipeActions(
    id: String,
    opened: MutableState<String?>,
    start: List<SwipeAction>,
    end: List<SwipeAction>,
    onAction: (DeviceAction) -> Unit,
    content: @Composable () -> Unit,
) {
    val width = with(LocalDensity.current) { SWIPE_ACTION_WIDTH.toPx() }
    val state = remember { AnchoredDraggableState(Swiped.Closed) }
    val scope = rememberCoroutineScope()
    val close: () -> Unit = { scope.launch { state.animateTo(Swiped.Closed) } }
    LaunchedEffect(width, start.size, end.size) {
        state.updateAnchors(DraggableAnchors {
            Swiped.Closed at 0f
            if (start.isNotEmpty()) Swiped.Start at start.size * width
            if (end.isNotEmpty()) Swiped.End at -end.size * width
        })
    }
    LaunchedEffect(state.settledValue) {
        if (state.settledValue != Swiped.Closed) opened.value = id else if (opened.value == id) opened.value = null
    }
    LaunchedEffect(opened.value) {
        if (opened.value != id && state.settledValue != Swiped.Closed) state.animateTo(Swiped.Closed)
    }
    val offset = if (state.offset.isNaN()) 0f else state.offset
    Box {
        // Not there at all while closed, so a keyboard or TalkBack can't land behind the card.
        if (offset != 0f) {
            Row(
                Modifier.matchParentSize(),
                horizontalArrangement = if (offset > 0) Arrangement.Start else Arrangement.End,
            ) {
                (if (offset > 0) start else end).forEach { item ->
                    val remove = item.action == DeviceAction.Remove
                    val tint = if (remove) MaterialTheme.colorScheme.onErrorContainer else MaterialTheme.colorScheme.onSecondaryContainer
                    Column(
                        Modifier.width(SWIPE_ACTION_WIDTH).fillMaxHeight().padding(horizontal = 4.dp)
                            .clip(MaterialTheme.shapes.medium)
                            .background(if (remove) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.secondaryContainer)
                            .clickable(role = Role.Button) { close(); onAction(item.action) }
                            .padding(4.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
                    ) {
                        Icon(painterResource(item.icon), null, Modifier.size(22.dp), tint = tint)
                        Text(stringResource(item.label).removeSuffix("…"), color = tint, style = MaterialTheme.typography.labelSmall,
                            textAlign = TextAlign.Center, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }
        Box(
            Modifier.offset { IntOffset(offset.roundToInt(), 0) }
                // Also with nothing to show: a sideways slip must not count as a tap.
                .anchoredDraggable(state, Orientation.Horizontal),
        ) {
            content()
            // A tap on an open card closes it instead of opening the device.
            if (state.settledValue != Swiped.Closed) {
                Box(Modifier.matchParentSize().pointerInput(Unit) { detectTapGestures { close() } })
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
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(card.name, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.titleMedium,
                    maxLines = 2, overflow = TextOverflow.Ellipsis)
                card.batteryKey?.let { key ->
                    val power by androidx.compose.runtime.produceState<Pair<Int, Long?>?>(null, key, PhoneDrop.ready) {
                        value = null
                        while (true) {
                            val current = PhoneDrop.battery(key)
                            value = current?.let { it to null } ?: PhoneDrop.previousBattery(key)
                            val present = PhoneDrop.ready.any { it.mine && it.key == key }
                            if (!present && value == null) break
                            kotlinx.coroutines.delay(if (present) 120_000 else 60_000)
                        }
                    }
                    power?.let { (reading, age) ->
                        val state = reading shr 8
                        val level = reading and 255
                        val symbol = when (state) { 1, 5 -> "🔌"; 3 -> "⚡"; else -> "🔋" }
                        if (state != 0) Text(if (age != null) "$level% · ◷ ${age}m" else symbol + if (level <= 100) "$level%" else "",
                            style = MaterialTheme.typography.labelMedium,
                            color = if (age == null && state == 2 && level <= 20) MaterialTheme.colorScheme.error
                            else MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            val dot = when {
                card.loginWindow -> colorResource(R.color.status_caution)
                !card.known -> MaterialTheme.colorScheme.primary
                card.online -> colorResource(R.color.status_ready)
                else -> MaterialTheme.colorScheme.outline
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
