package io.beamspeak

import android.Manifest.permission.POST_NOTIFICATIONS
import android.Manifest.permission.RECORD_AUDIO
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

class MainActivity : ComponentActivity() {
    /** Someone who has to agree to a speech recognition that is online. */
    private var asking by mutableStateOf<Recognition.Chosen?>(null)
    private val permission = registerForActivityResult(RequestMultiplePermissions()) { app.phone.joinVoice() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val clear = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(clear, clear)
        if (savedInstanceState == null) take(intent)
        setContent {
            Look {
                val screen = app.screen ?: return@Look
                if (screen.connected) Conversation(screen, app.log, app.phone, this)
                else Welcome(screen, app.phone)
                asking?.let { chosen ->
                    Consent(chosen, { asking = null }) {
                        asking = null
                        app.speech.trust(chosen)
                        app.phone.setCaptions(true)
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    private fun take(intent: Intent?) {
        val address = intent?.data?.toString() ?: return
        app.phone.signedIn(address)
    }

    fun signIn() {
        val name = "${Build.MANUFACTURER} ${Build.MODEL}".replaceFirstChar { it.uppercase() }
        val link = app.phone.signInLink(name) ?: return
        runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link))) }
            .onFailure { tell("There is no browser to sign in with.") }
    }

    /** Asks for the microphone first. Without it, the user can still listen. */
    fun joinVoice() {
        val wanted = buildList {
            if (!mayRecord()) add(RECORD_AUDIO)
            if (Build.VERSION.SDK_INT >= 33) add(POST_NOTIFICATIONS)
        }
        val missing = wanted.filter { checkSelfPermission(it) != android.content.pm.PackageManager.PERMISSION_GRANTED }
        if (missing.isEmpty()) app.phone.joinVoice() else permission.launch(missing.toTypedArray())
    }

    fun toggleCaptions(on: Boolean) {
        val recognition = app.speech.recognition()
        when {
            !on -> app.phone.setCaptions(false)
            recognition is Recognition.Missing -> tell("No captions: ${recognition.reason}.")
            app.speech.needsConsent(recognition) -> asking = recognition as Recognition.Chosen
            else -> app.phone.setCaptions(true)
        }
    }

    fun share(link: String) {
        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link)
        startActivity(Intent.createChooser(send, null))
    }

    private fun tell(what: String) = Toast.makeText(this, what, Toast.LENGTH_LONG).show()
}
