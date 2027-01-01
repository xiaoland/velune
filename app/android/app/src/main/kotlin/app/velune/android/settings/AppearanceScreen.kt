package app.velune.android

import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Card
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AppearanceScreen(preferences: AppearancePreferences, back: () -> Unit) {
    val appearance = LocalAppearance.current
    val spacing = appearance.spacingScale
    Scaffold(topBar = {
        TopAppBar(
            title = { Text(L10n.text("外观与显示")) },
            navigationIcon = {
                IconButton(onClick = back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = L10n.text("返回")) }
            },
        )
    }) { padding ->
        Column(
            modifier = Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 12.dp * spacing),
            verticalArrangement = Arrangement.spacedBy(12.dp * spacing),
        ) {
            SettingsGroup {
                LanguageChoice()
                SettingsDivider(16)
                SettingsChoice(L10n.text("显示密度"), AppearanceDensity.entries, appearance.density, AppearanceDensity::title) { density ->
                    preferences.update { it.copy(density = density) }
                }
            }
            SettingsGroup(L10n.text("字号")) {
                SettingsChoice(L10n.text("界面字号"), AppearanceSize.entries, appearance.ui, AppearanceSize::title) { size ->
                    preferences.update { it.copy(ui = size) }
                }
                SettingsDivider(16)
                SettingsChoice(L10n.text("消息字号"), AppearanceSize.entries, appearance.messages, AppearanceSize::title) { size ->
                    preferences.update { it.copy(messages = size) }
                }
                SettingsDivider(16)
                SettingsChoice(L10n.text("代码字号"), AppearanceSize.entries, appearance.code, AppearanceSize::title) { size ->
                    preferences.update { it.copy(code = size) }
                }
            }
            AppearancePreview(appearance)
            TextButton(onClick = preferences::reset, enabled = appearance != AppearanceValues()) {
                Text(L10n.text("恢复默认"))
            }
        }
    }
}

@Composable
private fun LanguageChoice() {
    val activity = checkNotNull(LocalActivity.current)
    var selected by remember(activity, LocalConfiguration.current) { mutableStateOf(AppLanguages.current(activity)) }
    // An explicit language and the system default can resolve to the same configuration.
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { selected = AppLanguages.current(activity) }
    SettingsChoice(L10n.text("界面语言"), AppLanguage.entries, selected, AppLanguage::title) { language ->
        if (language != selected) {
            AppLanguages.select(activity, language)
            selected = language
        }
    }
}

@Composable
private fun AppearancePreview(appearance: AppearanceValues) {
    val spacing = appearance.spacingScale
    Card(Modifier.fillMaxWidth()) {
        Column(
            Modifier.padding(16.dp * spacing),
            verticalArrangement = Arrangement.spacedBy(10.dp * spacing),
        ) {
            Text(L10n.text("实时预览"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.semantics { heading() })
            Text(L10n.text("新会话"), style = MaterialTheme.typography.titleMedium)
            Text(L10n.text("我会先检查当前项目的构建。"), style = BaseTypography.bodyLarge.scaled(appearance.messageScale))
            Surface(color = MaterialTheme.colorScheme.surfaceContainerHigh, shape = MaterialTheme.shapes.small, modifier = Modifier.fillMaxWidth()) {
                Text(
                    "git status --short",
                    style = BaseTypography.bodySmall.scaled(appearance.codeScale),
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier.padding(10.dp * spacing),
                )
            }
        }
    }
}
