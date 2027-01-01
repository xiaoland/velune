package app.velune.android

import android.app.DownloadManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.Settings
import android.util.Log
import androidx.core.content.pm.PackageInfoCompat
import com.pouyaheydari.appupdater.directdownload.utils.downloadapk.APKFileProviderImpl
import com.pouyaheydari.appupdater.directdownload.utils.downloadapk.DownloadManagerRequestCreator
import com.pouyaheydari.appupdater.directdownload.utils.installapk.APKIntentFactory
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest

internal sealed interface UpdateStatus {
    data object Idle : UpdateStatus
    data object Checking : UpdateStatus
    data object Current : UpdateStatus
    data object CheckFailed : UpdateStatus
    data class Available(val release: AndroidRelease, val downloadFailed: Boolean = false) : UpdateStatus
    data class Downloading(val progress: Int? = null) : UpdateStatus
    data class Ready(val release: AndroidRelease, val needsPermission: Boolean = false) : UpdateStatus
    data class InstallFailed(val release: AndroidRelease) : UpdateStatus
}

internal class AppUpdates private constructor(
    private val context: Context,
    private val scope: CoroutineScope,
    private val installedBuild: Long,
    private val certificate: String,
) {
    private val preferences = context.getSharedPreferences("app-updates", Context.MODE_PRIVATE)
    private val downloads = context.getSystemService(DownloadManager::class.java)
    private val apk = File(context.cacheDir, "updates/Velune.apk")
    private val state = MutableStateFlow<UpdateStatus>(UpdateStatus.Idle)
    val status = state.asStateFlow()
    private val notice = Channel<String>(Channel.CONFLATED)
    val notices = notice.receiveAsFlow()

    fun checkForUpdate(automatic: Boolean = false) {
        if (state.value is UpdateStatus.Checking || state.value is UpdateStatus.Downloading ||
            state.value is UpdateStatus.Ready || state.value is UpdateStatus.InstallFailed) return
        val now = System.currentTimeMillis()
        val lastCheck = preferences.getLong("last-check", 0L)
        if (automatic && now - lastCheck in 0 until CHECK_INTERVAL) return
        preferences.edit().putLong("last-check", now).apply()
        state.value = UpdateStatus.Checking
        scope.launch {
            try {
                val release = withContext(Dispatchers.IO) { GitHubAndroidReleases().find(installedBuild, certificate) }
                state.value = if (release == null) UpdateStatus.Current else UpdateStatus.Available(release)
                if (automatic && release != null) notice.trySend(release.version)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                state.value = UpdateStatus.CheckFailed
            }
        }
    }

    fun download(release: AndroidRelease) {
        if ((state.value as? UpdateStatus.Available)?.release != release) return
        state.value = UpdateStatus.Downloading()
        scope.launch {
            try {
                withContext(Dispatchers.IO) { downloadAndVerify(release) }
                state.value = UpdateStatus.Ready(release)
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Log.w("VeluneAppUpdates", "APK download or verification failed", error)
                state.value = UpdateStatus.Available(release, downloadFailed = true)
            }
        }
    }

    private suspend fun downloadAndVerify(release: AndroidRelease) {
        preferences.getLong("download-id", -1L).takeIf { it != -1L }?.let { downloads.remove(it) }
        val staging = APKFileProviderImpl().getFile(context)
        if (staging.exists()) check(staging.delete())
        check(apk.parentFile?.let { it.isDirectory || it.mkdirs() } == true)
        if (apk.exists()) check(apk.delete())
        val request = DownloadManagerRequestCreator().create(
            Uri.parse(release.url), context, "Velune", L10n.text("正在下载更新"),
        ).setNotificationVisibility(DownloadManager.Request.VISIBILITY_HIDDEN)
        val id = downloads.enqueue(request)
        try {
            check(preferences.edit().putLong("download-id", id).commit())
            awaitDownload(id, release.bytes)
            val content = downloads.openDownloadedFile(id)
            ParcelFileDescriptor.AutoCloseInputStream(content).use { input ->
                apk.outputStream().buffered().use { output -> copyVerifiedUpdate(input, output, release) }
            }
            val info = checkNotNull(readArchive(context.packageManager, apk)) { "Cannot read APK archive" }
            check(info.packageName == context.packageName) { "APK application ID differs" }
            check(info.versionName == release.version && PackageInfoCompat.getLongVersionCode(info) == release.build) {
                "APK version differs from release metadata"
            }
            check(info.signerDigest() == certificate) { "APK signer differs from the installed app" }
        } catch (error: Exception) {
            apk.delete()
            throw error
        } finally {
            downloads.remove(id)
            preferences.edit().remove("download-id").apply()
        }
    }

    private suspend fun awaitDownload(id: Long, size: Long) {
        while (true) {
            val done = downloads.query(DownloadManager.Query().setFilterById(id)).use { row ->
                check(row.moveToFirst())
                val status = row.getInt(row.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS))
                check(status != DownloadManager.STATUS_FAILED)
                val progress = row.getLong(row.getColumnIndexOrThrow(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR))
                check(progress <= size)
                state.value = UpdateStatus.Downloading((progress * 100 / size).toInt())
                status == DownloadManager.STATUS_SUCCESSFUL
            }
            if (done) return
            delay(500)
        }
    }

    fun install(release: AndroidRelease, activity: Context) {
        if (!apk.isFile) {
            state.value = UpdateStatus.Available(release, downloadFailed = true)
            return
        }
        try {
            if (!activity.packageManager.canRequestPackageInstalls()) {
                state.value = UpdateStatus.Ready(release, needsPermission = true)
                activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}")))
                return
            }
            state.value = UpdateStatus.Ready(release)
            val intent = APKIntentFactory().getInstallAPKIntent(activity, apk, Build.VERSION.SDK_INT)
            intent.setDataAndType(intent.data, "application/vnd.android.package-archive")
            activity.startActivity(intent)
        } catch (_: Exception) {
            state.value = UpdateStatus.InstallFailed(release)
        }
    }

    companion object {
        private const val CHECK_INTERVAL = 24 * 60 * 60 * 1000L

        @Suppress("DEPRECATION")
        fun create(context: Context, scope: CoroutineScope): AppUpdates? {
            if (!BuildConfig.GITHUB_UPDATES || context.packageName != "app.velune.android" ||
                "arm64-v8a" !in Build.SUPPORTED_ABIS) return null
            val installed = context.packageManager.getPackageInfo(context.packageName, PackageManager.GET_SIGNING_CERTIFICATES)
            val signer = installed.signerDigest() ?: return null
            return AppUpdates(context, scope, PackageInfoCompat.getLongVersionCode(installed), signer)
        }
    }
}

internal fun copyVerifiedUpdate(input: InputStream, output: OutputStream, release: AndroidRelease) {
    val digest = MessageDigest.getInstance("SHA-256")
    val buffer = ByteArray(64 * 1024)
    var bytes = 0L
    while (true) {
        val count = input.read(buffer)
        if (count < 0) break
        bytes += count
        check(bytes <= release.bytes) { "APK exceeds the published size" }
        digest.update(buffer, 0, count)
        output.write(buffer, 0, count)
    }
    check(bytes == release.bytes) { "APK size differs from release metadata" }
    check(digest.digest().toHex() == release.sha256) { "APK digest differs from release metadata" }
}

@Suppress("DEPRECATION")
private fun readArchive(manager: PackageManager, file: File): PackageInfo? {
    val flags = PackageManager.GET_SIGNATURES or PackageManager.GET_SIGNING_CERTIFICATES
    return manager.getPackageArchiveInfo(file.absolutePath, flags)
}

private fun PackageInfo.signerDigest(): String? = signingInfo?.apkContentsSigners?.singleOrNull()?.let {
    MessageDigest.getInstance("SHA-256").digest(it.toByteArray()).toHex()
}

private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }
