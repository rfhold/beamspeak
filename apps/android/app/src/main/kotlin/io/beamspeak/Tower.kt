package io.beamspeak

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.beamspeak.core.Phone
import io.beamspeak.core.Screen
import io.beamspeak.core.ShareId
import io.beamspeak.core.TowerFrame
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withContext

@Composable
internal fun TowerHost(screen: Screen, phone: Phone, activity: MainActivity) {
    var panel by rememberSaveable(screen.home, screen.inTower) { mutableStateOf(false) }
    val covered = panel || activity.openTowerPanel || screen.preview != null
    LaunchedEffect(activity.openTowerPanel, screen.inTower) {
        if (activity.openTowerPanel) {
            panel = screen.inTower
            activity.openTowerPanel = false
        }
    }
    val visible = activity.foreground
    val visiting = screen.inTower
    if (visiting) {
        BackHandler { if (covered) panel = false else phone.setTower(false) }
        LaunchedEffect(covered) { phone.towerPanel(covered) }
        LaunchedEffect(covered, visible) {
            if (covered || !visible) phone.walkToRoom("", "")
            while (isActive && (covered || !visible)) {
                withContext(Dispatchers.Default) { phone.towerFrame(0f, 0f, 19f) }
                delay(150)
            }
        }
        DisposableEffect(phone) { onDispose { phone.towerPanel(false) } }
    }
    if (!visiting || covered) {
        Conversation(screen, activity.app.log, phone, activity) { panel = false }
        return
    }
    var frame by remember { mutableStateOf<TowerFrame?>(null) }
    var stick by remember(visible) { mutableStateOf(Offset.Zero) }
    var distance by rememberSaveable { mutableStateOf(32f) }
    val zoom = { scale: Float -> distance = (distance / scale).coerceIn(9f, 70f) }
    LaunchedEffect(phone, visible) {
        if (!visible) return@LaunchedEffect
        var last = 0L
        while (isActive) {
            val now = withFrameNanos { it }
            if (now - last < 30_000_000L) continue
            last = now
            val push = stick
            val meters = distance
            frame = withContext(Dispatchers.Default) { phone.towerFrame(push.x, push.y, meters) }
        }
    }
    Column(Modifier.fillMaxSize().background(Side).safeDrawingPadding()) {
        Calls(screen, phone, activity)
        for (share in screen.shares) {
            val own = share.id as? ShareId.Own ?: continue
            TextButton({ phone.stopShare(own.place) }) {
                Text(if (share.isCamera) "Stop sharing camera" else "Stop sharing screen", color = Failed)
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(frame?.here ?: "Tower", color = Bright, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(
                    if (frame?.problem?.isEmpty() == true) "Visible · Floor ${(frame?.floor ?: 0u) + 1u}" else "Connecting",
                    color = System, style = MaterialTheme.typography.bodySmall,
                )
            }
            TextButton({ panel = true }) { Text(if (screen.shares.isEmpty()) "Chat & more" else "Chat & media") }
            TextButton({ phone.setTower(false) }) { Text("Exit 3D", color = Failed) }
        }
        screen.tip?.let { Text(it, Modifier.padding(horizontal = 12.dp), System) }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val scene = frame
            if (scene != null && visible) {
                TowerScene(
                    scene, activity.app.shares, phone,
                    Modifier.fillMaxSize().pointerInput(Unit) {
                        detectTransformGestures { _, _, scale, _ -> zoom(scale) }
                    },
                )
                if (scene.problem.isNotBlank()) Text(
                    scene.problem, Modifier.align(Alignment.TopCenter).background(Side, Round).padding(12.dp), Failed,
                )
                Stick(stick, Modifier.align(Alignment.BottomStart)) { stick = it }
                Column(Modifier.align(Alignment.BottomEnd).background(Side.copy(alpha = 0.85f), Round)) {
                    TextButton({ zoom(1.25f) }, enabled = distance > 9f) { Text("Zoom in") }
                    TextButton({ zoom(0.8f) }, enabled = distance < 70f) { Text("Zoom out") }
                }
            }
        }
        frame?.let { Navigation(it, phone, { panel = true }, screen.home) }
        Captions(screen)
        if (screen.place.isPrivate && !screen.voice.on) {
            TextButton({ phone.closeChannel() }) { Text("Close private chat to join tower voice") }
        } else VoiceBar(screen, phone, activity)
    }
}

@Composable
private fun Navigation(frame: TowerFrame, phone: Phone, panel: () -> Unit, home: String) {
    var speak by remember { mutableStateOf(false) }
    var text by remember { mutableStateOf("") }
    if (speak) {
        val send = {
            if (text.isNotBlank() && frame.problem.isEmpty()) {
                phone.sayNearby(text)
                text = ""
                speak = false
            }
        }
        Row(Modifier.padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f)) { Field("Say nearby · not saved", text, { text = it }, done = send) }
            TextButton(send, enabled = text.isNotBlank() && frame.problem.isEmpty()) { Text("Say") }
            TextButton({ speak = false }) { Text("Close") }
        }
        return
    }
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        Button({ speak = true }, enabled = frame.problem.isEmpty(), shape = Round) { Text("Say nearby") }
        Box {
            var open by remember(frame.floor) { mutableStateOf(false) }
            TextButton({ open = true }) { Text("Walk to") }
            val rooms = frame.labels.filter { it.channel.isNotEmpty() }.map {
                "${it.text} · ${host(it.server)}" to { phone.walkToRoom(it.server, it.channel) }
            }
            Options(open, { open = false }, rooms + ("Stop walking" to { phone.walkToRoom("", "") }))
        }
        if (frame.onLift) Box {
            var open by remember { mutableStateOf(false) }
            TextButton({ open = true }, enabled = frame.floors > 0u) {
                Text(if (frame.moving) "To floor ${frame.destination + 1u}" else "Lift")
            }
            Options(open, { open = false }, (0 until frame.floors.toInt()).map { floor ->
                "Floor ${floor + 1}" to { phone.sendLift(floor.toUInt()) }
            })
        } else TextButton({ phone.sendLift(frame.floor) }) { Text("Call lift") }
        if (frame.channel.isNotEmpty() && frame.server == home) TextButton({
            phone.show(frame.server, frame.channel)
            panel()
        }) { Text("Read #${frame.channel}") }
    }
}

@Composable
private fun Stick(value: Offset, modifier: Modifier, move: (Offset) -> Unit) {
    var step by remember { mutableStateOf(Offset.Zero) }
    LaunchedEffect(step) {
        if (step == Offset.Zero) return@LaunchedEffect
        move(step)
        delay(400)
        move(Offset.Zero)
        step = Offset.Zero
    }
    Canvas(
        modifier.size(124.dp).semantics {
            contentDescription = "Drag to walk. Drag farther to run."
            customActions = listOf("Left" to Offset(-1f, 0f), "Right" to Offset(1f, 0f),
                "Forward" to Offset(0f, -1f), "Back" to Offset(0f, 1f)).map { (name, direction) ->
                CustomAccessibilityAction(name) { step = direction; true }
            }
        }.pointerInput(Unit) {
            awaitEachGesture {
                val down = awaitFirstDown()
                down.consume()
                val radius = size.width * 0.31f
                try {
                    while (true) {
                        val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) break
                        change.consume()
                        move((change.position - down.position) / radius)
                    }
                } finally {
                    move(Offset.Zero)
                }
            }
        },
    ) {
        val radius = size.width * 0.31f
        drawCircle(Color.Black.copy(alpha = 0.6f), radius)
        drawCircle(Muted, radius, style = Stroke(1.dp.toPx()))
        drawCircle(if (value.getDistance() > 1.4f) You else System, radius * 0.44f,
            center + value * (radius / value.getDistance().coerceAtLeast(1f)))
    }
}
