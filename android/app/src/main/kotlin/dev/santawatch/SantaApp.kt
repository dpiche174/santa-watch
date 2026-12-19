package dev.santawatch

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext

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

class Repository(private val app: Application) : ClientListener {
    private val prefs: SharedPreferences = app.getSharedPreferences("santa", Context.MODE_PRIVATE)
    private val tokenStore = TokenStore(app)
    private var storedToken: String

    var tokenStorageError: String? = null
        private set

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
        private set(v) = prefs.edit { putString("server", v) }
    var token: String
        get() = storedToken
        private set(v) {
            tokenStore.save(v)
            storedToken = v
            tokenStorageError = null
        }
    var iceServers: List<String>
        get() = (prefs.getString("ice", "stun:stun.l.google.com:19302") ?: "").lines().filter { it.isNotBlank() }
        set(v) = prefs.edit { putString("ice", v.joinToString("\n")) }

    val isConfigured get() = serverUrl.isNotBlank() && token.isNotBlank()

    init {
        storedToken = tokenStore.load().getOrElse {
            tokenStorageError = it.message ?: "Saved token could not be read securely."
            ""
        }
        if (isConfigured) client = SantaClient(serverUrl, token)
    }

    fun configure(url: String, newToken: String) {
        val normalizedUrl = url.trim()
        val normalizedToken = newToken.trim()
        require(normalizedToken.isNotBlank()) { "App token cannot be blank" }
        val replacement = SantaClient(normalizedUrl, normalizedToken)
        token = normalizedToken
        serverUrl = normalizedUrl
        client?.close()
        client = replacement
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
        _events.value = c.listEvents(100)
    }

    suspend fun createCamera(name: String): NewCamera = withContext(Dispatchers.IO) {
        val c = checkNotNull(client) { "Configure the server before adding a camera" }
        val created = c.createCamera(name)
        _cameras.value = c.listCameras()
        created
    }

    suspend fun deleteCamera(id: String) = withContext(Dispatchers.IO) {
        val c = checkNotNull(client) { "Configure the server before deleting a camera" }
        c.deleteCamera(id)
        _cameras.value = c.listCameras()
    }

    suspend fun deleteClip(id: String) = withContext(Dispatchers.IO) {
        val c = checkNotNull(client) { "Configure the server before deleting a clip" }
        c.deleteClip(id)
        _events.update { events -> events.filterNot { it.id == id } }
    }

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
