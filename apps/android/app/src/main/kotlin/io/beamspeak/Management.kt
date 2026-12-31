package io.beamspeak

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import io.beamspeak.core.MemberAct
import io.beamspeak.core.Members
import io.beamspeak.core.Phone
import io.beamspeak.core.Retention
import io.beamspeak.core.Screen
import io.beamspeak.core.ServerAct
import io.beamspeak.core.Site
import kotlin.math.roundToInt

internal sealed interface Management {
    data object Create : Management
    data object Servers : Management
    data class Access(val channel: String) : Management
}

@Composable
internal fun ConfirmAction(title: String, detail: String, action: String, close: () -> Unit, apply: () -> Unit) {
    AlertDialog(
        onDismissRequest = close,
        title = { Text(title) },
        text = { Text(detail) },
        confirmButton = { TextButton({ close(); apply() }) { Text(action, color = Failed) } },
        dismissButton = { TextButton(close) { Text("Cancel") } },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun Manage(
    panel: Management, site: Site, screen: Screen, phone: Phone, activity: MainActivity, close: () -> Unit,
) {
    val allowed = when (panel) {
        Management.Create -> screen.canCreateChannel
        Management.Servers -> screen.canManageServers
        is Management.Access -> if (panel.channel.isEmpty()) screen.canManage || screen.canInvite
        else site.rooms.any { it.name == panel.channel && !it.remembered && (it.canInvite || it.granted) }
    }
    if (!allowed || screen.preview != null) {
        LaunchedEffect(Unit) { close() }
        return
    }
    val title = when (panel) {
        Management.Create -> "Create channel"
        Management.Servers -> "Servers"
        is Management.Access -> if (panel.channel.isEmpty()) "Members and invites" else "#${panel.channel} · Access"
    }
    ModalBottomSheet(close, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = Side) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 18.dp, vertical = 8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(title, color = Bright, style = MaterialTheme.typography.titleLarge)
                    Text(site.name, color = Muted)
                }
                TextButton(close) { Text("Close") }
            }
            screen.tip?.let { Text(it, color = System) }
            when (panel) {
                Management.Create -> CreateChannel(site.url, phone, close)
                Management.Servers -> Servers(screen, phone)
                is Management.Access -> {
                    val channel = panel.channel
                    DisposableEffect(phone, site.url, channel) {
                        phone.watchMembers(site.url, channel, true)
                        onDispose { phone.watchMembers(site.url, channel, false) }
                    }
                    val members = screen.members?.takeIf { it.server == site.url && it.channel == channel }
                    if (members == null || members.loading) Text("Loading access…", color = Muted)
                    else Access(members, screen, phone, activity, close)
                }
            }
        }
    }
}

@Composable
private fun CreateChannel(server: String, phone: Phone, close: () -> Unit) {
    var name by remember { mutableStateOf("") }
    var privateOnly by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf<String?>(null) }
    var confirm by remember(name, privateOnly) { mutableStateOf(false) }
    val channel = name.trim().removePrefix("#").trim()
    val submit = {
        error = phone.createChannel(server, channel, privateOnly)
        if (error == null) close()
    }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item { Field("Channel name", name, { name = it; error = null }) }
        item { Choice("Invite only", privateOnly) { privateOnly = it } }
        item {
            Text(
                if (privateOnly) "Only invited people can enter. Existing history stays."
                else "All members will see this channel and can read its existing history.",
                color = Muted,
            )
        }
        error?.let { item { Text(it, color = Failed) } }
        item {
            Button({ if (privateOnly) submit() else confirm = true }, enabled = channel.isNotEmpty(), shape = Round) {
                Text("Create channel")
            }
        }
    }
    if (confirm) ConfirmAction(
        "Create #$channel for all members?", "Everyone on this server can read its kept messages.",
        "Create", { confirm = false }, submit,
    )
}

@Composable
private fun Picker(title: String, value: String, choices: List<String>, choose: (String) -> Unit) {
    var open by remember(title, value, choices) { mutableStateOf(false) }
    Box {
        TextButton({ open = true }, Modifier.fillMaxWidth(), enabled = choices.isNotEmpty()) {
            Column(Modifier.fillMaxWidth()) {
                Text(title, color = Muted, style = MaterialTheme.typography.bodySmall)
                Text(value, color = if (choices.isEmpty()) Body else You)
            }
        }
        Options(open, { open = false }, choices.map { label -> label to { if (label != value) choose(label) } })
    }
}

@Composable
internal fun MessageRetention(screen: Screen, phone: Phone) {
    var pending by remember(screen.place, screen.keep, screen.retention) { mutableStateOf<Retention?>(null) }
    Picker("Keep messages", screen.keep, screen.retention.map { it.label }) { label ->
        val choice = screen.retention.first { it.label == label }
        if (choice.confirmation == null) phone.setKeep(screen.place, screen.keep, choice.label, false)
        else pending = choice
    }
    pending?.let { choice ->
        ConfirmAction(
            "Keep messages: ${choice.label}", choice.confirmation.orEmpty(), "Change", { pending = null },
        ) { phone.setKeep(screen.place, screen.keep, choice.label, true) }
    }
}

private data class Decision(val title: String, val detail: String, val action: String, val apply: () -> Unit)

@Composable
private fun Access(m: Members, screen: Screen, phone: Phone, activity: MainActivity, close: () -> Unit) {
    val whole = m.channel.isEmpty()
    val where = if (whole) "this server" else "#${m.channel}"
    val act = { action: MemberAct -> phone.manage(m, action) }
    var decision by remember(m.server, m.channel, m.private, m.inviting, m.people, m.granted) {
        mutableStateOf<Decision?>(null)
    }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (m.canInvite) item { InviteForm(m, screen, phone, activity) }
        if (m.invites.isNotEmpty()) item { Section("Open invites · ${m.invites.size}", false) }
        items(m.invites, { it.code }) { invite ->
            Column {
                Text(invite.note, color = if (invite.ending) Failed else Body)
                Row {
                    CopyLink(invite.link)
                    TextButton({ activity.share(invite.link) }) { Text("Send") }
                    TextButton({ act(MemberAct.Cancel(invite.code)) }) { Text("Cancel invite", color = Failed) }
                }
                HorizontalDivider(color = Edge)
            }
        }
        if (m.inviting.isNotEmpty()) item {
            Section("Rules", false)
            if (!whole) Choice("Invite only", m.private) { restricted ->
                if (restricted) act(MemberAct.Entry(true))
                else decision = Decision("Open $where to all members?", "They can read all its kept messages.", "Open") {
                    act(MemberAct.Entry(false))
                }
            }
            Picker("Who can invite others", m.inviting, m.policies) { act(MemberAct.Inviting(it)) }
        }
        items(m.inviters) { person ->
            Choice("${person.name} @${person.handle} can invite", person.selected) { act(MemberAct.Select(person.user, it)) }
        }
        m.permissions?.let { rules ->
            item {
                Picker("Who can send files", rules.files, rules.choices) { act(MemberAct.Files(it)) }
                val current = rules.spaces.firstOrNull { it.bytes == rules.space }?.label ?: "${rules.space} bytes"
                Picker("Space for files · ${rules.used} used", current, rules.spaces.map { it.label }) { choice ->
                    act(MemberAct.Space(rules.spaces.first { it.label == choice }.bytes))
                }
                Picker("Who can share screens and cameras", rules.sharing, rules.choices) { act(MemberAct.Sharing(it)) }
            }
        }
        if (m.people.isNotEmpty()) item { Section("Members · ${m.people.size}", false) }
        items(m.people) { person ->
            val name = person.name + (if (person.handle.isEmpty()) "" else " @${person.handle}") + if (person.isMe) " (you)" else ""
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(name, color = Bright)
                    Text(person.note, color = Muted, style = MaterialTheme.typography.bodySmall)
                }
                if (person.removable) TextButton({
                    decision = Decision("Remove $name from $where?", "A new invite will be needed to return.", "Remove") {
                        act(MemberAct.Remove(person.user))
                    }
                }, Modifier.semantics { contentDescription = "Remove $name" }) { Text("Remove", color = Failed) }
            }
        }
        if (m.granted) item {
            TextButton({
                decision = Decision("Give up access to $where?", "You’ll need a new invite to return.", "Give up") {
                    act(MemberAct.GiveUp)
                    close()
                }
            }) { Text("Give up my access", color = Failed) }
        }
        if (!whole && screen.isOwner && m.inviting.isNotEmpty()) item {
            TextButton({
                decision = Decision("Delete $where?", "This deletes every message and all access for everyone.", "Delete") {
                    act(MemberAct.DeleteChannel)
                    close()
                }
            }) { Text("Delete channel", color = Failed) }
        }
    }
    decision?.let { ConfirmAction(it.title, it.detail, it.action, { decision = null }, it.apply) }
}

@Composable
internal fun CopyLink(link: String) {
    val context = LocalContext.current
    var copied by remember(link) { mutableStateOf(false) }
    TextButton({
        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(null, link))
        copied = true
    }) { Text(if (copied) "Copied" else "Copy link") }
}

@Composable
private fun InviteForm(m: Members, screen: Screen, phone: Phone, activity: MainActivity) {
    val invite = screen.invite?.takeIf { it.channel == m.channel }
    if (invite != null) {
        Text(invite.note, color = Muted)
        SelectionContainer { Text(invite.link, color = Bright, style = MaterialTheme.typography.bodySmall) }
        Row {
            CopyLink(invite.link)
            TextButton({ activity.share(invite.link) }) { Text("Send link") }
            TextButton({ phone.dismissInvite() }) { Text("Done") }
        }
        TextButton({ phone.cancelInvite() }) { Text("Cancel invite", color = Failed) }
        return
    }
    var count by remember { mutableStateOf(1) }
    var history by remember(screen.isOwner) { mutableStateOf(false) }
    Section(if (count == 1) "Invite one person" else "Invite $count people", false)
    Slider(
        count.toFloat(), { count = it.roundToInt() },
        Modifier.semantics { contentDescription = "Number of people" }, valueRange = 1f..100f, steps = 98,
    )
    if (m.channel.isNotEmpty() && screen.isOwner) Choice("Show what was kept before", history) { history = it }
    Button({ phone.manage(m, MemberAct.Invite(count.toUInt(), history)) }, shape = Round) { Text("Create invite link") }
}

@Composable
private fun Servers(screen: Screen, phone: Phone) {
    val change = { act: ServerAct -> phone.changeServers(screen.home, screen.layoutVersion, act) }
    var remove by remember(screen.layoutVersion) { mutableStateOf<Site?>(null) }
    var rename by remember(screen.layoutVersion) { mutableStateOf<Site?>(null) }
    var name by remember(screen.layoutVersion) { mutableStateOf("") }
    var url by remember(screen.layoutVersion) { mutableStateOf("") }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item { Text("Everyone here sees these servers and reaches them through the home server.", color = Muted) }
        item { Field("Name", name, { name = it }) }
        item { Field("Address · wss://host", url, { url = it }, type = KeyboardType.Uri) }
        item {
            Button({ change(ServerAct.Add(name.trim(), url.trim())) }, enabled = url.isNotBlank(), shape = Round) {
                Text("Add server")
            }
        }
        screen.serversProblem?.let { item { Text(it, color = Failed) } }
        if (screen.towerSlots.isNotEmpty()) item {
            Text("Tower · rooms are listed from the lift outward", color = Muted)
        }
        screen.towerSlots.forEachIndexed { index, slot ->
            if (slot.occupied) item {
                Column {
                    Text(slot.label, color = Bright)
                    if (screen.towerSlots.size > 1) Box {
                        var open by remember(screen.layoutVersion) { mutableStateOf(false) }
                        TextButton({ open = true }) { Text("Move or swap server") }
                        Options(open, { open = false }, screen.towerSlots.mapIndexedNotNull { to, target ->
                            if (index == to) null else target.label to { change(ServerAct.Swap(index.toUInt(), to.toUInt())) }
                        })
                    }
                    slot.rooms.forEachIndexed { room, name ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text("#$name", Modifier.weight(1f))
                            fun move(to: Int) = change(ServerAct.MoveRoom(index.toUInt(), room.toUInt(), to.toUInt()))
                            if (room > 0) TextButton({ move(room - 1) }) { Text("Closer") }
                            if (room < slot.rooms.lastIndex) TextButton({ move(room + 1) }) { Text("Farther") }
                        }
                    }
                }
            }
        }
        screen.sites.forEachIndexed { index, site ->
            item(site.url) {
                HorizontalDivider(color = Edge)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(site.name, color = Bright)
                        Text(site.url, color = Muted, style = MaterialTheme.typography.bodySmall)
                    }
                    val actions = buildList<Pair<String, () -> Unit>> {
                        if (site.canRename) add("Rename" to { rename = site })
                        if (site.url != screen.home) {
                            if (index > 1) add("Move up" to { change(ServerAct.Shift(site.url, false)) })
                            if (index < screen.sites.lastIndex) add("Move down" to { change(ServerAct.Shift(site.url, true)) })
                            add("Remove" to { remove = site })
                        }
                    }
                    if (actions.isNotEmpty()) Box {
                        var open by remember(screen.layoutVersion) { mutableStateOf(false) }
                        TextButton({ open = true }, Modifier.semantics { contentDescription = "Edit ${site.name}" }) { Text("Edit") }
                        Options(open, { open = false }, actions)
                    }
                }
            }
        }
    }
    remove?.let { site ->
        ConfirmAction("Remove ${site.name}?", "Everyone who is there will leave it.", "Remove", { remove = null }) {
            change(ServerAct.Remove(site.url))
        }
    }
    rename?.let { site ->
        var value by remember(site.url) { mutableStateOf(site.name) }
        AlertDialog(
            onDismissRequest = { rename = null },
            title = { Text("Rename ${site.name}") },
            text = { Field("Name", value, { value = it }) },
            confirmButton = {
                TextButton({ change(ServerAct.Rename(site.url, value.trim())); rename = null }) { Text("Save") }
            },
            dismissButton = { TextButton({ rename = null }) { Text("Cancel") } },
        )
    }
}
