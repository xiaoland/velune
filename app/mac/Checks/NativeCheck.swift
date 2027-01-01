#if VELUNE_DEV_CHECKS
import Foundation

/// An unmet expectation should fail the check process without generating a macOS crash report.
enum NativeCheck {
    static func require(_ condition: Bool, _ message: @autoclosure () -> String = "验收条件不满足",
                        file: StaticString = #fileID, line: UInt = #line) {
        guard condition else { fail(message(), file: file, line: line) }
    }

    static func unwrap<T>(_ value: T?, _ message: @autoclosure () -> String,
                          file: StaticString = #fileID, line: UInt = #line) -> T {
        guard let value else { fail(message(), file: file, line: line) }
        return value
    }

    static func fail(_ message: String, file: StaticString = #fileID, line: UInt = #line) -> Never {
        FileHandle.standardError.write(Data("FAIL \(file):\(line) \(message)\n".utf8))
        exit(EXIT_FAILURE)
    }
}
#endif
