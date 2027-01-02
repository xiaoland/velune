package app.velune.android

import app.velune.bindings.VeluneApplication
import app.velune.bindings.application.ConfirmedProjectLocation
import app.velune.bindings.application.ProjectLibraryEdit
import app.velune.bindings.application.ProjectLibraryOperation
import app.velune.bindings.application.ProjectLibraryResult
import app.velune.bindings.application.ProjectLocation
import app.velune.bindings.application.ProjectLocationInput

internal fun createDirectoryProject(
    runtime: String,
    path: String,
    name: String,
    request: (ProjectLibraryOperation) -> ProjectLibraryResult,
): String {
    val location = request(ProjectLibraryOperation.ConfirmLocation(
        ProjectLocationInput.Directory(runtime, path),
    )) as ProjectLibraryResult.ConfirmedLocation
    val library = request(ProjectLibraryOperation.Read) as ProjectLibraryResult.Library
    val result = request(ProjectLibraryOperation.Edit(
        library.library.revision, ProjectLibraryEdit.Create(name, location.location, false),
    )) as ProjectLibraryResult.Library
    return checkNotNull(result.selectedProjectId)
}

internal fun VeluneApplication.updateProjectDirectories(
    runtimeId: String, projectId: String, name: String, primary: String, folders: List<String>,
) {
    val confirmed = (listOf(primary) + folders).distinct().map { path ->
        val result = manageProjectLibrary(ProjectLibraryOperation.ConfirmLocation(ProjectLocationInput.Directory(runtimeId, path)))
        (result as ProjectLibraryResult.ConfirmedLocation).location
    }
    val library = (manageProjectLibrary(ProjectLibraryOperation.Read) as ProjectLibraryResult.Library).library
    val project = checkNotNull(library.projects.firstOrNull { it.id == projectId }) { L10n.text("无法保存项目目录，请重试。") }
    val sites = confirmed.mapNotNull { (it.location as? ProjectLocation.Directory)?.site }.toSet()
    val kept = project.locations.filter { (it as? ProjectLocation.Directory)?.site !in sites }
        .map { ConfirmedProjectLocation(it, emptyList()) }
    manageProjectLibrary(ProjectLibraryOperation.Edit(
        library.revision,
        ProjectLibraryEdit.Edit(projectId, name, confirmed + kept, project.matchClues),
    ))
}
