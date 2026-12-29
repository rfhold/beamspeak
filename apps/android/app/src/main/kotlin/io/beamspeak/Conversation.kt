package io.beamspeak

import android.content.ClipData
import android.content.ClipboardManager
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.beamspeak.core.Face
import io.beamspeak.core.Line
import io.beamspeak.core.Phone
import io.beamspeak.core.Place
import io.beamspeak.core.Relation
import io.beamspeak.core.Screen
import io.beamspeak.core.faceOf
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.launch

val Round = RoundedCornerShape(10.dp)
/** A mention that is being typed. */
private val MENTION = Regex("(?:^|\\s)@(\\S*)$")

/** The channel in view, if there is one. */
private val Screen.room get() = sites.firstOrNull { it.url == place.server }?.rooms?.firstOrNull { it.name == place.channel }

/** Everything once a server was chosen. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Conversation(screen: Screen, log: List<Line>, phone: Phone, activity: MainActivity) {
    val drawer = rememberDrawerState(DrawerValue.Closed)
    val scope = rememberCoroutineScope()
    val close: () -> Unit = { scope.launch { drawer.close() } }
    var people by remember { mutableStateOf(false) }
    var matter by remember { mutableStateOf<Matter?>(null) }
    LaunchedEffect(screen.place) { people = false }
    BackHandler(drawer.isOpen, close)
    ModalNavigationDrawer(
        drawerContent = {
            ModalDrawerSheet(drawerContainerColor = Side, modifier = Modifier.width(320.dp)) {
                Places(screen, phone, activity, close)
            }
        },
        drawerState = drawer,
    ) {
        Surface(Modifier.fillMaxSize(), color = Color.Black) {
            Column(Modifier.safeDrawingPadding()) {
                Calls(screen, phone, activity)
                Heading(screen, phone, activity, { scope.launch { drawer.open() } }) { people = true }
                HorizontalDivider(color = Edge)
                Trouble(screen, phone, activity)
                screen.tip?.let { Text(it, Modifier.fillMaxWidth().background(Plate).padding(16.dp, 12.dp), System) }
                SharesInVoice(screen, phone)
                val rest = Modifier.weight(1f)
                val preview = screen.preview
                when {
                    preview != null -> Invited(preview, screen, phone, rest)
                    screen.atHome -> Home(screen, phone, activity, rest) { matter = it }
                    else -> Messages(screen, log, phone, rest) { matter = it }
                }
                Captions(screen)
                VoiceBar(screen, phone, activity)
                if (!screen.atHome && preview == null) Composer(screen, phone)
            }
        }
    }
    if (people) ModalBottomSheet({ people = false }, containerColor = Side) {
        People(screen, phone, activity, { matter = it }) { people = false }
    }
    matter?.let { Ask(it, phone) { matter = null } }
    val files = activity.app.files
    files.viewed?.let { Viewer(it, screen.online) { files.viewed = null } }
    Saver()
}

/** Those that the user can answer, whatever else is in view. */
@Composable
private fun Calls(screen: Screen, phone: Phone, activity: MainActivity) {
    for (call in screen.ringing) Row(
        Modifier.fillMaxWidth().background(You.copy(alpha = 0.1f)).padding(16.dp, 8.dp),
        Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
    ) {
        Dots(remember(call.name) { faceOf(call.name) })
        Column(Modifier.weight(1f)) {
            Text(call.title, color = Bright)
            if (screen.voice.on) {
                Text("If you answer, you leave the voice that you are in", color = Muted,
                    style = MaterialTheme.typography.labelSmall)
            }
        }
        TextButton({ phone.decline(call.server, call.scope) }) { Text("Decline", color = Failed) }
        Button({ activity.answer(call.server, call.scope) }, shape = Round) { Text("Answer") }
    }
}

@Composable
private fun Heading(screen: Screen, phone: Phone, activity: MainActivity, menu: () -> Unit, people: () -> Unit) {
    val place = screen.place
    Row(Modifier.fillMaxWidth().height(56.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        val news = screen.sites.any { site -> site.unread || site.rooms.any { it.mentioned } } ||
            screen.conversations.any { it.unread || it.calling } || screen.book.asking.isNotEmpty()
        IconButton(menu) {
            Box {
                Sign(Glyph.Menu, if (news) "Channels, something is new" else "Channels", Bright)
                if (news) Box(Modifier.align(Alignment.TopEnd).size(7.dp).clip(CircleShape).background(System))
            }
        }
        val room = screen.room
        Sign(
            when {
                screen.atHome -> Glyph.User
                place.isPrivate -> Glyph.Message
                room?.private == true -> Glyph.Lock
                else -> Glyph.Hash
            }, null,
        )
        Column(Modifier.weight(1f).padding(start = 6.dp)) {
            Text(place.title, color = Bright, maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.titleMedium)
            if (place.privacy.isNotEmpty()) {
                Text(place.privacy, color = Muted, maxLines = 2, style = MaterialTheme.typography.labelSmall)
            }
        }
        if (place.isPrivate && (place.canCall || screen.voice.here)) {
            val ringing = screen.conversations.any { it.shown && it.calling }
            when {
                screen.voice.here -> TextButton({ phone.leaveVoice() }) { Text("Hang up", color = Failed) }
                ringing -> Button(activity::joinVoice, enabled = screen.online, shape = Round) { Text("Join call") }
                else -> TextButton(activity::joinVoice, enabled = screen.online) { Text("Call") }
            }
        }
        if (!screen.atHome && screen.preview == null) {
            IconButton(people) { Sign(Glyph.People, "People: ${screen.voiceCount}", Bright) }
        }
    }
}

@Composable
private fun Trouble(screen: Screen, phone: Phone, activity: MainActivity) {
    val trouble = screen.trouble ?: if (screen.waiting) screen.status else return
    var link by remember { mutableStateOf("") }
    Column(Modifier.fillMaxWidth().background(Plate).padding(16.dp), Arrangement.spacedBy(12.dp)) {
        Text(trouble, color = if (screen.trouble == null || screen.needsSignIn) System else Failed)
        if (screen.needsSignIn) Button(activity::signIn, shape = Round) { Text("Sign in with your browser") }
        if (screen.needsInvite) {
            val use = { if (link.isNotBlank()) phone.openLink(link.trim()) }
            Field("Paste your invite link", link, { link = it }, done = use)
            Button(use, enabled = link.isNotBlank(), shape = Round) { Text("Use invite") }
        }
    }
}

@Composable
private fun Messages(screen: Screen, log: List<Line>, phone: Phone, modifier: Modifier, ask: (Matter) -> Unit) {
    // From the bottom, so that it stays there when something is added.
    val list = remember(screen.place) { LazyListState() }
    val atTop by remember(list) {
        derivedStateOf { list.layoutInfo.run { (visibleItemsInfo.lastOrNull()?.index ?: 0) >= totalItemsCount - 3 } }
    }
    LaunchedEffect(atTop, screen.hasEarlier, screen.loadingEarlier, log.size) {
        if (atTop && screen.hasEarlier && !screen.loadingEarlier) phone.loadEarlier()
    }
    val latest = log.lastOrNull()?.id
    LaunchedEffect(latest) { if (list.firstVisibleItemIndex <= 1) list.scrollToItem(0) }
    LazyColumn(modifier.fillMaxWidth(), list, reverseLayout = true) {
        item("space") { Spacer(Modifier.height(8.dp)) }
        items(log.asReversed(), { it.id }) { Message(it, screen, phone, ask) }
        if (screen.loadingEarlier) item("loading") { Text("Loading", Modifier.padding(16.dp), Muted) }
    }
}

@Composable
private fun Message(line: Line, screen: Screen, phone: Phone, ask: (Matter) -> Unit) {
    val small = MaterialTheme.typography.bodySmall
    if (line.name.isEmpty()) {
        Text(line.text, Modifier.padding(16.dp, 4.dp), Muted, style = small)
        return
    }
    var open by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val clipboard = context.getSystemService(ClipboardManager::class.java)
    val matter = { act: Act -> ask(Matter(act, screen.place, line.name, line.author, line.number, line.text)) }
    val options = buildList {
        if (!line.missedCall && line.text.isNotEmpty()) add("Copy text" to { clipboard.setPrimaryClip(ClipData.newPlainText(null, line.text)) })
        for (file in line.files) add("Save ${file.name}" to { context.app.files.save(file) })
        if (line.author.isNotEmpty()) addAll(about(line.relation, line.author, line.name, phone, matter))
        if (line.mayErase) add("Delete" to { matter(Act.Delete) })
    }
    val mark = if (line.mentionsMe) Modifier.background(You.copy(alpha = 0.07f)) else Modifier
    Row(
        Modifier.fillMaxWidth().padding(top = if (line.heading) 10.dp else 0.dp).then(mark)
            .combinedClickable(null, null, onLongClickLabel = "Options", onLongClick = { open = true }) {}
            .padding(16.dp, 2.dp),
        Arrangement.spacedBy(12.dp),
    ) {
        if (line.heading) Dots(remember(line.name) { faceOf(line.name) }, modifier = Modifier.padding(top = 3.dp))
        else Spacer(Modifier.width(28.dp))
        Column {
            if (line.heading) Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
                Text(
                    line.name, Modifier.weight(1f, false), nameColor(line.hue), maxLines = 1,
                    overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium,
                )
                Text(DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(line.timeMs)), color = Muted, style = small)
            }
            if (line.missedCall) {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Sign(Glyph.HangUp, null, Failed)
                    Text(line.text, color = Failed)
                }
            } else if (line.text.isNotEmpty()) {
                Text(line.text)
            }
            if (line.files.isNotEmpty()) MessageFiles(line.files, screen.online) { open = true }
            Options(open, { open = false }, options)
        }
    }
}

@Composable
private fun Captions(screen: Screen) {
    if (screen.captions.isEmpty()) return
    Column(Modifier.fillMaxWidth().background(Plate).padding(16.dp, 8.dp), Arrangement.spacedBy(2.dp)) {
        for (caption in screen.captions.takeLast(3)) Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(caption.name, color = nameColor(caption.hue), fontWeight = FontWeight.Medium)
            Text(caption.text, color = Bright)
        }
    }
}

@Composable
private fun VoiceBar(screen: Screen, phone: Phone, activity: MainActivity) {
    val voice = screen.voice
    // A private conversation has its call button at the top.
    val canJoin = !screen.place.isPrivate && !screen.atHome && screen.preview == null
    if (!voice.on && !canJoin) return
    HorizontalDivider(color = Edge)
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp).heightIn(min = 52.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            if (voice.on) Text(
                if (voice.connecting) "Joining ${voice.title}" else voice.title,
                color = if (voice.speaking) You else System, maxLines = 1, overflow = TextOverflow.Ellipsis,
                fontWeight = FontWeight.Medium,
            )
            Text(voice.summary, color = Muted, maxLines = 2, style = MaterialTheme.typography.bodySmall)
        }
        if (!voice.on) {
            Button(activity::joinVoice, enabled = screen.online, shape = Round) { Text("Join voice") }
            Spacer(Modifier.width(12.dp))
            return@Row
        }
        if (!voice.here && canJoin) TextButton(activity::joinVoice) { Text("Talk here") }
        if (screen.canShare) ShareButton(activity)
        IconButton({ activity.toggleCaptions(!voice.captions) }) {
            Sign(
                Glyph.Captions, if (voice.captions) "Stop showing what you say as text" else "Show what you say as text",
                if (voice.captions) You else Muted,
            )
        }
        IconButton({ phone.setMuted(!voice.muted) }) {
            Sign(
                if (voice.muted) Glyph.MicOff else Glyph.Mic, if (voice.muted) "Unmute" else "Mute",
                if (voice.muted) Failed else You,
            )
        }
        IconButton({ phone.leaveVoice() }) { Sign(Glyph.HangUp, "Leave voice", Failed) }
    }
}

@Composable
private fun Composer(screen: Screen, phone: Phone) {
    // Each place has its own, so that nothing gets to another one.
    val place = screen.place
    place.closed?.let {
        HorizontalDivider(color = Edge)
        Text(it, Modifier.fillMaxWidth().padding(16.dp), Muted)
        return
    }
    var draft by rememberSaveable(place.server, place.channel, stateSaver = TextFieldValue.Saver) {
        mutableStateOf(TextFieldValue())
    }
    val before = draft.text.take(draft.selection.start)
    val suggested = remember(before, screen.groups) {
        val typed = MENTION.find(before)?.groupValues?.get(1)
        if (draft.selection.collapsed && typed != null) phone.suggest(typed) else emptyList()
    }
    val files = LocalContext.current.app.files
    val attached = files.attached(place)
    val send = {
        val text = draft.text.trim()
        val contents = attached.mapNotNull { it.content }
        val sent = if (contents.isEmpty()) phone.say(place, text) else phone.sendFiles(place, text, contents)
        if (sent) {
            draft = TextFieldValue()
            attached.clear()
            files.problem = ""
        }
    }
    if (suggested.isNotEmpty()) Row(Modifier.padding(horizontal = 12.dp)) {
        for (handle in suggested.take(3)) TextButton({
            val typed = before.substringBeforeLast('@') + "@$handle "
            draft = TextFieldValue(typed + draft.text.drop(before.length), TextRange(typed.length))
        }) { Text("@$handle", color = You) }
    }
    Outgoing(screen, phone)
    Row(
        Modifier.fillMaxWidth().padding(12.dp, 8.dp).then(dropped(files, place, screen.canAttach)).clip(Round).background(Plate)
            .border(1.dp, Color(0x21ffffff), Round).padding(start = if (screen.canAttach) 0.dp else 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (screen.canAttach) AttachButton(place)
        val hint = if (place.isPrivate) "Message ${place.title}" else "Message #${place.title}"
        BasicTextField(
            draft, { draft = it }, Modifier.weight(1f).padding(vertical = 12.dp).semantics { contentDescription = hint },
            textStyle = MaterialTheme.typography.bodyLarge.copy(Bright), maxLines = 6, cursorBrush = SolidColor(You),
            keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences),
            decorationBox = { field ->
                Box {
                    if (draft.text.isEmpty()) Text(hint, color = Muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    field()
                }
            },
        )
        val ready = screen.online && attached.all { it.content != null } && (draft.text.isNotBlank() || attached.isNotEmpty())
        IconButton(send, enabled = ready) { Sign(Glyph.Send, "Send", if (ready) You else Muted) }
    }
}

/** Servers, channels and private conversations. */
@Composable
private fun Places(screen: Screen, phone: Phone, activity: MainActivity, close: () -> Unit) = LazyColumn(
    Modifier.fillMaxSize().padding(horizontal = 12.dp),
) {
    item {
        Row(Modifier.fillMaxWidth().padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(host(screen.home), color = Bright, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(screen.status, color = Muted, style = MaterialTheme.typography.bodySmall)
            }
            IconButton({ phone.disconnect() }) { Sign(Glyph.Leave, "Leave this server") }
        }
    }
    item {
        val shown = screen.atHome && screen.preview == null
        Entry(Glyph.User, screen.homeTitle, shown, screen.book.asking.isNotEmpty(), "") {
            phone.showHome()
            close()
        }
    }
    for (site in screen.sites) {
        item { Section(site.name, site.unread) }
        items(site.rooms) { room ->
            Entry(if (room.private) Glyph.Lock else Glyph.Hash, room.name, room.shown, room.mentioned, if (room.talking) "in voice" else "") {
                phone.show(site.url, room.name)
                close()
            }
        }
    }
    if (!screen.isGuest) item {
        var name by remember { mutableStateOf("") }
        val url = screen.sites.firstOrNull { it.shown }?.url ?: screen.place.server
        Field("Join a channel", name, { name = it }) {
            val channel = name.trim().removePrefix("#")
            if (channel.isNotEmpty()) {
                phone.show(url, channel)
                name = ""
                close()
            }
        }
    }
    if (screen.hasDirects) {
        item { Section("Private", false) }
        items(screen.conversations, { it.scope }) {
            Entry(Glyph.Message, it.name, it.shown, it.unread || it.calling, if (it.calling) "in a call" else "") {
                phone.showDirect(it.scope)
                close()
            }
        }
        item {
            var name by remember { mutableStateOf("") }
            Field("Write to @name", name, { name = it }) {
                if (name.isNotBlank()) {
                    phone.writeTo(name)
                    name = ""
                    close()
                }
            }
        }
    }
    if (screen.canInvite) item { Invite(screen, phone, activity, "") }
    item {
        val pages = LocalUriHandler.current
        Spacer(Modifier.height(20.dp))
        HorizontalDivider(color = Edge)
        screen.deleteAccountLink?.let { TextButton({ pages.openUri(it) }) { Text("Delete my account", color = Failed) } }
        Rules()
        Spacer(Modifier.height(24.dp))
    }
}

/** Into a channel, or with none into the server. */
@Composable
private fun Invite(screen: Screen, phone: Phone, activity: MainActivity, channel: String) = Column(
    verticalArrangement = Arrangement.spacedBy(8.dp),
) {
    Section(if (channel.isEmpty()) "Invite to this server" else "Invite to #$channel", false)
    val invite = screen.invite?.takeIf { it.channel == channel }
    if (invite == null) {
        var history by remember { mutableStateOf(false) }
        var people by remember { mutableStateOf(1f) }
        val count = people.toInt()
        Text(if (count == 1) "A link for one person" else "A link for $count people", color = Muted)
        Slider(people, { people = it }, valueRange = 1f..100f)
        if (channel.isNotEmpty() && screen.isOwner) Choice("Show what was kept before", history) { history = it }
        Button({ phone.createInvite(count.toUInt(), channel, history) }, enabled = screen.online, shape = Round) { Text("Create invite") }
    } else {
        Text(invite.note, color = Muted, style = MaterialTheme.typography.bodySmall)
        SelectionContainer { Text(invite.link, color = Bright, style = MaterialTheme.typography.bodySmall) }
        Row {
            Button({ activity.share(invite.link) }, shape = Round) { Text("Send link") }
            TextButton({ phone.dismissInvite() }) { Text("Done") }
            TextButton({ phone.cancelInvite() }) { Text("Cancel invite", color = Failed) }
        }
    }
}

@Composable
fun Section(title: String, unread: Boolean) = Row(
    Modifier.padding(top = 20.dp, bottom = 6.dp, start = 4.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
) {
    Text(title, color = Muted, style = MaterialTheme.typography.titleSmall)
    if (unread) Box(Modifier.size(7.dp).clip(CircleShape).background(System))
}

@Composable
private fun Entry(glyph: Glyph, name: String, shown: Boolean, news: Boolean, note: String, open: () -> Unit) = Row(
    Modifier.fillMaxWidth().clip(Round).background(if (shown) Raised else Color.Transparent)
        .clickable(onClick = open).padding(12.dp, 11.dp),
    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
) {
    Sign(glyph, null, if (shown) You else Muted, 18.dp)
    Text(
        name, Modifier.weight(1f), if (shown || news) Bright else Body, maxLines = 1, overflow = TextOverflow.Ellipsis,
        fontWeight = if (news) FontWeight.Bold else FontWeight.Normal,
    )
    if (note.isNotEmpty()) Text(note, color = System, style = MaterialTheme.typography.bodySmall)
    if (news) Box(Modifier.size(7.dp).clip(CircleShape).background(System))
}

/** Who can hear the user here, and what else there is to the channel. */
@Composable
private fun People(
    screen: Screen, phone: Phone, activity: MainActivity, ask: (Matter) -> Unit, close: () -> Unit,
) = LazyColumn(Modifier.padding(horizontal = 16.dp)) {
    item { Text(screen.voiceCount, color = Muted) }
    for (group in screen.groups) {
        item { Section(group.title, false) }
        items(group.people) { face ->
            val matter = { act: Act -> ask(Matter(act, screen.place, face.name, face.user)) }
            val options = if (face.user.isEmpty()) emptyList() else about(face.relation, face.user, face.handle, phone, matter)
            // An agent of the user needs no consent.
            val reachable = screen.hasDirects && !face.isMe && face.handle.isNotEmpty() &&
                (face.relation == Relation.CONTACT || face.user.isEmpty())
            val write = {
                close()
                phone.writeTo(face.handle)
            }
            Person(face, options, if (reachable) write else null)
        }
    }
    if (screen.canSilence) item {
        TextButton({ phone.silence(!screen.silenced) }, Modifier.padding(top = 12.dp)) {
            Text(if (screen.silenced) "Turn notifications on here" else "Turn notifications off here")
        }
    }
    val room = screen.room
    if (room != null && !screen.place.isPrivate) item {
        if (room.canInvite) Invite(screen, phone, activity, room.name)
        Spacer(Modifier.height(16.dp))
        HorizontalDivider(color = Edge)
        Row {
            TextButton({
                close()
                phone.closeChannel()
            }) { Text("Close channel") }
            if (room.granted) TextButton({
                close()
                ask(Matter(Act.GiveUp, screen.place, room.name, ""))
            }) { Text("Give up my access", color = Failed) }
        }
    }
    item { Spacer(Modifier.height(24.dp)) }
}

@Composable
private fun Person(face: Face, options: List<Pair<String, () -> Unit>>, write: (() -> Unit)?) = Row(
    Modifier.fillMaxWidth().heightIn(min = 48.dp), Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
) {
    Dots(face)
    Text(face.name, Modifier.weight(1f), if (face.speaking) Bright else Body, maxLines = 1, overflow = TextOverflow.Ellipsis)
    when {
        face.blocked -> Text("Blocked", color = Failed, style = MaterialTheme.typography.bodySmall)
        face.muted -> Sign(Glyph.MicOff, "Muted", Failed)
        face.inVoice -> Sign(Glyph.Voice, if (face.speaking) "Talking" else "In voice", if (face.speaking) You else Muted)
    }
    if (write != null) IconButton(write) { Sign(Glyph.Message, "Write to ${face.name} in private") }
    if (options.isNotEmpty()) Box {
        var open by remember { mutableStateOf(false) }
        IconButton({ open = true }) { Sign(Glyph.More, "Options for ${face.name}") }
        Options(open, { open = false }, options)
    }
}
