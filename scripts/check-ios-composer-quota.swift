import Foundation

@main struct CheckMobileComposerQuota {
    static func main() {
        var failures = 0
        func expect(_ condition: Bool, _ behavior: String) {
            print("\(condition ? "PASS" : "FAIL") \(behavior)")
            if !condition { failures += 1 }
        }
        let first = ComposerQuotaReading.entries(["100%", "credits 32.50"])
        let failed = first.failed("读取失败", retainedMessage: "显示上次读数")
        let pending = failed.refreshing(message: "再次读取")
        let failedAgain = pending.failed("仍失败", retainedMessage: "显示上次读数")
        func showsRetained(_ state: ComposerQuotaReading<String>) -> Bool {
            guard case .entries(let values, _, let lastReading) = state else { return false }
            return values == ["100%", "credits 32.50"] && lastReading
        }
        expect(showsRetained(failed) && showsRetained(pending) && showsRetained(failedAgain),
               "review 4: while the second read is suspended, exhaustion and credits remain historical")

        let empty = ComposerQuotaReading<String>.entries([])
        if case .entries(let values, _, _) = empty.refreshing(message: nil) {
            expect(values.isEmpty, "a completed empty result stays visible during refresh")
        } else {
            expect(false, "a completed empty result stays visible during refresh")
        }
        if case .loading = ComposerQuotaReading<String>.loading.refreshing(message: nil) {
            expect(true, "the first read has a loading state")
        } else {
            expect(false, "the first read has a loading state")
        }

        if failures != 0 { exit(1) }
    }
}
