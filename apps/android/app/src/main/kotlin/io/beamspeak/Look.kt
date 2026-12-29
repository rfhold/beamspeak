package io.beamspeak

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.beamspeak.core.Face
import kotlin.math.sqrt

// As in the other clients.
val Side = Color(0xff09090b)
val Plate = Color(0xff111114)
val Raised = Color(0xff17181b)
val Edge = Color(0xff1c1d20)
val Body = Color(0xffc4c7cd)
val Muted = Color(0xff9599a2)
val Bright = Color(0xfff1f3f7)
/** Where the user is, and what they can do. */
val You = Color(0xfffaf5eb)
/** What the app reports. */
val System = Color(0xffb3c7e6)
val Failed = Color(0xffff7a69)

fun nameColor(hue: Float) = Color.hsl(hue * 360 % 360, 0.5f, 0.75f)

@Composable
fun Look(content: @Composable () -> Unit) {
    val assets = LocalContext.current.assets
    val family = remember {
        FontFamily(
            Font("NotoSans-Regular.ttf", assets, FontWeight.Normal),
            Font("NotoSans-Medium.ttf", assets, FontWeight.Medium),
            Font("NotoSans-Bold.ttf", assets, FontWeight.Bold),
        )
    }
    val colors = darkColorScheme(
        primary = You, onPrimary = Color.Black, primaryContainer = Raised, onPrimaryContainer = Bright,
        secondary = System, onSecondary = Color.Black, secondaryContainer = Raised, onSecondaryContainer = Bright,
        background = Color.Black, onBackground = Body, surface = Color.Black, onSurface = Body,
        surfaceVariant = Plate, onSurfaceVariant = Muted, surfaceTint = Color.Transparent,
        surfaceContainerLowest = Color.Black, surfaceContainerLow = Side, surfaceContainer = Plate,
        surfaceContainerHigh = Plate, surfaceContainerHighest = Raised,
        outline = Color(0x33ffffff), outlineVariant = Edge, error = Failed, onError = Color.Black,
    )
    fun TextStyle.ours() = copy(fontFamily = family)
    val type = Typography().run {
        copy(
            titleLarge = titleLarge.ours(), titleMedium = titleMedium.ours(), titleSmall = titleSmall.ours(),
            headlineSmall = headlineSmall.ours(),
            bodyLarge = bodyLarge.ours(), bodyMedium = bodyMedium.ours(), bodySmall = bodySmall.ours(),
            labelLarge = labelLarge.ours(), labelMedium = labelMedium.ours(), labelSmall = labelSmall.ours(),
        )
    }
    MaterialTheme(colorScheme = colors, typography = type, content = content)
}

/** The pattern of dots that stands for a name. */
@Composable
fun Dots(face: Face, size: Dp = 28.dp, modifier: Modifier = Modifier) {
    val color = nameColor(face.hue)
    Canvas(modifier.size(size)) {
        val across = sqrt(face.dots.size.toFloat()).toInt()
        val step = this.size.width / across
        face.dots.forEachIndexed { index, lit ->
            val at = Offset((index % across + 0.5f) * step, (index / across + 0.5f) * step)
            drawCircle(if (lit) color else color.copy(alpha = 0.13f), step * 0.38f, at)
        }
    }
}

/** Outlines from Lucide, on 24 by 24. */
enum class Glyph(vararg paths: String) {
    Mic("M12 19v3", "M19 10v2a7 7 0 0 1-14 0v-2", "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"),
    MicOff(
        "M12 19v3", "M15 9.34V5a3 3 0 0 0-5.68-1.33", "M16.95 16.95A7 7 0 0 1 5 12v-2",
        "M18.89 13.23A7 7 0 0 0 19 12v-2", "m2 2 20 20", "M9 9v3a3 3 0 0 0 5.12 2.12",
    ),
    Call(
        "M13.832 16.568a1 1 0 0 0 1.213-.303l.355-.465A2 2 0 0 1 17 15h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2A18 18 0 0 1 " +
            "2 4a2 2 0 0 1 2-2h3a2 2 0 0 1 2 2v3a2 2 0 0 1-.8 1.6l-.468.351a1 1 0 0 0-.292 1.233 14 14 0 0 0 6.392 6.384",
    ),
    HangUp(
        "M10.1 13.9a14 14 0 0 0 3.732 2.668 1 1 0 0 0 1.213-.303l.355-.465A2 2 0 0 1 17 15h3a2 2 0 0 1 2 2v3a2 2 0 0 " +
            "1-2 2 18 18 0 0 1-12.728-5.272",
        "M22 2 2 22",
        "M4.76 13.582A18 18 0 0 1 2 4a2 2 0 0 1 2-2h3a2 2 0 0 1 2 2v3a2 2 0 0 1-.8 1.6l-.468.351a1 1 0 0 0-.292 1.233 " +
            "14 14 0 0 0 .244.473",
    ),
    Captions(
        "M5 5h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z", "M7 15h4M15 15h2M7 11h2M13 11h4",
    ),
    People(
        "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2", "M16 3.128a4 4 0 0 1 0 7.744", "M22 21v-2a4 4 0 0 0-3-3.87",
        "M5 7a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
    ),
    User("M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2", "M8 7a4 4 0 1 0 8 0a4 4 0 1 0-8 0"),
    Lock("M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2z", "M7 11V7a5 5 0 0 1 10 0v4"),
    Send(
        "M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 " +
            "0 0 1 1.112 1.11z",
        "m21.854 2.147-10.94 10.939",
    ),
    Hash("M4 9H20", "M4 15H20", "M10 3L8 21", "M16 3L14 21"),
    Message("M7.9 20A9 9 0 1 0 4 16.1L2 22Z"),
    Leave("m16 17 5-5-5-5", "M21 12H9", "M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"),
    Server(
        "M4 2h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z",
        "M4 14h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2z", "M6 6h.01", "M6 18h.01",
    ),
    Menu("M4 6h16", "M4 12h16", "M4 18h16"),
    Paperclip(
        "m16 6-8.414 8.586a2 2 0 0 0 2.829 2.829l8.414-8.586a4 4 0 1 0-5.657-5.657l-8.379 8.551a6 6 0 1 0 8.485 " +
            "8.485l8.379-8.551",
    ),
    File(
        "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 " +
            "1-2 2z",
        "M14 2v5a1 1 0 0 0 1 1h5",
    ),
    Download("M12 15V3", "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4", "m7 10 5 5 5-5"),
    Play("M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"),
    Pause("M8 4v16", "M16 4v16"),
    Screen(
        "m9 10 3-3 3 3", "M12 13V7", "M4 3h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z", "M12 17v4", "M8 21h8",
    ),
    Camera(
        "m16 13 5.223 3.482a.5.5 0 0 0 .777-.416V7.87a.5.5 0 0 0-.752-.432L16 10.5",
        "M4 6h10a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2z",
    ),
    Flip("m17 2 4 4-4 4", "M3 11v-1a4 4 0 0 1 4-4h14", "m7 22-4-4 4-4", "M21 13v1a4 4 0 0 1-4 4H3"),
    Maximize("M8 3H5a2 2 0 0 0-2 2v3", "M21 8V5a2 2 0 0 0-2-2h-3", "M3 16v3a2 2 0 0 0 2 2h3", "M16 21h3a2 2 0 0 0 2-2v-3"),
    Close("M18 6 6 18", "m6 6 12 12"),
    More("M12 5h.01", "M12 12h.01", "M12 19h.01"),
    Voice("M2 10v3", "M6 6v11", "M10 3v18", "M14 8v7", "M18 5v13", "M22 10v3"),
    ;

    val image: ImageVector = ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).apply {
        for (path in paths) {
            addPath(
                addPathNodes(path), stroke = SolidColor(Color.White), strokeLineWidth = 1.8f,
                strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round,
            )
        }
    }.build()
}

/** `label` is for screen readers; null where words say the same. */
@Composable
fun Sign(glyph: Glyph, label: String?, tint: Color = Muted, size: Dp = 20.dp) =
    Icon(glyph.image, label, Modifier.size(size), tint)
