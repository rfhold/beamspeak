package io.beamspeak

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import io.beamspeak.core.isWeb
import io.beamspeak.core.linkMentions

private val inline = Regex(
    """`[^`\n]+`|!?\[([^\]\n]+)]\(([^()\s]+)\)|<([Hh][Tt][Tt][Pp][Ss]?://[^\s<>]+)>|\*\*[^\n]+?\*\*|~~[^\n]+?~~|\*[^*\n]+\*""",
)

/** Keep code and HTML inert and never fetch an inline image. */
@Composable
internal fun MessageText(text: String) {
    val pages = LocalUriHandler.current
    var target by remember(text) { mutableStateOf<String?>(null) }
    val content = remember(text) {
        val code = SpanStyle(fontFamily = FontFamily.Monospace, background = Plate)
        val bold = SpanStyle(fontWeight = FontWeight.Bold)
        val link = TextLinkStyles(SpanStyle(color = You, textDecoration = TextDecoration.Underline))
        buildAnnotatedString {
            var fence = false
            linkMentions(text).lines().forEachIndexed { index, line ->
                if (index != 0) append('\n')
                if (line.trimStart().startsWith("```")) {
                    fence = !fence
                    return@forEachIndexed
                }
                if (fence || line.startsWith("    ")) {
                    withStyle(code) { append(line) }
                    return@forEachIndexed
                }
                val heading = line.takeWhile { it == '#' }.length
                var start = 0
                if (heading in 1..6 && line.getOrNull(heading) == ' ') {
                    pushStyle(bold)
                    start = heading + 1
                }
                for (match in inline.findAll(line, start)) {
                    append(line.substring(start, match.range.first))
                    val token = match.value
                    val address = match.groupValues[2].ifEmpty { match.groupValues[3] }
                    val label = match.groupValues[1].ifEmpty { address }
                    when {
                        token.startsWith("!") -> append(label)
                        address.startsWith("mention:") && label == "@${address.removePrefix("mention:")}" ->
                            withStyle(SpanStyle(color = You, fontWeight = FontWeight.Medium)) { append(label) }
                        address.isNotEmpty() && isWeb(address) ->
                            withLink(LinkAnnotation.Clickable(address, link) { target = address }) { append(label) }
                        address.isNotEmpty() -> append(token)
                        token.startsWith("`") -> withStyle(code) { append(token.drop(1).dropLast(1)) }
                        token.startsWith("**") -> withStyle(bold) { append(token.drop(2).dropLast(2)) }
                        token.startsWith("~~") -> withStyle(SpanStyle(textDecoration = TextDecoration.LineThrough)) {
                            append(token.drop(2).dropLast(2))
                        }
                        else -> withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { append(token.drop(1).dropLast(1)) }
                    }
                    start = match.range.last + 1
                }
                append(line.substring(start))
                if (heading in 1..6 && line.getOrNull(heading) == ' ') pop()
            }
        }
    }
    Text(content)
    target?.let { url ->
        AlertDialog(
            onDismissRequest = { target = null },
            title = { Text("Open in browser?") },
            text = { Text(url) },
            confirmButton = {
                TextButton({ target = null; runCatching { pages.openUri(url) } }) { Text("Open") }
            },
            dismissButton = { TextButton({ target = null }) { Text("Cancel") } },
        )
    }
}
