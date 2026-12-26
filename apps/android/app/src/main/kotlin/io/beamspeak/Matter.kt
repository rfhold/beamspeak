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
import io.beamspeak.core.Phone
import io.beamspeak.core.Place

const val TERMS = "https://beamspeak.io/terms"
const val PRIVACY = "https://beamspeak.io/privacy"

enum class Act { Report, Block, Delete }

/** What the user is about to do to someone, or to a message of theirs. */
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
        Act.Report -> "Report ${matter.name}?" to "The owners of this server will see your report" +
            (if (matter.text.isEmpty()) "" else " with this message") + ", and who sent it. They can answer you in private."
        Act.Block -> "Block ${matter.name}?" to "You will not see or hear them or their agents any more. They are not " +
            "told, and can still follow what you say in channels."
        Act.Delete -> "Delete this message?" to "It goes away for everyone."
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
                    }
                }
                close()
            }) { Text(matter.act.name, color = Failed) }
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
