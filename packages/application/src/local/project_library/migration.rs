use super::{ProjectImport, UnresolvedProjectImport, new_project, set_project_override};
use crate::config::ConversationOrganization;
use std::collections::HashMap;
use velune_application_api::{ProjectLocation, ProjectSite};

use super::{ProjectLibrary, ProjectOverride, ProjectSessionAddress, RuntimeError};

pub(in crate::local) fn migrate_explicit_projects(
    legacy: &ConversationOrganization,
    mut resolve_location: impl FnMut(&str) -> Option<ProjectLocation>,
    mut resolve_session: impl FnMut(&str) -> Option<ProjectSessionAddress>,
) -> Result<(ProjectLibrary, ProjectImport), RuntimeError> {
    let mut library = ProjectLibrary::default();
    let mut import = ProjectImport::default();
    let mut claimed = HashMap::new();
    for record in &legacy.projects {
        let mut project = new_project(
            record
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map_or_else(|| directory_name(&record.primary_folder), str::to_owned),
        )?;
        for key in record.all_folders() {
            let location = resolve_location(key);
            match location.and_then(|location| {
                claim_location(&mut claimed, &project.id, &location).then_some(location)
            }) {
                Some(location) => {
                    import.former_keys.insert(key.into(), project.id.clone());
                    if !project.locations.contains(&location) {
                        project.locations.push(location);
                    }
                }
                None => import.unresolved.push(UnresolvedProjectImport {
                    target: key.to_owned(),
                    conversation_id: None,
                }),
            }
        }
        // Preserve the explicitly saved project and name, including when a device is offline.
        import
            .former_keys
            .entry(record.primary_folder.clone())
            .or_insert_with(|| project.id.clone());
        library.projects.push(project);
    }
    for marks in &legacy.conversations {
        let Some(old_target) = &marks.project else {
            continue;
        };
        let Some(session) = resolve_session(&marks.conversation_id) else {
            import.unresolved.push(UnresolvedProjectImport {
                target: old_target.clone(),
                conversation_id: Some(marks.conversation_id.clone()),
            });
            continue;
        };
        let project_id = if let Some(id) = import.former_keys.get(old_target) {
            Some(id.clone())
        } else if let Some(location) = resolve_location(old_target) {
            match claimed.get(&location_key(&location)) {
                Some(id) => Some(id.clone()),
                None => {
                    let mut project = new_project(directory_name(old_target))?;
                    let id = project.id.clone();
                    claim_location(&mut claimed, &id, &location);
                    project.locations.push(location);
                    library.projects.push(project);
                    import.former_keys.insert(old_target.clone(), id.clone());
                    Some(id)
                }
            }
        } else {
            None
        };
        match project_id {
            Some(project_id) => set_project_override(
                &mut library,
                session,
                Some(ProjectOverride::Assign { project_id }),
            ),
            _ => import.unresolved.push(UnresolvedProjectImport {
                target: old_target.clone(),
                conversation_id: Some(marks.conversation_id.clone()),
            }),
        }
    }
    Ok((library, import))
}

fn directory_name(key: &str) -> String {
    let path = super::super::projects::scoped_folder_parts(key)
        .map_or_else(|| key.to_owned(), |(_, path)| path);
    let name = std::path::Path::new(&path)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty());
    name.unwrap_or("项目").to_owned()
}

#[derive(PartialEq, Eq, Hash)]
enum LocationKey {
    Directory(ProjectSite, String),
    Native(String, String, String, String),
}

fn location_key(location: &ProjectLocation) -> LocationKey {
    match location {
        ProjectLocation::Directory {
            site,
            canonical_path,
            ..
        } => LocationKey::Directory(site.clone(), canonical_path.clone()),
        ProjectLocation::Native { space } => LocationKey::Native(
            space.host_id.clone(),
            space.runtime_id.clone(),
            space.account_id.clone(),
            space.space_id.clone(),
        ),
    }
}

fn claim_location(
    claimed: &mut HashMap<LocationKey, String>,
    project_id: &str,
    location: &ProjectLocation,
) -> bool {
    claimed
        .entry(location_key(location))
        .or_insert_with(|| project_id.to_owned())
        == project_id
}
