package com.aetheros

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.fragment.app.FragmentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.SwapVert
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.unit.dp
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.NavType
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.navigation.compose.rememberNavController
import androidx.navigation.navArgument
import com.aetheros.nativebridge.BiometricVaultKeyStore
import com.aetheros.sync.PeerHostService
import com.aetheros.ui.screens.FileBrowserScreen
import com.aetheros.ui.screens.HomeScreen
import com.aetheros.ui.screens.ImageGalleryScreen
import com.aetheros.ui.screens.ProvidersScreen
import com.aetheros.ui.screens.SettingsScreen
import com.aetheros.ui.screens.TransfersScreen
import com.aetheros.ui.screens.VideoPlayerScreen
import com.aetheros.ui.screens.VolumesScreen
import com.aetheros.ui.theme.AetherOSTheme
import com.aetheros.ui.theme.AppearanceRepository
import com.aetheros.ui.theme.LocalAetherPalette
import dagger.hilt.android.AndroidEntryPoint
import javax.inject.Inject

private data class TopTab(
    val route: String,
    val label: String,
    val icon: ImageVector
)

private val TOP_TABS = listOf(
    TopTab("home", "Home", Icons.Default.Home),
    TopTab("vaults", "Vaults", Icons.Default.Folder),
    TopTab("providers", "Providers", Icons.Default.Cloud),
    TopTab("activity", "Activity", Icons.Default.SwapVert),
    TopTab("settings", "Settings", Icons.Default.Settings)
)

@AndroidEntryPoint
class MainActivity : FragmentActivity() {
    @Inject
    lateinit var appearanceRepository: AppearanceRepository

    @Inject
    lateinit var biometricKeyStore: BiometricVaultKeyStore

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        enableEdgeToEdge()
        setContent {
            val appearance by appearanceRepository.settings.collectAsState()
            AetherOSTheme(settings = appearance) {
                Surface(
                    modifier = Modifier.fillMaxSize(),
                    color = MaterialTheme.colorScheme.background
                ) {
                    AetherAppShell()
                }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        if (biometricKeyStore.isPeerHostServiceEnabled) {
            runCatching { PeerHostService.start(this) }
        }
    }
}

@Composable
fun AetherAppShell() {
    val palette = LocalAetherPalette.current
    val navController = rememberNavController()
    val backStackEntry by navController.currentBackStackEntryAsState()
    val currentRoute = backStackEntry?.destination?.route
    val showBottomBar = currentRoute in TOP_TABS.map { it.route }

    fun navigateTopTab(route: String) {
        navController.navigate(route) {
            popUpTo(navController.graph.findStartDestination().id) {
                saveState = true
            }
            launchSingleTop = true
            restoreState = true
        }
    }

    Scaffold(
        containerColor = palette.canvas,
        bottomBar = {
            if (showBottomBar) {
                androidx.compose.foundation.layout.Column {
                    HorizontalDivider(color = palette.border, thickness = 1.dp)
                    NavigationBar(
                        containerColor = palette.surface,
                        tonalElevation = 0.dp
                    ) {
                        TOP_TABS.forEach { tab ->
                            val selected = currentRoute == tab.route
                            NavigationBarItem(
                                selected = selected,
                                onClick = { navigateTopTab(tab.route) },
                                icon = {
                                    Icon(
                                        imageVector = tab.icon,
                                        contentDescription = tab.label
                                    )
                                },
                                label = { Text(tab.label, maxLines = 1) },
                                colors = NavigationBarItemDefaults.colors(
                                    selectedIconColor = palette.accentText,
                                    selectedTextColor = palette.accentText,
                                    indicatorColor = palette.accentSoft,
                                    unselectedIconColor = palette.fog,
                                    unselectedTextColor = palette.fog
                                )
                            )
                        }
                    }
                }
            }
        }
    ) { innerPadding ->
        val isFullBleedRoute = currentRoute?.startsWith("video/") == true ||
            currentRoute?.startsWith("gallery/") == true
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(if (isFullBleedRoute) PaddingValues(0.dp) else innerPadding)
        ) {
            NavHost(navController = navController, startDestination = "home") {
                composable("home") {
                    HomeScreen(
                        navController = navController,
                        onNavigateTab = { tabRoute -> navigateTopTab(tabRoute) }
                    )
                }
                composable("vaults") {
                    VolumesScreen(navController = navController)
                }
                composable("providers") {
                    ProvidersScreen()
                }
                composable("activity") {
                    TransfersScreen()
                }
                composable("settings") {
                    SettingsScreen()
                }
                composable(
                    route = "browser/{volumeId}",
                    arguments = listOf(navArgument("volumeId") { type = NavType.StringType })
                ) { entry ->
                    val volumeId = entry.arguments?.getString("volumeId") ?: return@composable
                    FileBrowserScreen(volumeId = volumeId, navController = navController)
                }
                composable(
                    route = "video/{fileId}/{fileName}",
                    arguments = listOf(
                        navArgument("fileId") { type = NavType.LongType },
                        navArgument("fileName") { type = NavType.StringType }
                    )
                ) { entry ->
                    val fileId = entry.arguments?.getLong("fileId") ?: return@composable
                    val fileName = entry.arguments?.getString("fileName") ?: "Media"
                    VideoPlayerScreen(
                        fileId = fileId,
                        fileName = fileName,
                        navController = navController
                    )
                }
                composable(
                    route = "gallery/{volumeId}/{fileId}?folderId={folderId}",
                    arguments = listOf(
                        navArgument("volumeId") { type = NavType.StringType },
                        navArgument("fileId") { type = NavType.LongType },
                        navArgument("folderId") {
                            type = NavType.LongType
                            defaultValue = -1L
                        }
                    )
                ) { entry ->
                    val volumeId = entry.arguments?.getString("volumeId") ?: return@composable
                    val fileId = entry.arguments?.getLong("fileId") ?: return@composable
                    val fid = entry.arguments?.getLong("folderId") ?: -1L
                    ImageGalleryScreen(
                        volumeId = volumeId,
                        initialFileId = fileId,
                        folderId = if (fid > 0) fid else null,
                        navController = navController
                    )
                }
            }
        }
    }
}
