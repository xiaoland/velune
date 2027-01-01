import Foundation
import VeluneBindings

extension Transport {
    /// Keep the editing revision of a resource snapshot independent from the
    /// configuration and conversation views using the same connection.
    func resourceEditor() -> Transport {
        guard isRemote else { return self }
        return Transport(stateDirectory: stateDirectory, telemetry: telemetryResult) { [self] in
            try configurationEditor().application
        }
    }

    func listResourceTemplates() throws -> [ResourceTemplateSummary] {
        try withApplication("listResourceTemplates", .reads, .read) { try $0.listResourceTemplates() }
    }

    func readResourceTemplate(_ id: String) throws -> ResourceTemplate {
        try withApplication("readResourceTemplate", .reads, .read) { try $0.readResourceTemplate(templateId: id) }
    }

    func distributeResourceTemplate(from device: String, template: ResourceTemplate, expected: String?,
                                    targets: [TemplateApplyTarget]) throws -> ResourceSaveResult {
        try withApplication("distributeResourceTemplate", .writes, .write) {
            try $0.distributeResourceTemplate(sourceDeviceId: device, template: template,
                                              expectedVersion: expected, targets: targets)
        }
    }

    func distributeResourceRule(from device: String, template: ResourceTemplate, rule: AssemblyRule) throws -> ResourceSaveResult {
        try withApplication("distributeResourceTemplate", .writes, .write) {
            try $0.distributeResourceRule(sourceDeviceId: device, template: template, rule: rule)
        }
    }

    func importGitResource(directory: String, commit: String, kind: RuntimeResourceKind,
                           name: String, version: String?) throws -> ResourceSaveResult {
        try withApplication("importGitResource", .writes, .write) {
            try $0.importGitResource(directory: directory, ifCommit: commit, kind: kind,
                                     name: name, ifVersion: version)
        }
    }

    func saveResourceTemplate(_ template: ResourceTemplate) throws -> ResourceSaveResult {
        try withApplication("saveResourceTemplate", .writes, .write) {
            try $0.saveResourceTemplate(template: template)
        }
    }

    func deleteResourceTemplate(_ id: String) throws {
        try withApplication("deleteResourceTemplate", .writes, .write) {
            try $0.deleteResourceTemplate(templateId: id)
        }
    }

    func importRuntimeResource(runtimeID: String, kind: RuntimeResourceKind, path: String) throws -> ResourceTemplateImport {
        try withApplication("importRuntimeResource", .writes, .write) {
            try $0.importRuntimeResource(runtimeId: runtimeID, kind: kind, path: path)
        }
    }

    func adoptRuntimeResource(runtimeID: String, kind: RuntimeResourceKind, path: String) throws -> ResourceSaveResult {
        try withApplication("adoptRuntimeResource", .writes, .write) {
            try $0.adoptRuntimeResource(runtimeId: runtimeID, kind: kind, path: path)
        }
    }

    func resourceSyncStatus() throws -> [ResourceSyncStatus] {
        try withApplication("resourceSyncStatus", .reads, .read) { try $0.resourceSyncStatus() }
    }

    func resourceDrift(runtimeID: String, templateID: String) throws -> [ResourceDriftFile] {
        try withApplication("resourceDrift", .reads, .read) {
            try $0.resourceDrift(runtimeId: runtimeID, templateId: templateID)
        }
    }

    func resourceCatalog() throws -> ResourceCatalogSnapshot {
        try withApplication("resourceCatalog", .reads, .read) { try $0.resourceCatalog() }
    }

    func applyResourceTemplate(_ id: String, targets: [TemplateApplyTarget]) throws -> [TemplateApplyReport] {
        try withApplication("applyResourceTemplate", .writes, .write) {
            try $0.applyResourceTemplate(templateId: id, targets: targets)
        }
    }

    func resourceNativeImport(runtimeID: String, templateID: String) throws -> ResourceTemplateImport {
        try withApplication("resourceNativeImport", .writes, .write) {
            try $0.resourceNativeImport(runtimeId: runtimeID, templateId: templateID)
        }
    }

    func resolveResourceBinding(runtimeID: String, templateID: String,
                                resolution: ResourceBindingResolution) throws -> ResourceBindingReceipt {
        try withApplication("resolveResourceBinding", .writes, .write) {
            try $0.resolveResourceBinding(runtimeId: runtimeID, templateId: templateID, resolution: resolution)
        }
    }
}
