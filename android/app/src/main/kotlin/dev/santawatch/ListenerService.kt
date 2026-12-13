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
import uniffi.santa_app_core.SantaEvent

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
        val notification: Notification = NotificationCompat.Builder(this, CHANNEL_SERVICE)
            .setSmallIcon(android.R.drawable.ic_menu_view)
            .setContentTitle("Watching for Santa")
            .setOngoing(true)
            .build()
        startForeground(1, notification)
        (application as SantaApp).repo.startListening()
        return START_STICKY
    }

    override fun onDestroy() {
        (application as SantaApp).repo.stopListening()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    companion object {
        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, ListenerService::class.java))
        }
    }
}
