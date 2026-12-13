package dev.santawatch

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext
import uniffi.santa_app_core.AppListener
import uniffi.santa_app_core.Camera
import uniffi.santa_app_core.NewCamera
import uniffi.santa_app_core.SantaClient
import uniffi.santa_app_core.SantaEvent

const val CHANNEL_SIGHTINGS = "sightings"
const val CHANNEL_SERVICE = "service"

/** Callbacks for live-view signaling, set while a live screen is open. */
interface LiveSignalListener {
    fun onAnswer(cameraId: String, sessionId: String, sdp: String)
    fun onCandidate(cameraId: String, sessionId: String, candidate: String)
    fun onError(cameraId: String, sessionId: String, message: String)
}

class SantaApp : Application() {
    lateinit var repo: Repository
        private set

    override fun onCreate() {
        super.onCreate()
        repo = Repository(this)
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_SIGHTINGS, "Santa sightings", NotificationManager.IMPORTANCE_HIGH),
        )
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_SERVICE, "Connection", NotificationManager.IMPORTANCE_MIN),
        )
    }
}

class Repository(private val app: Application) : AppListener {
    private val prefs: SharedPreferences = app.getSharedPreferences("santa", Context.MODE_PRIVATE)

    var client: SantaClient? = null
        private set

    private val _cameras = MutableStateFlow<List<Camera>>(emptyList())
    val cameras: StateFlow<List<Camera>> = _cameras
    private val _events = MutableStateFlow<List<SantaEvent>>(emptyList())
    val events: StateFlow<List<SantaEvent>> = _events
    private val _connected = MutableStateFlow(false)
    val connected: StateFlow<Boolean> = _connected

    @Volatile
    var liveListener: LiveSignalListener? = null

    var serverUrl: String
        get() = prefs.getString("server", "") ?: ""
        private set(v) = prefs.edit().putString("server", v).apply()
    var token: String
        get() = prefs.getString("token", "") ?: ""
        private set(v) = prefs.edit().putString("token", v).apply()
    var iceServers: List<String>
        get() = (prefs.getString("ice", "stun:stun.l.google.com:19302") ?: "").lines().filter { it.isNotBlank() }
        set(v) = prefs.edit().putString("ice", v.joinToString("\n")).apply()

    val isConfigured get() = serverUrl.isNotBlank() && token.isNotBlank()

    init {
        if (isConfigured) client = SantaClient(serverUrl, token)
    }

    fun configure(url: String, newToken: String) {
        serverUrl = url.trim()
        token = newToken.trim()
        client?.stopListening()
        client = SantaClient(serverUrl, token)
    }

    fun startListening() {
        client?.startListening(this)
    }

    fun stopListening() {
        client?.stopListening()
    }

    suspend fun refresh() = withContext(Dispatchers.IO) {
        val c = client ?: return@withContext
        _cameras.value = c.listCameras()
        _events.value = c.listEvents(100u)
    }

    suspend fun createCamera(name: String): NewCamera = withContext(Dispatchers.IO) {
        val created = client!!.createCamera(name)
        _cameras.value = client!!.listCameras()
        created
    }

    suspend fun deleteCamera(id: String) = withContext(Dispatchers.IO) {
        client!!.deleteCamera(id)
        _cameras.value = client!!.listCameras()
    }

    // AppListener: called from a native thread.
    override fun onConnection(connected: Boolean) {
        _connected.value = connected
    }

    override fun onEvent(event: SantaEvent) {
        _events.update { listOf(event) + it.filter { e -> e.id != event.id } }
        Notifications.sighting(app, event)
    }

    override fun onClipReady(event: SantaEvent) {
        _events.update { list -> list.map { if (it.id == event.id) event else it } }
    }

    override fun onCameraStatus(cameraId: String, online: Boolean) {
        _cameras.update { list -> list.map { if (it.id == cameraId) it.copy(online = online) else it } }
    }

    override fun onLiveAnswer(cameraId: String, sessionId: String, sdp: String) {
        liveListener?.onAnswer(cameraId, sessionId, sdp)
    }

    override fun onLiveCandidate(cameraId: String, sessionId: String, candidate: String) {
        liveListener?.onCandidate(cameraId, sessionId, candidate)
    }

    override fun onLiveError(cameraId: String, sessionId: String, message: String) {
        liveListener?.onError(cameraId, sessionId, message)
    }
}
