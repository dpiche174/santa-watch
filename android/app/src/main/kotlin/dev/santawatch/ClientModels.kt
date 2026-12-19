package dev.santawatch

import java.time.Instant
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

data class Camera(
    val id: String,
    val name: String,
    val registered: Boolean,
    val online: Boolean,
)

data class SantaEvent(
    val id: String,
    val cameraId: String,
    val cameraName: String,
    val detectedAtMillis: Long,
    val confidence: Float,
    val hasClip: Boolean,
)

data class NewCamera(
    val camera: Camera,
    val registrationCode: String,
)

internal val protocolJson = Json {
    classDiscriminator = "type"
    ignoreUnknownKeys = true
}

internal fun decodeServerMessage(text: String): ServerMessage =
    protocolJson.decodeFromString(text)

internal fun encodeAppMessage(message: AppMessage): String =
    protocolJson.encodeToString(message)

internal fun dispatchServerMessage(message: ServerMessage, listener: ClientListener) {
    when (message) {
        is ServerMessage.Event -> listener.onEvent(message.event.toModel())
        is ServerMessage.ClipReady -> listener.onClipReady(message.event.toModel())
        is ServerMessage.CameraStatus -> listener.onCameraStatus(message.cameraId, message.online)
        is ServerMessage.LiveAnswer -> listener.onLiveAnswer(message.cameraId, message.sessionId, message.sdp)
        is ServerMessage.LiveCandidate ->
            listener.onLiveCandidate(message.cameraId, message.sessionId, message.candidate)
        is ServerMessage.LiveError ->
            listener.onLiveError(message.cameraId, message.sessionId, message.message)
    }
}

@Serializable
internal data class CameraWire(
    val id: String,
    val name: String,
    val registered: Boolean,
    val online: Boolean,
)

@Serializable
internal data class SantaEventWire(
    val id: String,
    @SerialName("camera_id") val cameraId: String,
    @SerialName("camera_name") val cameraName: String,
    @SerialName("detected_at") val detectedAt: String,
    val confidence: Float,
    @SerialName("has_clip") val hasClip: Boolean,
) {
    fun toModel() = SantaEvent(
        id = id,
        cameraId = cameraId,
        cameraName = cameraName,
        detectedAtMillis = Instant.parse(detectedAt).toEpochMilli(),
        confidence = confidence,
        hasClip = hasClip,
    )
}

@Serializable
internal data class CreateCameraRequest(val name: String)

@Serializable
internal data class CreateCameraResponse(
    val camera: CameraWire,
    @SerialName("registration_code") val registrationCode: String,
)

@Serializable
internal sealed interface ServerMessage {
    @Serializable
    @SerialName("event")
    data class Event(val event: SantaEventWire) : ServerMessage

    @Serializable
    @SerialName("clip_ready")
    data class ClipReady(val event: SantaEventWire) : ServerMessage

    @Serializable
    @SerialName("camera_status")
    data class CameraStatus(
        @SerialName("camera_id") val cameraId: String,
        val online: Boolean,
    ) : ServerMessage

    @Serializable
    @SerialName("live_answer")
    data class LiveAnswer(
        @SerialName("camera_id") val cameraId: String,
        @SerialName("session_id") val sessionId: String,
        val sdp: String,
    ) : ServerMessage

    @Serializable
    @SerialName("live_candidate")
    data class LiveCandidate(
        @SerialName("camera_id") val cameraId: String,
        @SerialName("session_id") val sessionId: String,
        val candidate: String,
    ) : ServerMessage

    @Serializable
    @SerialName("live_error")
    data class LiveError(
        @SerialName("camera_id") val cameraId: String,
        @SerialName("session_id") val sessionId: String,
        val message: String,
    ) : ServerMessage
}

@Serializable
internal sealed interface AppMessage {
    @Serializable
    @SerialName("live_offer")
    data class LiveOffer(
        @SerialName("camera_id") val cameraId: String,
        @SerialName("session_id") val sessionId: String,
        val sdp: String,
    ) : AppMessage

    @Serializable
    @SerialName("live_candidate")
    data class LiveCandidate(
        @SerialName("camera_id") val cameraId: String,
        @SerialName("session_id") val sessionId: String,
        val candidate: String,
    ) : AppMessage

    @Serializable
    @SerialName("live_stop")
    data class LiveStop(
        @SerialName("camera_id") val cameraId: String,
        @SerialName("session_id") val sessionId: String,
    ) : AppMessage
}

internal fun CameraWire.toModel() = Camera(
    id = id,
    name = name,
    registered = registered,
    online = online,
)
