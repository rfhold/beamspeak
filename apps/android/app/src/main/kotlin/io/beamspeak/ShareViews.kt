package io.beamspeak

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.beamspeak.core.Phone
import io.beamspeak.core.Screen
import io.beamspeak.core.Share
import io.beamspeak.core.ShareId
import io.beamspeak.core.Watching
import kotlin.math.min
import kotlin.math.roundToInt

private val Share.number get() = (id as? ShareId.Other)?.number
private val Share.place get() = (id as? ShareId.Own)?.place
private val Share.glyph get() = if (isCamera) Glyph.Camera else Glyph.Screen

/** What people in voice show each other, whatever else is in view. */
@Composable
fun SharesInVoice(screen: Screen, phone: Phone) {
    if (screen.shares.isEmpty()) return
    var filled by rememberSaveable { mutableStateOf<Int?>(null) }
    val offers = screen.shares.filter { it.number != null && it.watching == Watching.NOT }
    val large = screen.shares.firstOrNull { it.watching == Watching.FULL }
    val rest = screen.shares - offers.toSet() - setOfNotNull(large)
    for (share in offers) Offer(share, phone)
    if (large != null) Large(large, phone) { filled = large.number?.toInt() }
    if (rest.isNotEmpty()) Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(16.dp, 8.dp),
        Arrangement.spacedBy(8.dp),
    ) {
        for (share in rest) Small(share, phone)
    }
    HorizontalDivider(color = Edge)
    val shown = screen.shares.firstOrNull { it.watching == Watching.FULL && it.number?.toInt() == filled }
    if (shown != null) Filled(shown, phone) { filled = null }
    LaunchedEffect(shown == null) { if (shown == null) filled = null }
}

/** Nothing of it arrives before the user asks for it. */
@Composable
private fun Offer(share: Share, phone: Phone) = Row(
    Modifier.fillMaxWidth().background(Plate).padding(16.dp, 6.dp),
    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
) {
    Sign(share.glyph, null, System)
    Text(share.title, Modifier.weight(1f), Bright, maxLines = 2, overflow = TextOverflow.Ellipsis)
    Button({ share.number?.let(phone::watch) }, shape = Round) { Text("Watch") }
}

@Composable
private fun Large(share: Share, phone: Phone, fill: () -> Unit) {
    val view = LocalView.current
    DisposableEffect(view) {
        view.keepScreenOn = true
        onDispose { view.keepScreenOn = false }
    }
    val most = (LocalConfiguration.current.screenHeightDp * 0.4f).dp
    Column(Modifier.fillMaxWidth()) {
        val shares = LocalContext.current.app.shares
        // Not each picture is a reason to lay this out again.
        val known by remember(share.id) {
            derivedStateOf { shares.picture(share.id)?.let { it.width.toFloat() / it.height } }
        }
        val shape = known ?: (16f / 9)
        Box(
            Modifier.fillMaxWidth().heightIn(max = most).background(Color.Black).clickable(onClickLabel = "Fill the screen", onClick = fill),
            Alignment.Center,
        ) {
            // As wide as there is room, or as high.
            Moving(share, Modifier.aspectRatio(shape, matchHeightConstraintsFirst = shape < 1))
            if (known == null) Text("Waiting for the picture", color = Muted)
        }
        About(share, "", Modifier.background(Plate).padding(start = 16.dp, end = 4.dp)) {
            IconButton(fill) { Sign(Glyph.Maximize, "Fill the screen", Bright) }
            IconButton({ share.number?.let(phone::stopWatching) }) { Sign(Glyph.Close, "Stop watching", Bright) }
        }
    }
}

/** Another one that the user watches, or one of their own. */
@Composable
private fun Small(share: Share, phone: Phone) = Column(
    Modifier.width(248.dp).clip(Round).background(Plate).border(1.dp, Edge, Round),
) {
    val context = LocalContext.current
    val number = share.number
    val enlarge = if (number == null) Modifier else Modifier.clickable(onClickLabel = "Enlarge") { phone.watch(number) }
    Moving(share, Modifier.fillMaxWidth().height(124.dp).background(Color.Black).then(enlarge))
    About(share, share.audience, Modifier.padding(start = 10.dp)) {
        if (number != null) IconButton({ phone.stopWatching(number) }) { Sign(Glyph.Close, "Stop watching", Bright) }
        val place = share.place ?: return@About
        if (share.isCamera && remember { CameraCapture.canFlip(context) }) {
            IconButton({ context.app.shares.flipCamera() }) { Sign(Glyph.Flip, "Use the other camera", Bright) }
        }
        IconButton({ phone.stopShare(place) }) { Sign(Glyph.Close, "Stop sharing", Failed) }
    }
}

@Composable
private fun About(share: Share, note: String, modifier: Modifier, buttons: @Composable () -> Unit) = Row(
    modifier.fillMaxWidth(), Arrangement.spacedBy(0.dp), Alignment.CenterVertically,
) {
    Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
        val small = MaterialTheme.typography.bodySmall
        Text(share.title, color = Bright, maxLines = 1, overflow = TextOverflow.Ellipsis, style = small)
        if (note.isNotEmpty()) Text(note, color = Muted, maxLines = 2, overflow = TextOverflow.Ellipsis, style = small)
    }
    buttons()
}

@Composable
private fun Filled(share: Share, phone: Phone, close: () -> Unit) = Dialog(
    close, DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
) {
    var zoom by remember { mutableStateOf(1f) }
    var shift by remember { mutableStateOf(Offset.Zero) }
    val gesture = rememberTransformableState { change, pan, _ ->
        zoom = (zoom * change).coerceIn(1f, 8f)
        shift = if (zoom == 1f) Offset.Zero else shift + pan
    }
    Column(Modifier.fillMaxSize().background(Color.Black).safeDrawingPadding()) {
        Box(
            Modifier.weight(1f).fillMaxWidth().clipToBounds().transformable(gesture).pointerInput(Unit) {
                detectTapGestures(onDoubleTap = {
                    zoom = if (zoom > 1f) 1f else 3f
                    shift = Offset.Zero
                })
            },
        ) {
            Moving(share, Modifier.fillMaxSize().graphicsLayer {
                val (x, y) = size.width * (zoom - 1) / 2 to size.height * (zoom - 1) / 2
                shift = Offset(shift.x.coerceIn(-x, x), shift.y.coerceIn(-y, y))
                scaleX = zoom
                scaleY = zoom
                translationX = shift.x
                translationY = shift.y
            })
        }
        About(share, "", Modifier.padding(16.dp, 0.dp, 4.dp, 0.dp)) {
            TextButton({ share.number?.let(phone::stopWatching) }) { Text("Stop watching", color = Bright) }
            IconButton(close) { Sign(Glyph.Close, "Back", Bright) }
        }
    }
}

/** Its last picture, as large as fits. New ones are only drawn, and nothing is laid out again. */
@Composable
private fun Moving(share: Share, modifier: Modifier) {
    val shares = LocalContext.current.app.shares
    Canvas(modifier.semantics { contentDescription = share.title }) {
        val picture = shares.picture(share.id) ?: return@Canvas
        val scale = min(size.width / picture.width, size.height / picture.height)
        val (width, height) = (picture.width * scale).roundToInt() to (picture.height * scale).roundToInt()
        drawImage(
            picture, dstOffset = IntOffset(((size.width - width) / 2).roundToInt(), ((size.height - height) / 2).roundToInt()),
            dstSize = IntSize(width, height), filterQuality = FilterQuality.Medium,
        )
    }
}

/** Lets the user choose what to show the others in voice. */
@Composable
fun ShareButton(activity: MainActivity) = Box {
    var open by remember { mutableStateOf(false) }
    IconButton({ open = true }) { Sign(Glyph.Screen, "Share your screen or camera") }
    Options(open, { open = false }, listOf("Share your screen" to activity::shareScreen, "Share your camera" to activity::shareCamera))
}
