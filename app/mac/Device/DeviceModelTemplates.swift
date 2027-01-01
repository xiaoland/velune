import Foundation
import VeluneBindings

/// Every successful write returns the whole catalog. Keep the last success even if later writes fail.
private struct TemplateBatch: Sendable {
    var latest: [ModelTemplate]?
    var saved = 0
    var failures: [AppProblem] = []

    init(_ templates: [ModelTemplate], using transport: Transport) {
        for template in templates {
            do {
                latest = try transport.saveTemplate(template)
                saved += 1
            } catch {
                failures.append(AppProblem.failure(error, source: L10n.text("添加模型模板「{value}」", template.name)))
            }
        }
    }
}

extension DeviceStore {
    func saveTemplate(_ value: ModelTemplate, onFailure: ((Error) -> Void)? = nil, onSaved: (() -> Void)? = nil) {
        if isPreview {
            var saved = value
            if saved.id.isEmpty { saved.id = UUID().uuidString }
            applyModelTemplates(modelTemplates.filter { $0.id != saved.id } + [saved])
            onSaved?()
            return
        }
        request(.saveTemplate, { try $0.saveTemplate(value) }) { [weak self] receipt in
            switch receipt {
            case .success(let result):
                self?.applyModelTemplates(result)
                onSaved?()
            case .failure(let error):
                onFailure?(error)
            }
        }
    }

    func saveTemplates(_ values: [ModelTemplate], onSaved: @escaping (Int) -> Void) {
        guard !values.isEmpty else { return }
        if isPreview {
            for value in values { saveTemplate(value) }
            onSaved(values.count)
            return
        }
        enqueue(.saveTemplate, { TemplateBatch(values, using: $0) }) { [weak self] result in
            if let templates = result.latest { self?.applyModelTemplates(templates) }
            self?.appendProblems(result.failures)
            onSaved(result.saved)
        }
    }

    func deleteTemplate(_ id: String) {
        if isPreview {
            applyModelTemplates(modelTemplates.filter { $0.id != id })
            return
        }
        enqueue(.deleteTemplate, { try $0.deleteTemplate(id: id) }) { [weak self] result in
            self?.applyModelTemplates(result)
        }
    }
}
