package dev.santawatch

import android.content.Context
import android.util.Log
import org.json.JSONObject
import org.webrtc.DefaultVideoDecoderFactory
import org.webrtc.DefaultVideoEncoderFactory
import org.webrtc.EglBase
import org.webrtc.IceCandidate
import org.webrtc.MediaConstraints
import org.webrtc.MediaStreamTrack
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpReceiver
import org.webrtc.RtpTransceiver
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import org.webrtc.SurfaceViewRenderer
import org.webrtc.VideoTrack

/** Receive-only WebRTC viewer for one camera; signaling goes through the Kotlin client and cloud. */
class LiveSession(
    context: Context,
    private val client: SantaClient,
    private val cameraId: String,
    iceServers: List<String>,
    private val onState: (String) -> Unit,
) : LiveSignalListener {
    private val sessionId = client.newSessionId()
    private val egl = EglBase.create()
    private val factory: PeerConnectionFactory
    private var pc: PeerConnection? = null
    private var track: VideoTrack? = null
    private var renderer: SurfaceViewRenderer? = null

    val eglContext: EglBase.Context get() = egl.eglBaseContext

    init {
        PeerConnectionFactory.initialize(
            PeerConnectionFactory.InitializationOptions.builder(context.applicationContext).createInitializationOptions(),
        )
        factory = PeerConnectionFactory.builder()
            .setVideoDecoderFactory(DefaultVideoDecoderFactory(egl.eglBaseContext))
            .setVideoEncoderFactory(DefaultVideoEncoderFactory(egl.eglBaseContext, true, true))
            .createPeerConnectionFactory()

        val servers = iceServers.map {
            // `stun:host:port` or `turn:host:port|user|password`
            val p = it.split('|')
            val b = PeerConnection.IceServer.builder(p[0])
            if (p.size >= 3) b.setUsername(p[1]).setPassword(p[2])
            b.createIceServer()
        }
        val config = PeerConnection.RTCConfiguration(servers).apply {
            sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
        }
        pc = factory.createPeerConnection(config, object : PeerConnection.Observer {
            override fun onIceCandidate(c: IceCandidate) {
                val json = JSONObject()
                    .put("candidate", c.sdp)
                    .put("sdpMid", c.sdpMid)
                    .put("sdpMLineIndex", c.sdpMLineIndex)
                try {
                    client.liveCandidate(cameraId, sessionId, json.toString())
                } catch (e: IllegalStateException) {
                    onState("error: ${e.message}")
                }
            }

            override fun onTrack(transceiver: RtpTransceiver) {
                val t = transceiver.receiver.track()
                if (t is VideoTrack) attach(t)
            }

            override fun onAddTrack(receiver: RtpReceiver, streams: Array<out org.webrtc.MediaStream>) {}
            override fun onConnectionChange(state: PeerConnection.PeerConnectionState) = onState(state.name)
            override fun onSignalingChange(s: PeerConnection.SignalingState) {}
            override fun onIceConnectionChange(s: PeerConnection.IceConnectionState) {}
            override fun onIceConnectionReceivingChange(r: Boolean) {}
            override fun onIceGatheringChange(s: PeerConnection.IceGatheringState) {}
            override fun onIceCandidatesRemoved(c: Array<out IceCandidate>) {}
            override fun onAddStream(s: org.webrtc.MediaStream) {}
            override fun onRemoveStream(s: org.webrtc.MediaStream) {}
            override fun onDataChannel(d: org.webrtc.DataChannel) {}
            override fun onRenegotiationNeeded() {}
        })
        pc?.addTransceiver(
            MediaStreamTrack.MediaType.MEDIA_TYPE_VIDEO,
            RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
        )
    }

    fun start(view: SurfaceViewRenderer) {
        view.init(egl.eglBaseContext, null)
        view.setEnableHardwareScaler(true)
        renderer = view
        track?.addSink(view)
        val pc = pc ?: return
        pc.createOffer(object : SimpleSdpObserver() {
            override fun onCreateSuccess(sdp: SessionDescription) {
                pc.setLocalDescription(SimpleSdpObserver { onState("error: local description failed: $it") }, sdp)
                try {
                    client.liveOffer(cameraId, sessionId, sdp.description)
                } catch (e: IllegalStateException) {
                    onState("error: ${e.message}")
                }
            }
            override fun onCreateFailure(error: String?) { onState("error: offer failed: $error") }
        }, MediaConstraints())
        onState("CONNECTING")
    }

    private fun attach(t: VideoTrack) {
        track = t
        renderer?.let { t.addSink(it) }
    }

    private val pendingCandidates = mutableListOf<IceCandidate>()
    private var remoteSet = false

    override fun onAnswer(cameraId: String, sessionId: String, sdp: String) {
        if (sessionId != this.sessionId) return
        pc?.setRemoteDescription(object : SimpleSdpObserver({ onState("error: remote description failed: $it") }) {
            override fun onSetSuccess() {
                synchronized(pendingCandidates) {
                    remoteSet = true
                    pendingCandidates.forEach { pc?.addIceCandidate(it) }
                    pendingCandidates.clear()
                }
            }
        }, SessionDescription(SessionDescription.Type.ANSWER, sdp))
    }

    override fun onCandidate(cameraId: String, sessionId: String, candidate: String) {
        if (sessionId != this.sessionId) return
        val j = JSONObject(candidate)
        val c = IceCandidate(j.optString("sdpMid"), j.optInt("sdpMLineIndex"), j.getString("candidate"))
        // Candidates may arrive before the answer is applied; hold them until the remote description is set.
        synchronized(pendingCandidates) {
            if (remoteSet) pc?.addIceCandidate(c) else pendingCandidates.add(c)
        }
    }

    override fun onError(cameraId: String, sessionId: String, message: String) {
        if (sessionId == this.sessionId) onState("error: $message")
    }

    fun stop() {
        try {
            client.liveStop(cameraId, sessionId)
        } catch (e: IllegalStateException) {
            Log.w(TAG, "Could not send live-view stop signal", e)
        }
        renderer?.let { track?.removeSink(it) }
        renderer?.release()
        pc?.close()
        pc = null
        factory.dispose()
        egl.release()
    }

    private companion object {
        const val TAG = "LiveSession"
    }
}

open class SimpleSdpObserver(private val onFailure: ((String?) -> Unit)? = null) : SdpObserver {
    override fun onCreateSuccess(sdp: SessionDescription) {}
    override fun onSetSuccess() {}
    override fun onCreateFailure(error: String?) { onFailure?.invoke(error) }
    override fun onSetFailure(error: String?) { onFailure?.invoke(error) }
}
