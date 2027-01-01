package app.velune.android

import android.os.Bundle
import android.content.Intent
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.lifecycle.lifecycleScope
import app.velune.android.preview.PreviewAppearance
import app.velune.android.preview.PreviewGallery
import app.velune.bindings.application.UsageDisplay

class GalleryActivity : ComponentActivity() {
    private val deviceQuotaDisplay = mutableStateOf(UsageDisplay.USED)

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        readQuotaDisplay(intent)
    }

    private fun readQuotaDisplay(intent: Intent) {
        when (intent.getStringExtra("quota-display")) {
            "used" -> deviceQuotaDisplay.value = UsageDisplay.USED
            "remaining" -> deviceQuotaDisplay.value = UsageDisplay.REMAINING
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        readQuotaDisplay(intent)
        enableEdgeToEdge()
        val appearance = PreviewAppearance(this)
        val gallery = PreviewGallery(intent.getStringExtra("screen"), lifecycleScope, appearance, deviceQuotaDisplay)
        setContent {
            val values by appearance.draft.values.collectAsState()
            val page = gallery.current
            BackHandler(enabled = gallery.canGoBack, onBack = gallery::back)
            VeluneTheme(values) {
                Surface(Modifier.fillMaxSize()) {
                    ProvideAppSnackbars { key(page) { page.content(gallery) } }
                }
            }
        }
    }
}
