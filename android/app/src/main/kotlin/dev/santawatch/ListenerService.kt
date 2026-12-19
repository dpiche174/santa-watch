package dev.santawatch

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.IBinder
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

object Notifications {
    fun sighting(context: Context, event: SantaEvent) {
        if (ActivityCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS)
            != PackageManager.PERMISSION_GRANTED
        ) return
        val open = PendingIntent.getActivity(
            context, 0, Intent(context, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val n = NotificationCompat.Builder(context, CHANNEL_SIGHTINGS)
            .setSmallIcon(android.R.drawable.ic_dialog_alert)
            .setContentTitle("Santa spotted!")
            .setContentText("${event.cameraName} saw Santa (${(event.confidence * 100).toInt()}% sure)")
            .setContentIntent(open)
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .build()
        context.getSystemService(NotificationManager::class.java).notify(event.id.hashCode(), n)
    }
}

/** Foreground service that keeps the WebSocket open so sightings arrive while the app is closed. */
class ListenerService : Service() {
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val repo = (application as SantaApp).repo
        if (!repo.isConfigured) {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        val notification: Notification = NotificationCompat.Builder(this, CHANNEL_SERVICE)
            .setSmallIcon(android.R.drawable.ic_menu_view)
            .setContentTitle("Watching for Santa")
            .setContentIntent(openAppIntent())
            .setOngoing(true)
            .build()
        startForeground(1, notification)
        repo.startListening()
        return START_STICKY
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        val paused = NotificationCompat.Builder(this, CHANNEL_SERVICE)
            .setSmallIcon(android.R.drawable.ic_menu_view)
            .setContentTitle("Santa Watch connection paused")
            .setContentText("Open the app to reconnect after Android's background-service limit.")
            .setContentIntent(openAppIntent())
            .setAutoCancel(true)
            .build()
        getSystemService(NotificationManager::class.java).notify(2, paused)
        stopForeground(STOP_FOREGROUND_REMOVE)
        (application as SantaApp).repo.stopListening()
        stopSelf(startId)
    }

    override fun onDestroy() {
        (application as SantaApp).repo.stopListening()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun openAppIntent(): PendingIntent =
        PendingIntent.getActivity(
            this,
            1,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    companion object {
        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, ListenerService::class.java))
        }
    }
}
