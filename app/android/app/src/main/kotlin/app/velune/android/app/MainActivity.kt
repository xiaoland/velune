package app.velune.android

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver

class MainActivity : ComponentActivity() {
    private val model: AppViewModel by viewModels()

    override fun attachBaseContext(newBase: Context) {
        super.attachBaseContext(AppLanguages.localizedContext(newBase))
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        logLoad("activity_create")
        super.onCreate(savedInstanceState)
        L10n.configure(this)
        (application as VeluneAndroid).configureDevelopment(intent)
        if (!model.launchIntentHandled) {
            model.launchIntentHandled = true
            openIncomingUri(intent)
        }
        enableEdgeToEdge()
        setContent {
            val appearance by model.appearance.values.collectAsStateWithLifecycle()
            VeluneTheme(appearance) {
                Surface(Modifier.fillMaxSize()) { App(model) }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        openIncomingUri(intent)
    }

    private fun openIncomingUri(intent: Intent) {
        if (intent.action == PortForwardService.MANAGE) {
            model.showPortManager()
            return
        }
        if (intent.action != Intent.ACTION_VIEW) return
        val address = intent.data ?: return
        when {
            address.scheme == "agents" -> model.openAgentUri(address.toString())
            address.isPairingInvitation() -> {
                intent.data = null
                model.openPairingLink(address.toString())
            }
        }
    }

    override fun onStart() {
        super.onStart()
        model.hub?.setForeground(this, true)
        model.updates?.checkForUpdate(automatic = true)
    }

    override fun onStop() {
        model.hub?.setForeground(this, false)
        super.onStop()
    }
}

private fun Uri.isPairingInvitation(): Boolean =
    scheme == "velune" && host == "pair" && path?.startsWith("/v3/") == true

@Composable
private fun App(model: AppViewModel) = ProvideAppSnackbars {
    val updates = model.updates
    val snackbars = LocalAppSnackbars.current
    LaunchedEffect(updates) {
        updates?.notices?.collect { version ->
            val result = snackbars.state.showSnackbar(L10n.text("Velune {value} 可更新", version), L10n.text("查看"), withDismissAction = true, duration = SnackbarDuration.Long)
            if (result == SnackbarResult.ActionPerformed && model.screen != Screen.About) model.push(Screen.About)
        }
    }
    Box(Modifier.fillMaxSize()) {
        AppScreen(model)
        if ((model.screen !is Screen.Conversation && model.screen != Screen.ScheduledTasks && model.screen != Screen.Library) || model.hub == null) {
            Box(Modifier.align(Alignment.BottomCenter).navigationBarsPadding().imePadding()) { snackbars.host() }
        }
    }
}

@Composable
private fun AppScreen(model: AppViewModel) {
    val hub = model.hub
    if (hub == null && model.screen !is Screen.About && model.screen !is Screen.Legal) {
        EmptyState(Icons.Outlined.ErrorOutline, L10n.text("远程控制没有启动"), model.startupFailure) {
            TextButton(onClick = { model.push(Screen.About) }) { Text(L10n.text("关于")) }
        }
        return
    }
    val navigationState = rememberSaveableStateHolder()
    BackHandler(enabled = model.stack.size > 1) { model.back() }
    when (val screen = model.screen) {
        Screen.Sessions, Screen.Archived -> {
            val browser = if (screen == Screen.Archived) model.browsers.archive else model.browsers.active
            val archived = browser.list.archived
            navigationState.SaveableStateProvider(if (archived) "archived" else "sessions") {
                SessionsScreen(
                    checkNotNull(hub),
                    browser = browser,
                    preferences = model.browserPreferences,
                    actions = SessionsActions(
                        open = model::openConversation,
                        pending = model::pendingConversation,
                        preferences = model::setBrowserPreferences,
                        archive = { model.push(Screen.Archived) },
                        scheduledTasks = { model.push(Screen.ScheduledTasks) },
                        library = { model.push(Screen.Library) },
                        back = if (archived) ({ model.back() }) else null,
                        devices = { model.push(Screen.Devices) },
                        add = { model.push(Screen.AddDevice()) },
                        settings = { model.push(Screen.Settings) },
                        problems = { model.push(Screen.Problems()) },
                        newSession = model::openNewConversation,
                        newSessionIn = model::openNewConversationIn,
                        canStartIn = { model.newSessionIn(it) != null },
                        markRead = model::markRead,
                    ),
                )
            }
        }
        Screen.ScheduledTasks -> navigationState.SaveableStateProvider("scheduled-tasks") {
            ScheduledTasksScreen(
                checkNotNull(model.scheduledTasks), checkNotNull(hub), model::workspace,
                refresh = model::refreshScheduledTasks, back = { model.back() }, open = model::openConversation,
            )
        }
        Screen.Library -> navigationState.SaveableStateProvider("library") {
            LibraryScreen(checkNotNull(model.library), checkNotNull(hub), refresh = model::refreshLibrary, back = { model.back() })
        }
        Screen.Devices -> navigationState.SaveableStateProvider("devices") {
            DevicesScreen(
                checkNotNull(hub),
                back = { model.back() },
                open = model::showDevice,
                add = { model.push(Screen.AddDevice()) },
                telemetry = { model.push(Screen.Telemetry(it)) },
                portForwards = { model.push(Screen.PortForwards(it)) },
                workspace = model::workspace,
            )
        }
        Screen.Settings -> SettingsScreen(open = model::push, back = { model.back() })
        is Screen.NetworkSettings -> RemoteNetworkScreen(checkNotNull(hub), screen.entry, back = { model.back() })
        is Screen.PortForwards -> key(screen) {
            PortForwardScreen(checkNotNull(hub), screen) { model.back() }
        }
        is Screen.Telemetry -> TelemetryScreen(checkNotNull(hub), screen.peer, back = { model.back() })
        is Screen.Problems -> {
            val browser = if (Screen.Archived in model.stack) model.browsers.archive else model.browsers.active
            ProblemsScreen(
                checkNotNull(hub), screen.location,
                workspace = browser::workspace,
                openConversation = { peer, target ->
                    model.back()
                    model.openConversation(peer, target)
                },
                back = { model.back() },
            )
        }
        is Screen.AddDevice -> key(screen) {
            AddDeviceScreen(
                checkNotNull(hub),
                back = { model.back() },
                paired = { if (model.screen === screen) model.showPaired(it) },
                credentials = { model.push(Screen.NetworkSettings(NetworkPage.Credentials)) },
                draft = screen.draft,
            )
        }
        Screen.About -> navigationState.SaveableStateProvider("about") {
            AboutScreen(model.updates, back = { model.back() }, open = { model.push(Screen.Legal(it)) })
        }
        Screen.Appearance -> AppearanceScreen(model.appearance, back = { model.back() })
        is Screen.Legal -> LegalDocumentScreen(screen.document, back = { model.back() })
        is Screen.AgentUri -> key(screen) {
            AgentUriScreen(checkNotNull(hub), screen.address, screen.peer, back = { model.back() }, addDevice = { model.push(Screen.AddDevice()) }, open = { peer, target ->
                if (model.screen === screen) model.openResolvedAgentUri(peer, target)
            })
        }
        is Screen.Conversation -> key(screen.model) {
            val conversationHub = checkNotNull(hub)
            val target = screen.model.target
            val workspace = model.workspace(screen.peer)
            val newSession = if (target is ConversationTarget.New) {
                val remote by conversationHub.state.collectAsState()
                val snapshot = remote
                val contacts = snapshot?.conversationContacts().orEmpty()
                val peers = contacts.mapTo(mutableSetOf()) { it.peerId }
                LaunchedEffect(peers) { conversationHub.view(peers) }
                val devices = contacts.map { contact ->
                    key(contact.peerId) {
                        val workspace = model.workspace(contact.peerId)
                        val listing by workspace.listing.collectAsState()
                        WhileVisible(workspace, resume = workspace::resume, pause = workspace::pause)
                        deviceSummary(checkNotNull(snapshot), contact, listing.path) to listing
                    }
                }
                NewSessionContext(
                    screen.peer, target, devices,
                    model::changeNewSessionDestination, model::recentNewSessionAgent, model::saveProjectDirectory,
                    browseFolders = { peer, environment, path -> model.workspace(peer).browseFolders(environment, path) },
                    createProject = { peer, runtime, path, name -> model.workspace(peer).createProject(runtime, path, name) },
                )
            } else {
                LaunchedEffect(screen.peer) { conversationHub.select(screen.peer) }
                null
            }
            val fallback = LocalUriHandler.current
            val openPage = rememberMessagePageOpener(model, screen, conversationHub, fallback)
            val links = remember(screen, fallback, openPage) {
                object : UriHandler {
                    override fun openUri(uri: String) {
                        val address = Uri.parse(uri)
                        when {
                            address.scheme == "agents" -> model.openAgentUri(uri, screen.peer)
                            address.isPairingInvitation() -> model.openPairingLink(uri)
                            address.isLoopbackWebPage() -> openPage(uri)
                            else -> fallback.openUri(uri)
                        }
                    }
                }
            }
            CompositionLocalProvider(LocalUriHandler provides links) {
                ConversationScreen(
                    conversationHub, screen.peer, workspace, screen.model,
                    back = { model.back() },
                    openConversation = { target -> if (model.screen === screen) model.openConversation(screen.peer, target) },
                    openProblems = { location -> model.push(Screen.Problems(location)) },
                    newSession = newSession,
                )
            }
        }
    }
}

@Composable
fun WhileVisible(key: Any, resume: () -> Unit, pause: () -> Unit) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(key, lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> resume()
                Lifecycle.Event.ON_STOP -> pause()
                else -> {}
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            pause()
        }
    }
}
