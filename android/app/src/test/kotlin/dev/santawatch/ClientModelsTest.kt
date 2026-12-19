package dev.santawatch

import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ClientModelsTest {
    @Test
    fun decodesServerMessagesAndEventTimestamp() {
        val message = decodeServerMessage(
            """
            {
              "type": "event",
              "event": {
                "id": "event-id",
                "camera_id": "camera-id",
                "camera_name": "Living room",
                "detected_at": "2026-12-17T20:00:00Z",
                "confidence": 0.94,
                "has_clip": true
              }
            }
            """.trimIndent(),
        )

        assertTrue(message is ServerMessage.Event)
        val event = (message as ServerMessage.Event).event.toModel()
        assertEquals("camera-id", event.cameraId)
        assertEquals("Living room", event.cameraName)
        assertEquals(1_797_537_600_000L, event.detectedAtMillis)
        assertEquals(0.94f, event.confidence, 0.001f)
        assertTrue(event.hasClip)
    }

    @Test
    fun encodesAppMessagesWithServerDiscriminatorAndSnakeCaseFields() {
        val encoded = encodeAppMessage(
            AppMessage.LiveOffer(
                cameraId = "camera-id",
                sessionId = "session-id",
                sdp = "v=0",
            ),
        )
        val json = protocolJson.parseToJsonElement(encoded).jsonObject

        assertEquals("live_offer", json["type"]?.jsonPrimitive?.content)
        assertEquals("camera-id", json["camera_id"]?.jsonPrimitive?.content)
        assertEquals("session-id", json["session_id"]?.jsonPrimitive?.content)
        assertEquals("v=0", json["sdp"]?.jsonPrimitive?.content)
    }

    @Test
    fun dispatchesIncomingLiveCandidateToListener() {
        val listener = RecordingClientListener()
        val candidate = "candidate:1"
        val message = decodeServerMessage(
            """
            {
              "type": "live_candidate",
              "camera_id": "camera-id",
              "session_id": "session-id",
              "candidate": "$candidate"
            }
            """.trimIndent(),
        )

        dispatchServerMessage(message, listener)

        assertEquals("camera-id", listener.cameraId)
        assertEquals("session-id", listener.sessionId)
        assertEquals(candidate, listener.candidate)
    }

    private class RecordingClientListener : ClientListener {
        var cameraId: String? = null
        var sessionId: String? = null
        var candidate: String? = null

        override fun onConnection(connected: Boolean) = Unit
        override fun onEvent(event: SantaEvent) = Unit
        override fun onClipReady(event: SantaEvent) = Unit
        override fun onCameraStatus(cameraId: String, online: Boolean) = Unit
        override fun onLiveAnswer(cameraId: String, sessionId: String, sdp: String) = Unit

        override fun onLiveCandidate(cameraId: String, sessionId: String, candidate: String) {
            this.cameraId = cameraId
            this.sessionId = sessionId
            this.candidate = candidate
        }

        override fun onLiveError(cameraId: String, sessionId: String, message: String) = Unit
    }
}
