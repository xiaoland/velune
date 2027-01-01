import AppKit
import VeluneBindings

struct BudgetDraft {
    struct Price {
        var free = false
        var input = ""
        var output = ""
    }
    var prices: [String: Price] = [:]
    var balance = ""
    var reserve = ""
    var asOf: Int64?
    var expiresAt: Int64?
    var expanded = false

    init(_ budget: ProviderBudget? = nil) {
        guard let budget else { return }
        for id in budget.freeModels { prices[id] = Price(free: true) }
        for rate in budget.rates {
            prices[rate.modelId] = Price(input: Self.dollars(rate.inputCentsPerMillion), output: Self.dollars(rate.outputCentsPerMillion))
        }
        if let credits = budget.credits {
            reserve = Self.dollars(credits.reserveCents)
            balance = credits.balanceCents.map(Self.dollars) ?? ""
            asOf = credits.asOfMs
            expiresAt = credits.expiresAtMs
        }
    }

    private static func dollars(_ cents: UInt64) -> String {
        String(cents / 100) + "." + String(format: "%02d", Int(cents % 100))
    }

    private func cents(_ text: String) -> UInt64? {
        let pieces = text.split(separator: ".", omittingEmptySubsequences: false)
        guard pieces.count <= 2, !pieces[0].isEmpty, pieces.joined().allSatisfy({ $0.isASCII && $0.isNumber }) else { return nil }
        let decimal = pieces.count > 1 ? String(pieces[1]) : ""
        guard decimal.count <= 2 else { return nil }
        return UInt64(String(pieces[0]) + decimal.padding(toLength: 2, withPad: "0", startingAt: 0))
    }

    func resolve(_ models: [ProviderModelDraft]) -> (value: ProviderBudget?, error: String?) {
        var free: [String] = []
        var rates: [ModelRate] = []
        for id in Set(models.map(\.providerModelID)).sorted() {
            let price = prices[id] ?? Price()
            if price.free { free.append(id); continue }
            if price.input.isEmpty && price.output.isEmpty && balance.isEmpty { continue }
            guard let input = cents(price.input), let output = cents(price.output), input > 0 || output > 0 else {
                return (nil, L10n.text("请填写「{value}」的输入和输出单价。", id))
            }
            rates.append(ModelRate(modelId: id, inputCentsPerMillion: input, outputCentsPerMillion: output))
        }
        var credits: CreditBudget?
        if !reserve.isEmpty || !balance.isEmpty {
            guard let floor = cents(reserve.isEmpty ? "0" : reserve), balance.isEmpty || cents(balance) != nil else {
                return (nil, L10n.text("金额最多保留两位小数。"))
            }
            if !balance.isEmpty, let expiresAt, let asOf, expiresAt <= asOf {
                return (nil, L10n.text("到期时间须晚于核对时间。"))
            }
            credits = CreditBudget(reserveCents: floor, balanceCents: cents(balance), asOfMs: balance.isEmpty ? nil : asOf,
                                   expiresAtMs: balance.isEmpty ? nil : expiresAt)
        }
        guard credits != nil || !free.isEmpty || !rates.isEmpty else { return (nil, nil) }
        return (ProviderBudget(freeModels: free, rates: rates, credits: credits), nil)
    }
}

@MainActor private final class BalanceExpiryPicker: NSDatePicker {
    let changed: (Int64) -> Void
    var milliseconds: Int64 { Int64(dateValue.timeIntervalSince1970 * 1000) }

    init(_ stamp: Int64?, changed: @escaping (Int64) -> Void) {
        self.changed = changed
        super.init(frame: .zero)
        datePickerStyle = .textFieldAndStepper
        datePickerElements = [.yearMonthDay, .hourMinute]
        controlSize = .small
        dateValue = stamp.map { Date(timeIntervalSince1970: Double($0) / 1000) }
            ?? Calendar.current.startOfDay(for: Date.now.addingTimeInterval(86400))
        isHidden = stamp == nil
        setAccessibilityLabel(L10n.text("到期时间"))
        target = self
        action = #selector(update)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }
    @objc private func update() { changed(milliseconds) }
}

extension ProviderEditorController {
    private func amount(_ title: String, _ text: String, in form: SettingsFormView, change: @escaping (String) -> Void) {
        let field = ProviderSettingsLayout.field(title, text, prompt: "—", change: change)
        SettingsControls.inlineField(field)
        field.alignment = .right
        form.row(title, field)
    }

    func appendCredits(to form: SettingsFormView) {
        let content = SettingsFormView()
        let automatic = canReportUsdBalance(source: composition.quotaSource, endpoint: endpoint)
        let expiry = BalanceExpiryPicker(budget.expiresAt) { [weak self] stamp in
            self?.budget.expiresAt = stamp
            self?.updateSave()
        }
        let enableExpiry = SettingsSwitch(L10n.text("到期时间"), value: budget.expiresAt != nil) { [weak self] enabled in
            expiry.isHidden = !enabled
            self?.budget.expiresAt = enabled ? expiry.milliseconds : nil
            self?.updateSave()
        }
        let expiryRow = SettingsFormView()
        expiryRow.row(L10n.text("到期时间"), ToolUI.row(expiry, enableExpiry), trailing: true)
        expiryRow.isHidden = budget.balance.isEmpty
        amount(L10n.text("保留余额（USD）"), budget.reserve, in: content) { [weak self] text in
            self?.budget.reserve = text
            self?.updateSave()
        }
        amount(L10n.text("手动余额（USD）"), budget.balance, in: content) { [weak self] text in
            self?.budget.balance = text
            expiryRow.isHidden = text.isEmpty
            self?.budget.asOf = text.isEmpty ? nil : Int64(Date().timeIntervalSince1970 * 1000)
            self?.updateSave()
        }
        content.add(expiryRow)
        content.note(automatic ? L10n.text("只填保留金额时需要可读取的美元余额。手动余额按此后 Velune 的用量和模型单价估算。")
                               : L10n.text("此来源不提供美元余额。填写手动余额后，按 Velune 用量估算。"))
        if let stamp = budget.asOf {
            let date = Date(timeIntervalSince1970: Double(stamp) / 1000)
            content.note(L10n.text("上次核对 {value}", date.formatted(date: .abbreviated, time: .shortened)))
        }
        form.group()
        let summary: String
        if !budget.balance.isEmpty {
            let expired = budget.expiresAt.map { $0 <= Int64(Date.now.timeIntervalSince1970 * 1000) } ?? false
            summary = expired ? L10n.text("余额已过期") : L10n.text("手动估算")
        } else if budget.reserve.isEmpty {
            summary = L10n.text("关闭")
        } else {
            summary = automatic ? L10n.text("自动") : L10n.text("余额待核对")
        }
        let section = form.disclosure(L10n.text("余额保护"), content: content, expanded: budget.expanded, summary: summary)
        section.onChange = { [weak self] in self?.budget.expanded = $0 }
    }

    func appendPrice(to form: SettingsFormView, model: ProviderModelDraft) {
        let id = model.providerModelID
        let price = budget.prices[id] ?? BudgetDraft.Price()
        let currentID: (ProviderEditorController) -> String = { editor in
            editor.models.first(where: { $0.id == model.id })?.providerModelID ?? id
        }
        let content = SettingsFormView()
        let rates = SettingsFormView()
        let toggle = SettingsSwitch(L10n.text("免费模型"), value: price.free) { [weak self, weak rates] free in
            guard let self else { return }
            budget.prices[currentID(self), default: .init()].free = free
            rates?.isHidden = free
            updateSave()
        }
        content.row(L10n.text("免费模型"), toggle, trailing: true)
        amount(L10n.text("输入"), price.input, in: rates) { [weak self] value in
            guard let self else { return }
            budget.prices[currentID(self), default: .init()].input = value
            updateSave()
        }
        amount(L10n.text("输出"), price.output, in: rates) { [weak self] value in
            guard let self else { return }
            budget.prices[currentID(self), default: .init()].output = value
            updateSave()
        }
        rates.note(L10n.text("美元 / 百万 Token。同一提供商的同名模型 ID 共用单价。"))
        content.addSection(rates)
        rates.isHidden = price.free
        form.group()
        form.disclosure(L10n.text("路由计价"), content: content, summary: price.free ? L10n.text("免费") : price.input.isEmpty ? L10n.text("未设置") : L10n.text("按用量"))
    }
}
