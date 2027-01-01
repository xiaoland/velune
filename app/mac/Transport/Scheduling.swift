import Foundation
import VeluneBindings

extension ScheduledTasksOperation {
    enum Effect { case refresh, preview, mutation }

    var effect: Effect {
        switch self {
        case .list: .refresh
        case .previewImport, .previewSchedule: .preview
        case .save, .setEnabled, .delete, .runNow, .import, .confirmHandover: .mutation
        }
    }
}

extension Transport {
    func scheduledTasks(_ operation: ScheduledTasksOperation) throws -> ScheduledTasksState {
        switch operation.effect {
        case .refresh, .preview:
            return try withApplication("scheduledTasks", .reads, .read) { try $0.scheduledTasks(operation: operation) }
        case .mutation:
            return try withApplication("scheduledTasks", .writes, .write) { try $0.scheduledTasks(operation: operation) }
        }
    }
}
