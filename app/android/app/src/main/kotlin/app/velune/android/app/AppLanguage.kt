package app.velune.android

import android.app.Activity
import android.app.LocaleManager
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.LocaleList
import java.util.Locale

internal enum class AppLanguage(val tag: String?, private val nativeName: String? = null) {
    System(null),
    Simplified("zh-Hans", "简体中文"),
    Traditional("zh-Hant-TW", "繁體中文（台灣）"),
    English("en", "English");

    val title: String get() = nativeName ?: L10n.text("跟随系统")

    companion object {
        fun fromSavedTag(tag: String?): AppLanguage = entries.firstOrNull { it.tag == tag } ?: System

        fun fromLocale(locale: Locale?): AppLanguage = when (locale?.language) {
            "en" -> English
            "zh" -> when (locale.script) {
                "Hant" -> Traditional
                "Hans" -> Simplified
                else -> when (locale.country) {
                    "TW", "HK", "MO" -> Traditional
                    else -> Simplified
                }
            }
            else -> System
        }
    }
}

internal object AppLanguages {
    private const val KEY = "language"

    fun current(context: Context): AppLanguage {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val locales = checkNotNull(context.getSystemService(LocaleManager::class.java)).applicationLocales
            return AppLanguage.fromLocale(if (locales.isEmpty) null else locales[0])
        }
        return saved(context)
    }

    fun select(activity: Activity, language: AppLanguage) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val manager = checkNotNull(activity.getSystemService(LocaleManager::class.java))
            manager.applicationLocales = language.tag?.let(LocaleList::forLanguageTags) ?: LocaleList.getEmptyLocaleList()
        } else {
            activity.appearancePreferences().edit().putString(KEY, language.tag).apply()
            // Only the settings screen requests this. Reattach native resources and retain the ViewModel.
            activity.recreate()
        }
    }

    // Transfer the pre-13 preference once, without replacing a choice already made in Settings.
    fun migrate(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val preferences = context.appearancePreferences()
        if (!preferences.contains(KEY)) return
        val manager = checkNotNull(context.getSystemService(LocaleManager::class.java))
        val tag = saved(context).tag
        if (tag != null && manager.applicationLocales.isEmpty) manager.applicationLocales = LocaleList.forLanguageTags(tag)
        preferences.edit().remove(KEY).apply()
    }

    fun localizedContext(base: Context): Context {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) return base
        val context = saved(base).tag?.let { tag ->
            base.createConfigurationContext(Configuration().apply { setLocale(Locale.forLanguageTag(tag)) })
        } ?: base
        // DateUtils and other context-free formatters read the process default.
        LocaleList.setDefault(context.resources.configuration.locales)
        return context
    }

    private fun saved(context: Context): AppLanguage =
        AppLanguage.fromSavedTag(context.appearancePreferences().getString(KEY, null))
}
