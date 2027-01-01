package app.velune.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** A browser can outlive MainActivity's five-second background grace period. */
class PortForwardService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val hub get() = (application as VeluneAndroid).hub
    private val manager get() = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

    override fun onCreate() {
        super.onCreate()
        val title = L10n.text("端口转发")
        manager.createNotificationChannel(NotificationChannel(CHANNEL, title, NotificationManager.IMPORTANCE_LOW))
        scope.launch {
            hub.state.map { !it?.portForwards.isNullOrEmpty() }.distinctUntilChanged().collect { active ->
                if (!active) stopSelf()
            }
        }
    }

    private fun showNotification() {
        val title = L10n.text("端口转发")
        val open = Intent(this, MainActivity::class.java).setAction(MANAGE)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val stop = Intent(this, PortForwardService::class.java).setAction(STOP)
        val notification = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_launcher_foreground)
            .setContentTitle(title)
            .setContentText(L10n.text("正在转发，点按管理端口"))
            .setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
            .addAction(Notification.Action.Builder(null, L10n.text("全部停止"),
                PendingIntent.getService(this, 0, stop, PendingIntent.FLAG_IMMUTABLE)).build())
            .setOngoing(true)
            .setShowWhen(false)
            .build()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } else {
            startForeground(NOTIFICATION, notification)
        }
        hub.forwardingService.value = true
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) {
            val ids = hub.state.value?.portForwards.orEmpty().map { it.id }
            if (ids.isNotEmpty()) scope.launch {
                try {
                    hub.perform { endpoint -> ids.forEach(endpoint::stopPortForward) }
                } catch (error: CancellationException) {
                    throw error
                } catch (_: Exception) {
                    // DeviceHub records the failure. Keep the controls if a rule remains active.
                }
            }
        } else {
            // Android does not replay a foreground notification that was
            // started before the user granted notification permission.
            showNotification()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        scope.cancel()
        hub.forwardingService.value = false
        super.onDestroy()
    }

    override fun onBind(intent: Intent?) = null

    companion object {
        private const val CHANNEL = "port-forwards"
        private const val NOTIFICATION = 1201
        private const val STOP = "app.velune.android.STOP_FORWARDS"
        const val MANAGE = "app.velune.android.MANAGE_FORWARDS"

        internal fun start(context: Context) {
            context.startForegroundService(Intent(context, PortForwardService::class.java))
        }
    }
}
