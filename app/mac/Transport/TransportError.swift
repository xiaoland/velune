import Foundation
import VeluneBindings

enum TransportError: LocalizedError {
    indirect case operation(String, TransportError)
    case unavailable
    case invalidHome
    case incompatibleCore
    case closed
    case quitting
    case submissionCancelled
    case rejected(String)
    case diagnostic(failureClass: FailureClass?, detail: String, code: String, phase: String, operationID: String, userFacing: UserFacing?)

    var errorDescription: String? {
        switch self {
        case .operation(_, let cause): return cause.errorDescription
        case .unavailable: return L10n.text("本地核心无法打开，请检查应用安装和配置目录后重试。")
        case .invalidHome: return L10n.text("VELUNE_HOME 必须使用绝对目录路径；留空可使用默认目录。")
        case .incompatibleCore: return L10n.text("应用与内嵌核心版本不匹配，请重新安装完整应用。")
        case .closed: return L10n.text("本地核心已关闭，请重新打开应用。")
        case .quitting: return L10n.text("应用正在退出。")
        case .submissionCancelled: return L10n.text("发送已取消。")
        case .rejected(let message): return L10n.diagnostic(message)
        case .diagnostic(_, let detail, let code, let phase, let operationID, _):
            let message = L10n.diagnostic(detail)
            return operationID.isEmpty
                ? L10n.text("{0}（阶段：{1}，代码：{2}）", message, phase, code)
                : L10n.text("{0}（诊断编号：{1}，阶段：{2}，代码：{3}）", message, operationID, phase, code)
        }
    }

    var isSubmissionCancelled: Bool {
        switch self {
        case .submissionCancelled: return true
        case .operation(_, let cause): return cause.isSubmissionCancelled
        case .diagnostic(_, _, let code, _, _, _): return code == "submission_cancelled"
        default: return false
        }
    }

    var terminationDiagnostic: (detail: String, isRefusal: Bool)? {
        switch self {
        case .operation(_, let cause): return cause.terminationDiagnostic
        case .diagnostic(let failureClass, let detail, _, let phase, _, _):
            return (detail, failureClass == .busy && phase == "shutdown")
        default: return nil
        }
    }
}
