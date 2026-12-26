package io.beamspeak

import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import io.beamspeak.core.Phone
import io.beamspeak.core.Screen

fun host(url: String) = url.substringAfter("://").substringBefore('/')

/** Asks which server to connect to. */
@Composable
fun Welcome(screen: Screen, phone: Phone) = Surface(Modifier.fillMaxSize(), color = Color.Black) {
    var alias by rememberSaveable { mutableStateOf(screen.alias) }
    var server by rememberSaveable { mutableStateOf(screen.recent.firstOrNull().orEmpty()) }
    val connect = { if (server.isNotBlank()) phone.connect(server.trim(), alias.trim()) }
    Box(Modifier.safeDrawingPadding(), Alignment.Center) {
        Column(
            Modifier.verticalScroll(rememberScrollState()).widthIn(max = 420.dp).padding(24.dp),
            Arrangement.spacedBy(16.dp),
        ) {
            Image(painterResource(R.drawable.wordmark), "BeamSpeak", Modifier.fillMaxWidth())
            Text("Talk and write with everyone on a server.", color = Muted)
            Field("Your name (optional)", alias, { alias = it }, ImeAction.Next)
            Field("Server address or invite link", server, { server = it }, ImeAction.Go, KeyboardType.Uri, connect)
            Button(connect, Modifier.fillMaxWidth(), enabled = server.isNotBlank(), shape = RoundedCornerShape(10.dp)) {
                Text("Connect")
            }
            Column {
                Text(
                    "By connecting you agree to the terms, which do not tolerate abuse.", color = Muted,
                    style = MaterialTheme.typography.bodySmall,
                )
                Rules()
            }
            screen.trouble?.let { Text(it, color = Failed) }
            if (screen.recent.size > 1) Column {
                Text("Recent servers", Modifier.padding(vertical = 8.dp), style = MaterialTheme.typography.titleSmall)
                for (url in screen.recent) {
                    Row(
                        Modifier.fillMaxWidth().clickable { phone.connect(url, alias.trim()) }.padding(vertical = 12.dp),
                        Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
                    ) {
                        Sign(Glyph.Server, null)
                        Text(host(url))
                    }
                }
            }
        }
    }
}

@Composable
fun Field(
    label: String,
    text: String,
    change: (String) -> Unit,
    action: ImeAction = ImeAction.Go,
    type: KeyboardType = KeyboardType.Text,
    done: () -> Unit = {},
) = OutlinedTextField(
    text, change, Modifier.fillMaxWidth(),
    label = { Text(label) }, singleLine = true, shape = RoundedCornerShape(10.dp),
    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = type, imeAction = action),
    keyboardActions = if (action == ImeAction.Go) KeyboardActions(onGo = { done() }) else KeyboardActions.Default,
)

/** Before the user's words go to an app that could send them elsewhere. */
@Composable
fun Consent(chosen: Recognition.Chosen, cancel: () -> Unit, agree: () -> Unit) = AlertDialog(
    cancel,
    confirmButton = { TextButton(agree) { Text("Use ${chosen.name}") } },
    dismissButton = { TextButton(cancel) { Text("Cancel") } },
    title = { Text("Captions by ${chosen.name}") },
    text = {
        Text(
            "Android's settings name ${chosen.name} as the speech recognition of this phone. It would hear what you " +
                "say in voice. It can use the internet, so BeamSpeak cannot tell whether your words stay on the phone.",
        )
    },
)
