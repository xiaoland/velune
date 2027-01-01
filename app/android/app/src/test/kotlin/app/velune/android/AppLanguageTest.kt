package app.velune.android

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AppLanguageTest {
    @Test
    fun languageChoicesKeepTheirOwnNamesAndRoundTripThroughBothStores() {
        assertEquals(
            listOf("zh-Hans" to "简体中文", "zh-Hant-TW" to "繁體中文（台灣）", "en" to "English"),
            AppLanguage.entries.filter { it != AppLanguage.System }.map { it.tag to it.title },
        )
        for (choice in AppLanguage.entries) {
            assertEquals(choice, AppLanguage.fromSavedTag(choice.tag))
            assertEquals(choice, AppLanguage.fromLocale(choice.tag?.let(Locale::forLanguageTag)))
        }
    }

    @Test
    fun followSystemIsDistinctFromAnExplicitLanguage() {
        assertNull(AppLanguage.System.tag)
        assertEquals(AppLanguage.System, AppLanguage.fromSavedTag(null))
        assertEquals(AppLanguage.System, AppLanguage.fromSavedTag("obsolete"))
        assertEquals(AppLanguage.System, AppLanguage.fromLocale(null))
        assertEquals(AppLanguage.System, AppLanguage.fromLocale(Locale.JAPAN))
        assertEquals(AppLanguage.English, AppLanguage.fromLocale(Locale.US))
    }

    @Test
    fun androidRegionalSelectionsUseScriptBeforeRegion() {
        for (tag in listOf("zh", "zh-CN", "zh-SG", "zh-Hans-TW")) {
            assertEquals(tag, AppLanguage.Simplified, AppLanguage.fromLocale(Locale.forLanguageTag(tag)))
        }
        for (tag in listOf("zh-TW", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-CN")) {
            assertEquals(tag, AppLanguage.Traditional, AppLanguage.fromLocale(Locale.forLanguageTag(tag)))
        }
    }
}
