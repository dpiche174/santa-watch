package dev.santawatch

import android.Manifest
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.enableEdgeToEdge
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ArrowBack
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.common.MediaItem
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.ui.PlayerView
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import kotlinx.coroutines.launch
import kotlinx.coroutines.CancellationException
import org.webrtc.SurfaceViewRenderer
import java.text.DateFormat
import java.util.Date

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val repo = (application as SantaApp).repo
        setContent { MaterialTheme { Root(repo) } }
    }
}

@Composable
fun Root(repo: Repository) {
    val nav = rememberNavController()
    val context = LocalContext.current
    var notificationsGranted by remember(context) {
        mutableStateOf(
            Build.VERSION.SDK_INT < 33 ||
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS)
                == android.content.pm.PackageManager.PERMISSION_GRANTED,
        )
    }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        notificationsGranted = it
    }
    val startMonitoring = {
        if (Build.VERSION.SDK_INT >= 33 && !notificationsGranted) {
            permission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        ListenerService.start(context)
    }

    LaunchedEffect(Unit) {
        if (repo.isConfigured) {
            startMonitoring()
        }
    }

    NavHost(nav, startDestination = if (repo.isConfigured) "home" else "settings") {
        composable("home") {
            HomeScreen(
                repo,
                onSettings = { nav.navigate("settings") },
                onClip = { nav.navigate("clip/$it") },
                onLive = { nav.navigate("live/$it") },
                notificationsGranted = notificationsGranted,
            )
        }
        composable("settings") {
            SettingsScreen(repo, onDone = {
                startMonitoring()
                nav.navigate("home") { popUpTo("home") { inclusive = true } }
            })
        }
        composable("clip/{id}") { ClipScreen(repo, it.arguments?.getString("id")!!, onBack = { nav.popBackStack() }) }
        composable("live/{id}") { LiveScreen(repo, it.arguments?.getString("id")!!, onBack = { nav.popBackStack() }) }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(
    repo: Repository,
    onSettings: () -> Unit,
    onClip: (String) -> Unit,
    onLive: (String) -> Unit,
    notificationsGranted: Boolean,
) {
    var tab by remember { mutableIntStateOf(0) }
    val connected by repo.connected.collectAsStateWithLifecycle()
    var addCamera by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(Unit) {
        try {
            repo.refresh()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = e.message ?: "Could not load Santa Watch data"
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(if (connected) "Santa Watch" else "Santa Watch (offline)") },
                actions = { IconButton(onSettings) { Icon(Icons.Default.Settings, "Settings") } },
            )
        },
        floatingActionButton = {
            if (tab == 1) FloatingActionButton({ addCamera = true }) { Icon(Icons.Default.Add, "Add camera") }
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            TabRow(tab) {
                Tab(tab == 0, { tab = 0 }, text = { Text("Sightings") })
                Tab(tab == 1, { tab = 1 }, text = { Text("Cameras") })
            }
            if (!notificationsGranted) {
                Text(
                    "Enable notifications in app settings to receive Santa sightings.",
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.padding(16.dp),
                )
            }
            error?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp)) }
            if (tab == 0) EventList(repo, onClip, onError = { error = it }) else CameraList(repo, onLive, onError = { error = it })
        }
    }

    if (addCamera) {
        AddCameraDialog(
            onDismiss = { addCamera = false },
            onCreate = { name -> repo.createCamera(name) },
        )
    }
}

@Composable
fun EventList(repo: Repository, onClip: (String) -> Unit, onError: (String?) -> Unit) {
    val events by repo.events.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    var clipToDelete by remember { mutableStateOf<SantaEvent?>(null) }
    if (events.isEmpty()) {
        Text("No sightings yet. Keep watching!", modifier = Modifier.padding(16.dp))
    } else {
        LazyColumn(contentPadding = androidx.compose.foundation.layout.PaddingValues(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            items(events, key = { it.id }) { event ->
                val dismissState = rememberSwipeToDismissBoxState()
                LaunchedEffect(dismissState.settledValue) {
                    if (dismissState.settledValue == SwipeToDismissBoxValue.EndToStart) {
                        clipToDelete = event
                        dismissState.reset()
                    }
                }
                SwipeToDismissBox(
                    state = dismissState,
                    enableDismissFromStartToEnd = false,
                    enableDismissFromEndToStart = event.hasClip,
                    backgroundContent = {
                        if (dismissState.dismissDirection == SwipeToDismissBoxValue.EndToStart) {
                            Box(
                                Modifier.fillMaxSize()
                                    .background(MaterialTheme.colorScheme.errorContainer)
                                    .padding(horizontal = 20.dp),
                                contentAlignment = Alignment.CenterEnd,
                            ) {
                                Icon(Icons.Default.Delete, "Delete clip", tint = MaterialTheme.colorScheme.onErrorContainer)
                            }
                        }
                    },
                ) {
                    Card(Modifier.fillMaxWidth()) {
                        Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                            Column(
                                Modifier.weight(1f).clickable(enabled = event.hasClip) { onClip(event.id) },
                            ) {
                                Text("🎅 ${event.cameraName}", style = MaterialTheme.typography.titleMedium)
                                Text(DateFormat.getDateTimeInstance().format(Date(event.detectedAtMillis)))
                                Text(if (event.hasClip) "Tap to watch the clip" else "Clip uploading…")
                            }
                            if (event.hasClip) {
                                IconButton(onClick = { clipToDelete = event }) {
                                    Icon(Icons.Default.Delete, "Delete clip")
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    clipToDelete?.let { event ->
        AlertDialog(
            onDismissRequest = { clipToDelete = null },
            title = { Text("Delete clip?") },
            text = { Text("Delete the clip from ${event.cameraName}? This cannot be undone.") },
            confirmButton = {
                TextButton(
                    onClick = {
                        clipToDelete = null
                        scope.launch {
                            try {
                                repo.deleteClip(event.id)
                                onError(null)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                onError(e.message ?: "Could not delete clip")
                            }
                        }
                    },
                ) { Text("Delete") }
            },
            dismissButton = { TextButton(onClick = { clipToDelete = null }) { Text("Cancel") } },
        )
    }
}

@Composable
fun CameraList(repo: Repository, onLive: (String) -> Unit, onError: (String?) -> Unit) {
    val cameras by repo.cameras.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    LazyColumn(contentPadding = androidx.compose.foundation.layout.PaddingValues(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        items(cameras, key = { it.id }) { c ->
            Card(Modifier.fillMaxWidth()) {
                Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(c.name, style = MaterialTheme.typography.titleMedium)
                        Text(
                            when {
                                !c.registered -> "Waiting for registration"
                                c.online -> "Online"
                                else -> "Offline"
                            },
                        )
                    }
                    TextButton(onClick = { onLive(c.id) }, enabled = c.online) { Text("Live") }
                    IconButton({
                        scope.launch {
                            try {
                                repo.deleteCamera(c.id)
                                onError(null)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                onError(e.message ?: "Could not delete camera")
                            }
                        }
                    }) {
                        Icon(Icons.Default.Delete, "Delete")
                    }
                }
            }
        }
    }
}

@Composable
fun AddCameraDialog(onDismiss: () -> Unit, onCreate: suspend (String) -> NewCamera) {
    var name by remember { mutableStateOf("") }
    var code by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (code == null) "Add camera" else "Registration code") },
        text = {
            if (code == null) {
                Column {
                    OutlinedTextField(name, { name = it }, label = { Text("Camera name") }, singleLine = true)
                    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
            } else {
                Column {
                    Text(code!!, style = MaterialTheme.typography.headlineMedium)
                    Text("On the camera machine run:\n  santa-camera register --server <url> --code $code")
                }
            }
        },
        confirmButton = {
            if (code == null) {
                Button(
                    enabled = name.isNotBlank(),
                    onClick = {
                        scope.launch {
                            try {
                                code = onCreate(name.trim()).registrationCode
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                error = e.message ?: "Could not create camera"
                            }
                        }
                    },
                ) { Text("Create") }
            } else {
                Button(onDismiss) { Text("Done") }
            }
        },
        dismissButton = { if (code == null) TextButton(onDismiss) { Text("Cancel") } },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(repo: Repository, onDone: () -> Unit) {
    var url by remember { mutableStateOf(repo.serverUrl) }
    var token by remember { mutableStateOf(repo.token) }
    var ice by remember { mutableStateOf(repo.iceServers.joinToString("\n")) }
    var error by remember { mutableStateOf(repo.tokenStorageError) }
    Scaffold(topBar = { TopAppBar(title = { Text("Server settings") }) }) { padding ->
        Column(Modifier.padding(padding).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedTextField(url, { url = it }, label = { Text("Server URL (https://…)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
            OutlinedTextField(
                token,
                { token = it },
                label = { Text("App token") },
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                ice, { ice = it },
                label = { Text("ICE servers, one per line (stun:host:port or turn:host:port|user|pass)") },
                modifier = Modifier.fillMaxWidth(),
            )
            Button(
                enabled = url.isNotBlank() && token.isNotBlank(),
                onClick = {
                    try {
                        repo.configure(url, token)
                        repo.iceServers = ice.lines().filter { it.isNotBlank() }
                        onDone()
                    } catch (e: IllegalArgumentException) {
                        error = e.message ?: "Check the server URL and app token"
                    } catch (e: TokenStoreException) {
                        error = e.message ?: "Could not save app token securely"
                    }
                },
            ) { Text("Save") }
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@androidx.annotation.OptIn(markerClass = [UnstableApi::class])
@Composable
fun ClipScreen(repo: Repository, eventId: String, onBack: () -> Unit) {
    val context = LocalContext.current
    val client = checkNotNull(repo.client) { "Configure the server before playing clips" }
    val player = remember {
        val http = DefaultHttpDataSource.Factory().setDefaultRequestProperties(mapOf("Authorization" to client.authHeader()))
        ExoPlayer.Builder(context).setMediaSourceFactory(DefaultMediaSourceFactory(http)).build().apply {
            setMediaItem(MediaItem.fromUri(client.clipUrl(eventId)))
            prepare()
            playWhenReady = true
        }
    }
    DisposableEffect(Unit) { onDispose { player.release() } }
    Scaffold(topBar = {
        TopAppBar(title = { Text("Santa clip") }, navigationIcon = { IconButton(onBack) { Icon(Icons.Default.ArrowBack, "Back") } })
    }) { padding ->
        AndroidView({ PlayerView(it).apply { this.player = player } }, Modifier.padding(padding).fillMaxSize())
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LiveScreen(repo: Repository, cameraId: String, onBack: () -> Unit) {
    val context = LocalContext.current
    var state by remember { mutableStateOf("CONNECTING") }
    val session = remember {
        LiveSession(context, checkNotNull(repo.client) { "Configure the server before live viewing" }, cameraId, repo.iceServers) { state = it }
    }
    DisposableEffect(Unit) {
        repo.liveListener = session
        onDispose {
            repo.liveListener = null
            session.stop()
        }
    }
    Scaffold(topBar = {
        TopAppBar(title = { Text("Live — $state") }, navigationIcon = { IconButton(onBack) { Icon(Icons.Default.ArrowBack, "Back") } })
    }) { padding ->
        AndroidView(
            factory = { SurfaceViewRenderer(it).also { v -> session.start(v) } },
            modifier = Modifier.padding(padding).fillMaxSize(),
        )
    }
}
