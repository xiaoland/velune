import Combine
import Foundation
import VeluneBindings

@MainActor final class RuntimeInteractionDraft: ObservableObject {
    @Published var values: [String: String] = [:]
    @Published var selectedOptions: [String: Set<String>] = [:]
    @Published var otherAnswers: Set<String> = []
    @Published var page = 0

    init(interaction: RuntimeInteraction? = nil) {
        guard let interaction else { return }
        let questions: [InteractionQuestion]
        switch interaction.kind {
        case .userInput(let items), .asyncUserInput(let items, _): questions = items
        case .approval: questions = []
        }
        for question in questions {
            guard let value = question.defaultText else { continue }
            if question.options.isEmpty { values[question.id] = value }
            else if question.options.contains(where: { $0.id == value }) { selectedOptions[question.id] = [value] }
            else if question.allowOther { values[question.id] = value; otherAnswers.insert(question.id) }
        }
    }
    enum Progress {
        case incomplete(index: Int)
        case complete([InteractionAnswer])

        var firstUnanswered: Int? {
            if case .incomplete(let index) = self { return index }
            return nil
        }
    }

    func progress(for questions: [InteractionQuestion]) -> Progress {
        var answers: [InteractionAnswer] = []
        for (index, question) in questions.enumerated() {
            let values = answerValues(question)
            guard !values.isEmpty else { return .incomplete(index: index) }
            answers.append(InteractionAnswer(questionId: question.id, values: values))
        }
        return .complete(answers)
    }

    private func answerValues(_ question: InteractionQuestion) -> [String] {
        var result = question.options.filter { selectedOptions[question.id, default: []].contains($0.id) }.map(\.id)
        if question.options.isEmpty || (question.allowOther && (question.multiple || otherAnswers.contains(question.id))), let value = values[question.id], !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { result.append(value) }
        return result
    }
    func clear() {
        values = [:]; selectedOptions = [:]; otherAnswers = []; page = 0
    }
}
