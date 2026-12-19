package dev.santawatch

import android.util.Log
import java.io.Closeable
import java.io.IOException
import java.time.DateTimeException
import java.util.UUID
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerializationException
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener

interface ClientListener {
    fun onConnection(connected: Boolean)
    fun onEvent(event: SantaEvent)
    fun onClipReady(event: SantaEvent)
    fun onCameraStatus(cameraId: String, online: Boolean)
    fun onLiveAnswer(cameraId: String, sessionId: String, sdp: String)
    fun onLiveCandidate(cameraId: String, sessionId: String, candidate: String)
    fun onLiveError(cameraId: String, sessionId: String, message: String)
}

sealed class SantaClientException(message: String) : IOException(message) {
    class Unauthorized : SantaClientException("Unauthorized: check the server token")
    class NotFound : SantaClientException("The requested resource was not found")
    class HttpError(code: Int, detail: String) :
        SantaClientException(detail.ifBlank { "Request failed with HTTP $code" })
}

class SantaClient(
    serverUrl: String,
    private val token: String,
) : Closeable {
    private val baseUrl: HttpUrl = parseBaseUrl(serverUrl)
    private val httpClient = OkHttpClient.Builder()
        .pingInterval(30, TimeUnit.SECONDS)
        .build()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val outgoingSignals = Channel<AppMessage>(Channel.BUFFERED)
    private val listenerLock = Any()

    @Volatile
    private var listenerJob: Job? = null

    @Volatile
    private var activeWebSocket: WebSocket? = null

    @Volatile
    private var appListener: ClientListener? = null

    suspend fun listCameras(): List<Camera> = withContext(Dispatchers.IO) {
        val request = request(endpoint("api/cameras")).get().build()
        execute(request) { body ->
            protocolJson.decodeFromString<List<CameraWire>>(body).map(CameraWire::toModel)
        }
    }

    suspend fun createCamera(name: String): NewCamera = withContext(Dispatchers.IO) {
        val body = protocolJson.encodeToString(CreateCameraRequest(name))
            .toRequestBody(JSON_MEDIA_TYPE)
        val request = request(endpoint("api/cameras")).post(body).build()
        execute(request) { responseBody ->
            val created = protocolJson.decodeFromString<CreateCameraResponse>(responseBody)
            NewCamera(created.camera.toModel(), created.registrationCode)
        }
    }

    suspend fun deleteCamera(cameraId: String) = withContext(Dispatchers.IO) {
        val request = request(endpoint("api/cameras/${UUID.fromString(cameraId)}"))
            .delete()
            .build()
        execute(request) { }
    }

    suspend fun listEvents(limit: Int): List<SantaEvent> = withContext(Dispatchers.IO) {
        require(limit > 0) { "Event limit must be positive" }
        val url = endpoint("api/events").newBuilder()
            .addQueryParameter("limit", limit.toString())
            .build()
        execute(request(url).get().build()) { body ->
            protocolJson.decodeFromString<List<SantaEventWire>>(body).map(SantaEventWire::toModel)
        }
    }

    suspend fun deleteClip(eventId: String) = withContext(Dispatchers.IO) {
        val request = request(endpoint("api/events/${UUID.fromString(eventId)}/clip"))
            .delete()
            .build()
        execute(request) { }
    }

    fun clipUrl(eventId: String): String =
        endpoint("api/events/${UUID.fromString(eventId)}/clip").toString()

    fun authHeader(): String = "Bearer $token"

    fun newSessionId(): String = UUID.randomUUID().toString()

    fun startListening(listener: ClientListener) {
        synchronized(listenerLock) {
            appListener = listener
            if (listenerJob?.isActive == true) return
            listenerJob = scope.launch { listenLoop(listener) }
        }
    }

    fun stopListening() {
        val listener = synchronized(listenerLock) {
            listenerJob?.cancel()
            listenerJob = null
            activeWebSocket?.close(NORMAL_CLOSURE, "Listener stopped")
            activeWebSocket = null
            appListener.also { appListener = null }
        }
        listener?.onConnection(false)
    }

    fun liveOffer(cameraId: String, sessionId: String, sdp: String) {
        sendSignal(AppMessage.LiveOffer(cameraId, sessionId, sdp))
    }

    fun liveCandidate(cameraId: String, sessionId: String, candidate: String) {
        sendSignal(AppMessage.LiveCandidate(cameraId, sessionId, candidate))
    }

    fun liveStop(cameraId: String, sessionId: String) {
        sendSignal(AppMessage.LiveStop(cameraId, sessionId))
    }

    override fun close() {
        stopListening()
        scope.cancel()
        outgoingSignals.close()
        httpClient.dispatcher.cancelAll()
        httpClient.connectionPool.evictAll()
        httpClient.dispatcher.executorService.shutdown()
    }

    private suspend fun listenLoop(listener: ClientListener) {
        var backoffMillis = INITIAL_RETRY_MILLIS
        while (currentCoroutineContext().isActive) {
            val ended = CompletableDeferred<Unit>()
            val opened = AtomicBoolean(false)
            val senderJob = AtomicReference<Job?>()
            val socket = httpClient.newWebSocket(
                Request.Builder()
                    .url(webSocketUrl())
                    .header("Authorization", authHeader())
                    .build(),
                object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        opened.set(true)
                        activeWebSocket = webSocket
                        listener.onConnection(true)
                        senderJob.set(scope.launch {
                            for (message in outgoingSignals) {
                                val encoded = encodeAppMessage(message)
                                if (!webSocket.send(encoded)) {
                                    webSocket.cancel()
                                    break
                                }
                            }
                        })
                    }

                    override fun onMessage(webSocket: WebSocket, text: String) {
                        dispatchMessage(text, listener)
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                        webSocket.close(code, reason)
                    }

                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        if (activeWebSocket === webSocket) activeWebSocket = null
                        listener.onConnection(false)
                        senderJob.getAndSet(null)?.cancel()
                        ended.complete(Unit)
                    }

                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        if (activeWebSocket === webSocket) activeWebSocket = null
                        Log.w(TAG, "WebSocket failed (HTTP ${response?.code ?: "unknown"})", t)
                        listener.onConnection(false)
                        senderJob.getAndSet(null)?.cancel()
                        ended.complete(Unit)
                    }
                },
            )
            try {
                ended.await()
            } catch (e: CancellationException) {
                socket.cancel()
                throw e
            } finally {
                senderJob.getAndSet(null)?.cancel()
                if (activeWebSocket === socket) activeWebSocket = null
            }

            if (opened.get()) backoffMillis = INITIAL_RETRY_MILLIS
            delay(backoffMillis)
            backoffMillis = (backoffMillis * 2).coerceAtMost(MAX_RETRY_MILLIS)
        }
    }

    private fun dispatchMessage(text: String, listener: ClientListener) {
        try {
            dispatchServerMessage(decodeServerMessage(text), listener)
        } catch (e: SerializationException) {
            Log.w(TAG, "Ignoring malformed server message", e)
        } catch (e: DateTimeException) {
            Log.w(TAG, "Ignoring server event with invalid timestamp", e)
        }
    }

    private fun sendSignal(message: AppMessage) {
        check(listenerJob?.isActive == true) { "Signaling connection is not running" }
        val result = outgoingSignals.trySend(message)
        if (result.isFailure) {
            throw IllegalStateException("Could not queue WebRTC signaling message", result.exceptionOrNull())
        }
    }

    private fun request(url: HttpUrl): Request.Builder =
        Request.Builder()
            .url(url)
            .header("Authorization", authHeader())

    private fun endpoint(path: String): HttpUrl =
        baseUrl.newBuilder().addPathSegments(path).build()

    private fun webSocketUrl(): String {
        val httpUrl = endpoint("ws/app").toString()
        return if (baseUrl.isHttps) {
            httpUrl.replaceFirst("https://", "wss://")
        } else {
            httpUrl.replaceFirst("http://", "ws://")
        }
    }

    private fun <T> execute(request: Request, decode: (String) -> T): T {
        httpClient.newCall(request).execute().use { response ->
            val body = response.body?.string().orEmpty()
            if (!response.isSuccessful) {
                when (response.code) {
                    401 -> throw SantaClientException.Unauthorized()
                    404 -> throw SantaClientException.NotFound()
                    else -> throw SantaClientException.HttpError(
                        response.code,
                        body.ifBlank { "Request failed with HTTP ${response.code}" },
                    )
                }
            }
            return decode(body)
        }
    }

    companion object {
        private const val TAG = "SantaClient"
        private const val NORMAL_CLOSURE = 1000
        private const val INITIAL_RETRY_MILLIS = 1_000L
        private const val MAX_RETRY_MILLIS = 30_000L
        private val JSON_MEDIA_TYPE = "application/json; charset=utf-8".toMediaType()

        private fun parseBaseUrl(serverUrl: String): HttpUrl {
            val url = serverUrl.trim().trimEnd('/').toHttpUrlOrNull()
                ?: throw IllegalArgumentException("Enter a valid server URL")
            require(url.scheme == "https" || url.scheme == "http") {
                "Server URL must use HTTPS or HTTP"
            }
            return url.newBuilder()
                .encodedPath(url.encodedPath.trimEnd('/') + "/")
                .build()
        }
    }
}
