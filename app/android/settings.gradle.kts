pluginManagement { repositories { google(); mavenCentral(); gradlePluginPortal() } }
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories { google(); mavenCentral() }
}
// Share the short-lived compiler across Velune worktrees using this Gradle home.
System.setProperty(
    "kotlin.daemon.options",
    "autoshutdownIdleSeconds=120,runFilesPath=${gradle.gradleUserHomeDir.resolve("velune-kotlin-daemon").absolutePath}",
)
rootProject.name = "VeluneAndroid"
include(":app", ":bindings")
