package io.beamspeak

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import io.beamspeak.core.ContactAct
import io.beamspeak.core.Phone
import io.beamspeak.core.Place
import io.beamspeak.core.Relation

const val TERMS = "https://beamspeak.io/terms"
const val PRIVACY = "https://beamspeak.io/privacy"

enum class Act(val label: String) {
    Report("Report"), Block("Block"), Delete("Delete"), Remove("Remove"), GiveUp("Give up"),
    NewLink("Replace"), EndLink("Turn off")
}

/** What the user is about to do to someone, to a message or channel, or to their contact link. */
class Matter(
    val act: Act,
    val place: Place,
    val name: String,
    val user: String,
    val number: ULong = 0u,
    val text: String = "",
)

/** Asks whether the user means it. */
@Composable
fun Ask(matter: Matter, phone: Phone, close: () -> Unit) {
    var reason by remember { mutableStateOf("") }
    val (title, meaning) = when (matter.act) {
        Act.Report -> "Report ${matter.name}?" to "The server and its owners will see your report" +
            (if (matter.text.isEmpty() && matter.number == 0uL) "" else " with this message") + ", and who sent it. They can answer only if they are your contacts."
        Act.Block -> "Block ${matter.name}?" to "You will not see or hear them or their agents any more, and they stop " +
            "being a contact. They are not told, and can still follow what you say in channels."
        Act.Delete -> "Delete this message?" to "It goes away for everyone."
        Act.Remove -> "Remove ${matter.name} from your contacts?" to "You can no longer write to or call each other, on " +
            "any server. Both of you keep what was written."
        Act.GiveUp -> "Give up access to #${matter.name}?" to "You need a new invite to come back."
        Act.NewLink -> "Replace your contact link?" to "The old one stops working."
        Act.EndLink -> "Turn off your contact link?" to "It stops working."
    }
    AlertDialog(
        close,
        confirmButton = {
            TextButton({
                matter.run {
                    when (act) {
                        Act.Report -> phone.report(place, user, number, text, reason.trim())
                        Act.Block -> phone.block(user, name, true)
                        Act.Delete -> phone.erase(place, number)
                        Act.Remove -> phone.contact(ContactAct.Remove(user))
                        Act.GiveUp -> phone.giveUp(name)
                        Act.NewLink -> phone.contact(ContactAct.Link(true))
                        Act.EndLink -> phone.contact(ContactAct.Link(false))
                    }
                }
                close()
            }) { Text(matter.act.label, color = Failed) }
        },
        dismissButton = { TextButton(close) { Text("Cancel") } },
        title = { Text(title) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(meaning)
                if (matter.act == Act.Report) Field("What is wrong? (optional)", reason, { reason = it })
            }
        },
    )
}

/** What the user can do about someone. `ask` is for what they have to be sure of. */
fun about(relation: Relation, user: String, name: String, phone: Phone, ask: (Act) -> Unit) = buildList<Pair<String, () -> Unit>> {
    when (relation) {
        Relation.STRANGER -> add("Ask to be a contact" to { phone.contact(ContactAct.Ask(user)) })
        Relation.ASKING -> add("Accept as a contact" to { phone.contact(ContactAct.Ask(user)) })
        Relation.ASKED -> add("Take back contact request" to { phone.contact(ContactAct.Remove(user)) })
        Relation.CONTACT -> {
            add("Write in private" to { phone.writeToContact(user) })
            add("Remove contact" to { ask(Act.Remove) })
        }
        else -> {}
    }
    add("Report" to { ask(Act.Report) })
    add(if (relation == Relation.BLOCKED) "Unblock" to { phone.block(user, name, false) } else "Block" to { ask(Act.Block) })
}

/** What to do about someone or something, by name. */
@Composable
fun Options(open: Boolean, close: () -> Unit, options: List<Pair<String, () -> Unit>>) =
    DropdownMenu(open, close, containerColor = Raised) {
        for ((label, act) in options) DropdownMenuItem({ Text(label, color = Bright) }, {
            close()
            act()
        })
    }

@Composable
fun Rules() {
    val pages = LocalUriHandler.current
    Row {
        TextButton({ pages.openUri(TERMS) }) { Text("Terms", color = Muted) }
        TextButton({ pages.openUri(PRIVACY) }) { Text("Privacy", color = Muted) }
    }
}
