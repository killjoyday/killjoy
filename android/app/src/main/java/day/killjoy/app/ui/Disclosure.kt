package day.killjoy.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.unit.dp
import day.killjoy.app.platform.Requirement

/**
 * In-app prominent disclosure shown before sending someone to Android settings
 * to grant a sensitive special-access permission.
 */
data class PermissionDisclosure(
    val title: String,
    val paragraphs: List<String>,
)

fun disclosureFor(requirement: Requirement): PermissionDisclosure? = when (requirement) {
    Requirement.Accessibility -> PermissionDisclosure(
        title = "Accessibility service disclosure",
        paragraphs = listOf(
            "Killjoy uses Android's Accessibility service to see which app is in front, whether a blocked app is in a floating mini viewer, and the address in a browser's address bar.",
            "It uses this only to count your screen time and enforce the rules you set.",
            "What it records stays on this phone unless you sign in or pair with another device, in which case it is encrypted on this phone before syncing to your other devices.",
            "It does not read what you type, passwords, messages, or other text on screen.",
        ),
    )
    Requirement.UsageAccess -> PermissionDisclosure(
        title = "Usage access disclosure",
        paragraphs = listOf(
            "Killjoy uses Android's Usage access to import the past week of app screen time and notice app switches while the accessibility service is off.",
            "What it records stays on this phone unless you sign in or pair with another device, in which case it is encrypted on this phone before syncing to your other devices.",
        ),
    )
    Requirement.NotificationAccess -> PermissionDisclosure(
        title = "Notification access disclosure",
        paragraphs = listOf(
            "Killjoy uses Android's Notification access to see which app posted a notification and when, so it can count notifications per app and track notification-triggered opens.",
            "What it records stays on this phone unless you sign in or pair with another device, in which case it is encrypted on this phone before syncing to your other devices.",
            "It never reads the title, sender, or text of any notification.",
        ),
    )
    Requirement.DeviceAdmin,
    Requirement.Notifications,
    Requirement.Battery,
    -> null
}

/**
 * Prominent disclosure dialog shown when someone turns on a sensitive
 * permission from Today or Settings (outside onboarding). Dismissing or
 * pressing Back always declines and never opens system settings.
 */
@Composable
fun DisclosureDialog(
    requirement: Requirement,
    onAgree: () -> Unit,
    onDecline: () -> Unit,
) {
    val disclosure = disclosureFor(requirement) ?: return
    AlertDialog(
        onDismissRequest = onDecline,
        containerColor = colors.page,
        titleContentColor = colors.ink,
        textContentColor = colors.ink,
        title = { Text(disclosure.title, style = KilljoyType.title, color = colors.ink) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                for (paragraph in disclosure.paragraphs) {
                    Text(paragraph, style = KilljoyType.body, color = colors.ink)
                }
            }
        },
        confirmButton = {
            TextAction("Agree and open settings", onClick = onAgree)
        },
        dismissButton = {
            TextAction("Decline", color = colors.soft, onClick = onDecline)
        },
    )
}
