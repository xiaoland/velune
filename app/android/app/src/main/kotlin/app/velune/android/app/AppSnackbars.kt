package app.velune.android

import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf

internal class AppSnackbars(val state: SnackbarHostState, val host: @Composable () -> Unit)

internal val LocalAppSnackbars = staticCompositionLocalOf<AppSnackbars> { error(L10n.text("缺少应用提示区域")) }

@Composable
internal fun ProvideAppSnackbars(content: @Composable () -> Unit) {
    val snackbars = remember {
        val state = SnackbarHostState()
        AppSnackbars(state, movableContentOf { SnackbarHost(state) })
    }
    CompositionLocalProvider(LocalAppSnackbars provides snackbars, content = content)
}
