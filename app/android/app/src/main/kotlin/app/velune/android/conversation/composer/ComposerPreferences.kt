package app.velune.android

import android.content.Context
import app.velune.bindings.application.ComposerInputState
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import android.util.AtomicFile
import org.json.JSONObject
import java.io.File

internal class ComposerPreferences(context: Context) {
    private val preferences = context.getSharedPreferences("composer-inputs", Context.MODE_PRIVATE)
    private val unreadable = mutableSetOf<String>()
    private val copies = CleanDraftIndex()

    init {
        val originals = JSONObject()
        val converted = mutableMapOf<String, String>()
        preferences.all.toSortedMap().forEach { (key, value) ->
            try {
                val text = value as String
                val json = JSONObject(text)
                val saved = if (json.getInt("version") == 1) {
                    originals.put(key, text)
                    SavedComposerInput.migrateLegacy(json).also { converted[key] = it.encode() }
                } else {
                    SavedComposerInput.decode(text)
                }
                copies.record(key, saved)
            } catch (_: Exception) {
                unreadable += key
            }
        }
        if (converted.isNotEmpty()) {
            try {
                backupLegacyComposer(context, originals)
                val edit = preferences.edit()
                converted.forEach { (key, value) -> edit.putString(key, value) }
                check(edit.commit())
            } catch (_: Exception) {
                unreadable += converted.keys
            }
        }
    }

    fun read(key: String): SavedComposerInput? {
        check(key !in unreadable) { L10n.text("无法读取或迁移本机草稿，原数据已保留。") }
        return preferences.getString(key, null)?.let(SavedComposerInput::decode)
    }

    fun save(key: String, value: SavedComposerInput) {
        if (key in unreadable) return
        preferences.edit().putString(key, value.encode()).apply()
        copies.record(key, value)
    }

    // 一次目录更新最多写一批。只解码确实变新的副本，不为其他会话创建草稿。
    fun updateOtherDrafts(peer: String, currentKey: String, directory: ComposerInputState) {
        val updates = copies.updates(peer, currentKey, directory) { key ->
            if (key in unreadable) null else read(key)
        }
        if (updates.isEmpty()) return
        val edit = preferences.edit()
        for ((key, value) in updates) edit.putString(key, value.encode())
        edit.apply()
        updates.forEach { (key, value) -> copies.record(key, value) }
    }

    suspend fun awaitSaved() = withContext(Dispatchers.IO) {
        check(preferences.edit().commit()) { L10n.text("无法保存本机草稿") }
    }

    fun removePromotedInput(key: String, inputId: String) {
        if (read(key)?.belongsToInput(inputId) == true) remove(key)
    }

    fun removePendingCreation(key: String, promoted: PendingComposerCreation) {
        val cached = read(key) ?: return
        if (cached.creation == promoted && cached.belongsToInput(promoted.inputId)) remove(key)
    }

    fun remove(key: String) {
        if (key in unreadable) return
        preferences.edit().remove(key).apply()
        copies.record(key, null)
    }

    private fun backupLegacyComposer(context: Context, originals: JSONObject) {
        val data = originals.toString().toByteArray(Charsets.UTF_8)
        val digest = java.security.MessageDigest.getInstance("SHA-256").digest(data).joinToString("") { "%02x".format(it) }
        val backup = AtomicFile(File(context.noBackupFilesDir, "migrations/composer-inputs-v1-$digest.json"))
        if (backup.baseFile.isFile && backup.readFully().contentEquals(data)) return
        val output = backup.startWrite()
        try {
            output.write(data)
            backup.finishWrite(output)
        } catch (error: Exception) {
            backup.failWrite(output)
            throw error
        }
        check(backup.readFully().contentEquals(data))
    }
}
