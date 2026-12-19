package dev.santawatch

import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class SantaClientTest {
    @Test
    fun listCamerasSendsBearerTokenAndMapsResponse() = runBlocking {
        val server = MockWebServer()
        server.enqueue(
            MockResponse().setBody(
                """
                [{
                  "id": "camera-id",
                  "name": "Living room",
                  "registered": true,
                  "online": false,
                  "created_at": "2026-12-17T20:00:00Z"
                }]
                """.trimIndent(),
            ),
        )
        server.start()
        val client = SantaClient(server.url("/").toString(), "test-token")

        try {
            val camera = client.listCameras().single()
            val request = server.takeRequest()

            assertEquals("camera-id", camera.id)
            assertEquals("Living room", camera.name)
            assertEquals("Bearer test-token", request.getHeader("Authorization"))
            assertEquals("/api/cameras", request.path)
        } finally {
            client.close()
            server.shutdown()
        }
    }

    @Test
    fun listEventsMapsServerTimestampAndLimit() = runBlocking {
        val server = MockWebServer()
        server.enqueue(
            MockResponse().setBody(
                """
                [{
                  "id": "event-id",
                  "camera_id": "camera-id",
                  "camera_name": "Living room",
                  "detected_at": "2026-12-17T20:00:00Z",
                  "confidence": 0.94,
                  "has_clip": true
                }]
                """.trimIndent(),
            ),
        )
        server.start()
        val client = SantaClient(server.url("/").toString(), "test-token")

        try {
            val event = client.listEvents(25).single()
            val request = server.takeRequest()

            assertEquals("event-id", event.id)
            assertEquals(1_797_537_600_000L, event.detectedAtMillis)
            assertEquals("/api/events?limit=25", request.path)
        } finally {
            client.close()
            server.shutdown()
        }
    }

    @Test
    fun unauthorizedResponseRaisesExplicitError() {
        val server = MockWebServer()
        server.enqueue(MockResponse().setResponseCode(401))
        server.start()
        val client = SantaClient(server.url("/").toString(), "bad-token")

        try {
            assertThrows(SantaClientException.Unauthorized::class.java) {
                runBlocking { client.listCameras() }
            }
        } finally {
            client.close()
            server.shutdown()
        }
    }
}
