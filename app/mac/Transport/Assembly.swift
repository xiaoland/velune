import Foundation
import VeluneBindings

extension Transport {
    func assemblyRules() throws -> [AssemblyRule] {
        try withApplication("assemblyRules", .reads, .read) { try $0.assemblyRules() }
    }

    func saveAssemblyRule(_ rule: AssemblyRule) throws {
        try withApplication("saveAssemblyRule", .writes, .write) { try $0.saveAssemblyRule(rule: rule) }
    }

    func deleteAssemblyRule(_ id: String) throws {
        try withApplication("deleteAssemblyRule", .writes, .write) { try $0.deleteAssemblyRule(ruleId: id) }
    }

    /// What the open session should load, against what its agent reported.
    func loadedResources() throws -> [LoadedResource] {
        try withApplication("loadedResources", .reads, .read) { try $0.loadedResources() }
    }

    /// Switches one resource for the open session; nil drops the manual setting. The core keeps it with the session.
    func setAssemblyOverride(templateID: String, enabled: Bool?) throws {
        try withApplication("setAssemblyOverride", .writes, .write) {
            try $0.setAssemblyOverride(templateId: templateID, enabled: enabled)
        }
    }
}

extension Transport {
    func previewAssembly(_ context: AssemblyContext) throws -> [AssemblyDecision] {
        try withApplication("previewAssembly", .reads, .read) {
            try $0.previewAssembly(context: context, overrides: [])
        }
    }
}
