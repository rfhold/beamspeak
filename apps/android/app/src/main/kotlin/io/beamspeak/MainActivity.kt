package io.beamspeak

import android.Manifest.permission.CAMERA
import android.Manifest.permission.POST_NOTIFICATIONS
import android.Manifest.permission.RECORD_AUDIO
import android.content.Intent
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

class MainActivity : ComponentActivity() {
    var openTowerPanel by mutableStateOf(false)
    var foreground by mutableStateOf(false)
        private set
    private val permission = registerForActivityResult(RequestMultiplePermissions()) {
        val act = wanted
        wanted = null
        if (app.screen != null) act?.invoke(this)
    }
    private val projection = registerForActivityResult(StartActivityForResult()) {
        if (app.screen?.canShare != true || !it.isAllowed()) return@registerForActivityResult
        // Android wants to see the service do that before it lets anyone have the screen.
        if (VoiceService.capture(screen = true)) app.shares.shareScreen(it) else tell("Nothing is shared.")
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val clear = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(clear, clear)
        if (savedInstanceState == null) {
            wanted = null
            take(intent)
        }
        setContent {
            Look {
                val screen = app.screen
                val isPrivate = screen?.connected == true && screen.place.isPrivate
                LaunchedEffect(isPrivate) { if (isPrivate) askForNotices() }
                if (screen == null) LockedProfile {
                    app.openProfile()
                    if (app.screen != null) {
                        take(intent)
                        app.phone.setAttentive(foreground)
                    }
                }
                else if (screen.connected) TowerHost(screen, app.phone, this)
                else Welcome(screen, app.phone)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    override fun onStart() {
        super.onStart()
        app.shares.visible = true
    }

    override fun onStop() {
        app.shares.visible = false
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        foreground = true
        if (app.screen != null) app.phone.setAttentive(true)
    }

    override fun onPause() {
        foreground = false
        if (app.screen != null) app.phone.setAttentive(false)
        super.onPause()
    }

    private fun take(intent: Intent?) {
        if (intent?.action == OPEN || intent?.action == ANSWER) {
            val (server, scope) = app.notices.placeOf(intent) ?: return
            if (app.screen == null) return
            if (intent.action == ANSWER) {
                answer(server, scope)
            } else {
                openTowerPanel = app.screen?.let { it.inTower && it.home == server } == true
                app.phone.open(server, scope)
            }
            return
        }
        val address = intent?.data?.toString() ?: return
        if (app.screen != null) app.phone.signedIn(address)
    }

    fun signIn() {
        val name = "${Build.MANUFACTURER} ${Build.MODEL}".replaceFirstChar { it.uppercase() }
        val link = app.phone.signInLink(name) ?: return
        runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link))) }
            .onFailure { tell("There is no browser to sign in with.") }
    }

    fun joinVoice() {
        val from = app.screen ?: return
        talk {
            val now = app.screen ?: return@talk
            if (from.place == now.place && from.inTower == now.inTower) app.phone.joinVoice()
        }
    }

    fun answer(server: String, scope: String) = talk {
        openTowerPanel = app.screen?.let { it.inTower && it.home == server } == true
        app.phone.answer(server, scope)
    }

    /** Asks for the microphone first. Without it, the user can still listen. */
    private fun talk(join: () -> Unit) = ask(listOf(RECORD_AUDIO) + notices) { join() }

    /** People expect to hear of answers once they have written to someone. */
    private fun askForNotices() {
        if (hasAsked) return
        hasAsked = true
        ask(notices) {}
    }

    /** Goes on whatever the answer is. */
    private fun ask(needed: List<String>, act: MainActivity.() -> Unit) {
        val missing = needed.filter { checkSelfPermission(it) != PERMISSION_GRANTED }
        if (missing.isEmpty()) return act()
        // The system asks only once at a time.
        if (wanted != null) {
            wanted = { ask(needed, act) }
            return
        }
        wanted = act
        permission.launch(missing.toTypedArray())
    }

    /** The system asks what to show. */
    fun shareScreen() {
        val ask = getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent()
        runCatching { projection.launch(ask) }.onFailure { tell("This phone cannot share its screen.") }
    }

    fun shareCamera() = ask(listOf(CAMERA)) {
        when {
            checkSelfPermission(CAMERA) != PERMISSION_GRANTED -> tell("BeamSpeak may not use the camera.")
            VoiceService.capture(camera = true) -> app.shares.shareCamera()
            else -> tell("Nothing is shared.")
        }
    }

    fun toggleCaptions(on: Boolean) {
        val recognition = app.speech.recognition()
        when {
            !on -> app.phone.setCaptions(false)
            recognition is Recognition.Missing -> tell("No captions: ${recognition.reason}.")
            else -> app.phone.setCaptions(true)
        }
    }

    fun share(link: String) {
        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link)
        startActivity(Intent.createChooser(send, null))
    }

    private fun tell(what: String) = Toast.makeText(this, what, Toast.LENGTH_LONG).show()

    // These outlive the activity, which a turn of the phone replaces.
    private companion object {
        /** What the user wants once they have answered about the permissions. */
        var wanted: (MainActivity.() -> Unit)? = null
        var hasAsked = false
        val notices = if (Build.VERSION.SDK_INT >= 33) listOf(POST_NOTIFICATIONS) else emptyList()
    }
}
