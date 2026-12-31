package io.beamspeak

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.beamspeak.core.ContactAct
import io.beamspeak.core.Face
import io.beamspeak.core.Invitation
import io.beamspeak.core.Phone
import io.beamspeak.core.Relation
import io.beamspeak.core.Screen

/** Where the user begins: their contacts, and who may find or ask them. */
@Composable
fun Home(screen: Screen, phone: Phone, activity: MainActivity, modifier: Modifier, ask: (Matter) -> Unit) = Column(
    modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(16.dp),
) {
    val book = screen.book
    val small = MaterialTheme.typography.bodySmall
    Text(
        if (screen.inTower) "People in the tower can see your position while you use these panels."
        else "Choose a channel to read and talk. Reading quietly keeps your presence private.",
        color = Muted,
    )
    if (book.available && book.known && book.people.isEmpty()) {
        Spacer(Modifier.height(12.dp))
        Text("No contacts yet. Nobody can write to you in private until you accept them.", color = Muted)
    }
    Known("Requests", book.asking) { face ->
        TextButton({ phone.contact(ContactAct.Decline(face.user)) }, named("Decline", face)) { Text("Decline", color = Muted) }
        Button({ phone.contact(ContactAct.Ask(face.user)) }, named("Accept", face), shape = Round) { Text("Accept") }
    }
    Known("Contacts", book.people) { face ->
        if (face.online) Text("Online", color = System, style = small)
        if (screen.hasDirects) IconButton({ phone.writeToContact(face.user) }) {
            Sign(Glyph.Message, "Write to ${face.name} in private")
        }
        val matter = { act: Act -> ask(Matter(act, screen.place, face.handle, face.user)) }
        Box {
            var open by remember { mutableStateOf(false) }
            IconButton({ open = true }) { Sign(Glyph.More, "Options for ${face.name}") }
            Options(open, { open = false }, listOf("Remove contact" to { matter(Act.Remove) }, "Block" to { matter(Act.Block) }))
        }
    }
    Known("Asked", book.asked) { face ->
        TextButton({ phone.contact(ContactAct.Remove(face.user)) }, named("Take back", face)) { Text("Take back") }
    }
    Known("Blocked", book.blocked) { face ->
        TextButton({ phone.block(face.user, face.handle, false) }, named("Unblock", face)) { Text("Unblock") }
    }
    if (book.available) {
        Section("Add a contact", false)
        Adding(screen, phone, activity) { ask(Matter(it, screen.place, "", "")) }
        Section("What others can see", false)
        Visible(screen, phone)
    }
    Section("Notifications", false)
    val context = LocalContext.current
    TextButton({
        context.startActivity(android.content.Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, context.packageName))
    }) { Text("Manage messages, mentions and calls") }
    Spacer(Modifier.height(24.dp))
}

/** A button like others beside it says whom it is about. */
private fun named(act: String, face: Face) = Modifier.semantics { contentDescription = "$act ${face.name}" }

@Composable
private fun Known(title: String, people: List<Face>, acts: @Composable (Face) -> Unit) {
    if (people.isEmpty()) return
    Section(title, false)
    Panel { for (face in people) Someone(face) { acts(face) } }
}

@Composable
private fun Someone(face: Face, acts: @Composable () -> Unit) = Row(
    Modifier.fillMaxWidth().heightIn(min = 52.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
) {
    Dots(face)
    Text(face.name, Modifier.weight(1f).padding(start = 4.dp), Bright, maxLines = 1, overflow = TextOverflow.Ellipsis)
    acts()
}

@Composable
private fun Panel(content: @Composable ColumnScope.() -> Unit) =
    Column(Modifier.fillMaxWidth().clip(Round).background(Plate).padding(14.dp, 6.dp), content = content)

@Composable
private fun Adding(screen: Screen, phone: Phone, activity: MainActivity, ask: (Act) -> Unit) = Panel {
    val book = screen.book
    val small = MaterialTheme.typography.bodySmall
    val pages = LocalUriHandler.current
    val focus = LocalFocusManager.current
    var link by remember { mutableStateOf("") }
    val open = {
        if (link.isNotBlank()) {
            phone.openLink(link.trim())
            link = ""
            // The keyboard would cover whose link it is.
            focus.clearFocus()
        }
    }
    Column(Modifier.padding(vertical = 8.dp), Arrangement.spacedBy(12.dp)) {
        Text(
            "You can write to and call each other once both of you accept. In a channel, the options of a message also " +
                "let you ask its author.", color = Muted, style = small,
        )
        Field("Contact or invite link", link, { link = it }, done = open)
        if (screen.inTower) Text("Opening an invite ends your tower visit.", color = Muted, style = small)
        if (link.isNotBlank()) Button(open, shape = Round) { Text("Open link") }
        book.invited?.let { owner ->
            Someone(owner) {}
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Button({ phone.contact(ContactAct.AskInvited) }, shape = Round) { Text("Ask to be a contact") }
                TextButton({ phone.contact(ContactAct.Dismiss) }) { Text("Not now", color = Muted) }
            }
        }
        book.problem?.let { Text(it, color = Failed) }
        Text("Whoever has your link can ask to be your contact. You decide who is.", color = Muted, style = small)
        if (book.link.isEmpty()) {
            Button({ phone.contact(ContactAct.Link(true)) }, shape = Round) { Text("Create my contact link") }
            return@Column
        }
        SelectionContainer { Text(book.link, color = Bright, style = small) }
        CopyLink(book.link)
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Button({ activity.share(book.link) }, shape = Round) { Text("Send link") }
            TextButton({ pages.openUri(book.link) }) { Text("Show QR code") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            TextButton({ ask(Act.NewLink) }) { Text("Replace link", color = Muted) }
            TextButton({ ask(Act.EndLink) }) { Text("Turn off", color = Failed) }
        }
    }
}

@Composable
private fun Visible(screen: Screen, phone: Phone) = Panel {
    val book = screen.book
    Choice("Show my contacts when I am online, but not where", book.sharesStatus) { phone.contact(ContactAct.ShareStatus(it)) }
    if (screen.isGuest || !screen.online) return@Panel
    Choice("Let members of this server find me by name", book.discoverable) { phone.setDiscoverable(it) }
    var name by remember { mutableStateOf("") }
    Column(Modifier.padding(bottom = 8.dp)) {
        Field("Find a member by name", name, { name = it }) { phone.searchPeople(name) }
        TextButton({ phone.searchPeople(name) }, enabled = name.isNotBlank()) { Text("Find") }
        val found = book.found ?: return@Column
        if (found.isEmpty()) {
            Text("Nobody by that name lets others find them here.", Modifier.padding(top = 8.dp), Muted)
        }
        for (face in found) Someone(face) {
            val label = when (face.relation) {
                Relation.STRANGER -> "Ask"
                Relation.ASKING -> "Accept"
                Relation.CONTACT -> return@Someone Text("Contact", color = Muted)
                Relation.ASKED -> return@Someone Text("Asked", color = Muted)
                Relation.BLOCKED -> return@Someone Text("Blocked", color = Muted)
                else -> return@Someone
            }
            TextButton({ phone.contact(ContactAct.Ask(face.user)) }, named(label, face)) { Text(label) }
        }
    }
}

@Composable
fun Choice(label: String, on: Boolean, change: (Boolean) -> Unit) = Row(
    Modifier.fillMaxWidth().heightIn(min = 52.dp).toggleable(on, role = Role.Switch, onValueChange = change),
    Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
) {
    Text(label, Modifier.weight(1f))
    Switch(on, null)
}

/** What an invite leads to, before the user accepts it. */
@Composable
fun Invited(invitation: Invitation, screen: Screen, phone: Phone, modifier: Modifier) = Column(
    modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(16.dp), Arrangement.spacedBy(16.dp),
) {
    Text(invitation.title, color = Bright, style = MaterialTheme.typography.titleLarge)
    Text(invitation.text)
    if (screen.inTower) Text("After accepting, open the channel from Channels.")
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button({ phone.acceptInvite() }, enabled = !screen.waiting, shape = Round) { Text("Accept invite") }
        TextButton({ phone.declineInvite() }) { Text("Not now", color = Muted) }
    }
}
