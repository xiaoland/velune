use super::{Path, ProjectImport, RuntimeError, UnresolvedProjectImport, load, new_project};
use serde::Deserialize;
use std::collections::BTreeSet;
use velune_application_api::{ProjectLibrary, ProjectLocation, ProjectOverride};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    schema_version: u32,
    projects: Vec<LegacyProject>,
}

#[derive(Deserialize)]
struct LegacyProject {
    id: String,
    name: String,
    folders: Vec<LegacyFolder>,
}

#[derive(Deserialize)]
struct LegacyFolder {
    #[serde(rename = "peerID")]
    peer_id: Option<String>,
    path: String,
}

pub(in crate::local) fn import_cross_device_projects(
    home: &Path,
    library: &mut ProjectLibrary,
    import: &mut ProjectImport,
    mut resolve: impl FnMut(Option<&str>, &str) -> Option<ProjectLocation>,
) -> Result<(), RuntimeError> {
    let Some(document) = load::<Document>(&home.join("cross-device-projects.json"))? else {
        return Ok(());
    };
    if document.schema_version != 1 {
        return Err(RuntimeError::invalid("跨设备项目迁移遇到不受支持的版本"));
    }
    let mut imported = BTreeSet::new();
    for item in document.projects {
        let mut project = new_project(item.name.trim().to_owned())?;
        project.id = item.id.to_ascii_lowercase();
        import
            .former_keys
            .insert(format!("cross-project:{}", item.id), project.id.clone());
        import
            .former_keys
            .insert(format!("cross-project:{}", project.id), project.id.clone());
        for folder in item.folders {
            match resolve(folder.peer_id.as_deref(), &folder.path) {
                Some(location)
                    if !library.projects.iter().any(|existing| {
                        imported.contains(&existing.id)
                            && existing
                                .locations
                                .iter()
                                .any(|root| same_location(root, &location))
                    }) =>
                {
                    if !project
                        .locations
                        .iter()
                        .any(|root| same_location(root, &location))
                    {
                        project.locations.push(location);
                    }
                }
                _ => import.unresolved.push(UnresolvedProjectImport {
                    target: folder.peer_id.map_or_else(
                        || folder.path.clone(),
                        |peer| super::super::projects::scoped_folder(&peer, &folder.path),
                    ),
                    conversation_id: None,
                }),
            }
        }
        let mut replaced = BTreeSet::new();
        library.projects.retain(|old| {
            if imported.contains(&old.id)
                || !old.locations.iter().any(|root| {
                    project
                        .locations
                        .iter()
                        .any(|location| same_location(location, root))
                })
            {
                return true;
            }
            replaced.insert(old.id.clone());
            if old.name != project.name && !project.former_names.contains(&old.name) {
                project.former_names.push(old.name.clone());
            }
            for location in &old.locations {
                if !project
                    .locations
                    .iter()
                    .any(|root| same_location(root, location))
                {
                    project.locations.push(location.clone());
                }
            }
            false
        });
        for id in import.former_keys.values_mut() {
            if replaced.contains(id) {
                *id = project.id.clone();
            }
        }
        for entry in &mut library.overrides {
            if let ProjectOverride::Assign { project_id } = &mut entry.selection
                && replaced.contains(project_id)
            {
                *project_id = project.id.clone();
            }
        }
        imported.insert(project.id.clone());
        library.projects.push(project);
    }
    Ok(())
}

fn same_location(first: &ProjectLocation, second: &ProjectLocation) -> bool {
    match (first, second) {
        (
            ProjectLocation::Directory {
                site: a,
                canonical_path: first,
                ..
            },
            ProjectLocation::Directory {
                site: b,
                canonical_path: second,
                ..
            },
        ) => a == b && first == second,
        _ => first == second,
    }
}
