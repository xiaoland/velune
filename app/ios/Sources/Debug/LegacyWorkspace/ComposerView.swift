#if DEBUG
import SwiftUI
import PhotosUI
import UniformTypeIdentifiers

struct ComposerArea: View {
    @ObservedObject var model: ConversationModel
    @ObservedObject var controller: WorkspaceController
    let split: Bool
    @State private var focused = false
    @State private var focusRequest: ObjectIdentifier?
    @State private var photos: [PhotosPickerItem] = []
    @State private var importing = false
    @State private var choosingProject = false
    @State private var choosingAgent = false
    @State private var choosingDevice = false
    @State private var managingProjects = false
    @State private var projectSearch = ""
    @State private var movingToDevice: String?
    @State private var projectOnAnotherDevice: (peer: String, project: WorkingDirectoryProject)?

    private var browser: ConversationBrowserModel? { controller.browser(for: model) }
    private var harnesses: [HarnessChoice] { browser?.agentChoices(for: model) ?? [] }
    private var harness: HarnessChoice? { browser?.harness(model.runtimeID) }
    private var runtimeName: String {
        if model.runtimeID.isEmpty || !model.composer.projectAvailable { return L10n.text("选择代理") }
        if let name = harness?.name ?? browser?.runtimes.first(where: { $0.id == model.runtimeID })?.name { return name }
        return browser?.harnesses != nil ? L10n.text("代理不可用") : L10n.text("代理")
    }
    private var modelName: String {
        if let selection = model.composer.selection { return model.composer.modelEntries.first { $0.selection == selection }?.name ?? L10n.text("所选模型") }
        return model.composer.nextTurn?.modelName ?? L10n.text("代理默认")
    }
    private var executionSummary: String {
        guard model.composer.projectAvailable else { return L10n.text("执行设置") }
        let modelLabel = model.composer.nextTurn?.modelName
            ?? model.composer.modelEntries.first { $0.selection == model.composer.selection }?.name
        let selected = modelLabel.map { name in model.composer.effectiveEffort.map { L10n.text("{0}（{1}）", name, $0) } ?? name }
        return selected ?? harness?.name ?? browser?.runtimes.first { $0.id == model.runtimeID }?.name ?? L10n.text("执行设置")
    }
    private var projectName: String {
        if let key = model.composer.destination.project {
            return browser?.selectableProjects.first { $0.project == key }?.name
                ?? model.composer.destination.projectName ?? key
        }
        guard let cwd = model.cwd else { return L10n.text("无项目") }
        return browser?.workingDirectoryProjects[model.runtimeID]?.first { $0.directories.contains(cwd) }?.name
            ?? URL(fileURLWithPath: cwd).lastPathComponent
    }
    private var openingConversation: Bool { model.target.conversation != nil && model.loading }
    private struct FocusRequest: Equatable { let target: ObjectIdentifier?; let waitingForOpen: Bool }
    private func matchingProjects(in browser: ConversationBrowserModel) -> [WorkingDirectoryProject] {
        let query = projectSearch.trimmingCharacters(in: .whitespacesAndNewlines)
        return browser.selectableProjects.filter { query.isEmpty || $0.name.localizedStandardContains(query) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            status
            if let queue = model.snapshot?.followUp.queue, !queue.isEmpty { queueList(queue) }
            if split {
                Label(model.title, systemImage: "arrow.turn.down.right").labelStyle(.titleAndIcon)
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                    .padding(.horizontal, 6)
                    .accessibilityLabel(L10n.text("发往：{value}", model.title))
            }
            if model.snapshot?.conversation.parentConversationId != nil {
                VStack(alignment: .leading, spacing: 2) {
                    Label(L10n.text("子代理 会话 · 只读"), systemImage: "lock")
                    if let harness {
                        Text(harness.name).font(.caption)
                        Text(harness.environmentDetail).font(.caption)
                    }
                }
                .font(.callout).foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading).padding(8)
            } else if openingConversation {
                Button(L10n.text("输入消息"), action: requestFocus)
                    .buttonStyle(.plain).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, minHeight: 36, alignment: .leading)
                    .padding(.horizontal, 6)
            } else {
                if !model.composer.inputAttachments.isEmpty { attachments }
                editor
                controls
            }
        }
        .padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 10)
        .floatingSurface(RoundedRectangle(cornerRadius: 24, style: .continuous))
        .padding(.horizontal, 16).padding(.top, 6).padding(.bottom, 12)
        .frame(maxWidth: 880).frame(maxWidth: .infinity)
        .onChange(of: controller.composerFocusRequest) { _, _ in requestFocus() }
        .onChange(of: ObjectIdentifier(model)) { _, id in
            if focusRequest != id { focusRequest = nil }
            if openingConversation { focused = false }
        }
        .task(id: FocusRequest(target: focusRequest, waitingForOpen: openingConversation)) {
            guard focusRequest == ObjectIdentifier(model), !openingConversation else { return }
            focused = true
            focusRequest = nil
        }
        .sheet(isPresented: $choosingProject) { projectPicker }
        .sheet(isPresented: $managingProjects) {
            if let browser { ProjectManagementView(browser: browser, model: model) }
        }
        .sheet(isPresented: $choosingAgent) { agentPicker }
        .sheet(isPresented: $choosingDevice) { executionDevicePicker }
        .onChange(of: model.target) { _, _ in
            choosingProject = false; choosingAgent = false; choosingDevice = false; managingProjects = false
            movingToDevice = nil; projectOnAnotherDevice = nil
        }
        .onChange(of: photos) { _, items in
            for item in items { Task { await attach(item) } }
            photos = []
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.image], allowsMultipleSelection: true) { result in
            guard case .success(let urls) = result else { return }
            for url in urls {
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                if let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, UInt64(size) > composerAttachmentByteLimit() {
                    model.composer.addOversizedAttachment(name: url.lastPathComponent, bytes: UInt64(size))
                } else if let data = try? Data(contentsOf: url, options: .mappedIfSafe) {
                    model.composer.addAttachment(name: url.lastPathComponent, data: data)
                }
            }
        }
    }

    private func requestFocus() {
        if openingConversation { focusRequest = ObjectIdentifier(model) }
        else { focused = true }
    }

    @ViewBuilder private var status: some View {
        if model.snapshot?.followUp.controlHandoff == .released {
            HStack {
                Text(L10n.text("控制权已交还")).foregroundStyle(.secondary)
                Button(L10n.text("恢复 Velune 执行")) { model.reclaimControl() }.disabled(model.busy)
            }.font(.caption)
        } else if model.snapshot?.followUp.controlHandoff == .releasing {
            HStack {
                Text(L10n.text("正在交还控制权…")).foregroundStyle(.secondary)
                Button(L10n.text("取消交接")) { model.reclaimControl() }.disabled(model.busy)
            }.font(.caption)
        } else if model.isNew, !model.composer.projectAvailable {
            HStack {
                Label(harnesses.isEmpty ? L10n.text("项目当前没有可用的执行目标。") : L10n.text("请为此项目选择执行代理。"), systemImage: "exclamationmark.circle")
                    .foregroundStyle(.secondary)
                if harnesses.isEmpty, browser != nil {
                    Button(L10n.text("管理项目")) { managingProjects = true }
                }
            }.font(.caption)
        } else if let message = model.composer.inputLockMessage {
            Label(message, systemImage: "lock.fill").font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
        }
        if let failure = model.failure {
            HStack(alignment: .firstTextBaseline) {
                Label(failure, systemImage: "exclamationmark.triangle").foregroundStyle(.orange).lineLimit(2)
                Spacer()
                ProblemsButton()
            }.font(.caption)
        }
        if !openingConversation {
            if !model.composer.legacyInputs.isEmpty {
                Menu(L10n.text("恢复本机旧输入")) {
                    ForEach(model.composer.legacyInputs) { entry in Button(entry.title) { model.composer.importLegacyInput(entry.content, target: entry.target) } }
                }.font(.caption).disabled(model.busy)
            } else if model.composer.legacyInput != nil { Button(L10n.text("恢复本机旧输入"), action: model.composer.importLegacyInput).font(.caption).disabled(model.busy) }
            if let message = model.composer.composerFailure {
                Text(message).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
            } else if model.composer.needsModelForEffort {
                Text(L10n.text("请选择模型以确定推理强度。")).font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private func queueList(_ queue: [QueuedMessage]) -> some View {
        let followUp = model.snapshot?.followUp
        let unknown = followUp?.paused == .deliveryUnknown
        let confirming = followUp?.waiting == .deliveryConfirmation
        return VStack(alignment: .leading, spacing: 4) {
            if unknown, let item = queue.first(where: \.deliveryLocked) {
                Text(L10n.text("第一条发送结果未知。再次发送可能产生重复消息。")).font(.caption)
                HStack {
                    Button(L10n.text("再次发送")) {
                        if let operation = item.actions.retryUnknown.operationId {
                            model.changeQueue(.retryUnknown(id: item.id, operationId: operation), source: "再次发送")
                        }
                    }
                        .disabled(!item.actions.retryUnknown.enabled)
                    Button(L10n.text("放弃")) {
                        if let operation = item.actions.discardUnknown.operationId {
                            model.changeQueue(.discardUnknown(id: item.id, operationId: operation), source: "放弃")
                        }
                    }
                        .disabled(!item.actions.discardUnknown.enabled)
                }.font(.caption).buttonStyle(.borderless).disabled(model.busy)
            } else if confirming {
                Text(L10n.text("正在确认队首发送结果")).font(.caption)
            } else if let paused = followUp?.paused {
                Text(queuePauseLabel(paused)).font(.caption)
                Button(L10n.text("继续发送")) { model.changeQueue(.resume, source: "继续发送") }
                    .font(.caption).buttonStyle(.borderless).disabled(model.busy)
            }
            Text(L10n.text("排队（{value}）", String(queue.count))).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            ForEach(queue, id: \.id) { item in
                let locked = item.deliveryLocked
                HStack(spacing: 8) {
                    Image(systemName: "clock").foregroundStyle(.secondary).imageScale(.small)
                    Text(item.text.isEmpty ? L10n.text("附件") : item.text).lineLimit(2).font(.callout)
                    Spacer(minLength: 4)
                    if item.pendingSteer {
                        Text(L10n.text("等待工具调用结束")).font(.caption).foregroundStyle(.secondary)
                    } else if item.actions.steer.enabled {
                        Button(L10n.text("插入本轮")) { model.changeQueue(.steer(id: item.id, expectedRevision: item.actions.steer.expectedRevision), source: "插入本轮") }
                            .font(.caption).buttonStyle(.borderless).disabled(model.busy)
                    }
                    Button { model.changeQueue(.remove(id: item.id, expectedRevision: item.actions.remove.expectedRevision), source: "移除排队消息") } label: { Image(systemName: "xmark.circle.fill") }
                        .buttonStyle(.borderless).foregroundStyle(.tertiary).disabled(model.busy || !item.actions.remove.enabled).accessibilityLabel(L10n.text("移除"))
                }
                .padding(.horizontal, 10).padding(.vertical, 6)
                .background(Color(.tertiarySystemFill), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            }
        }
    }

    private func queuePauseLabel(_ pause: QueuePause) -> String {
        switch pause {
        case .turnStopped: L10n.text("上一轮已停止")
        case .turnFailed: L10n.text("上一轮失败")
        case .sendFailed: L10n.text("第一条未能发出")
        case .deliveryUnknown: L10n.text("第一条发送结果未知")
        }
    }

    private var attachments: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack {
                ForEach(model.composer.inputAttachments, id: \.id) { attachment in
                    HStack(spacing: 4) {
                        Image(systemName: UTType(filenameExtension: (attachment.name as NSString).pathExtension)?.conforms(to: .image) == true ? "photo" : "doc").imageScale(.small)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(attachment.name).lineLimit(1)
                            if let issue = attachment.deliveryIssue {
                                Text(L10n.diagnostic(issue)).foregroundStyle(.red)
                            }
                        }
                        Button { model.composer.removeInputAttachment(attachment.id) } label: { Image(systemName: "xmark.circle.fill") }
                            .buttonStyle(.plain).foregroundStyle(.secondary).accessibilityLabel(L10n.text("移除附件 {value}", attachment.name))
                    }
                    .font(.caption).padding(.horizontal, 8).padding(.vertical, 5)
                    .background(Color(.tertiarySystemFill), in: Capsule())
                }
            }
        }
    }

    private var editor: some View {
        LegacyComposerTextView(text: Binding(get: { model.composer.draft }, set: { model.composer.draft = $0 }), focused: $focused, placeholder: L10n.text("输入消息")) { modifiers in
            if modifiers.contains(.command) || modifiers.contains(.alternate) {
                if model.composer.canSteer { model.composer.steer(); return true }
                if model.composer.canSend { model.composer.send(); return true }
                return false
            }
            guard model.composer.primarySubmit != nil else { return model.composer.hasInput }
            model.composer.send(); return true
        }
        .padding(.horizontal, 4)
    }

    /// Back to the transcript's end, shown while it is scrolled away: part
    /// of the composer's glass rather than a lone floating button.
    @ViewBuilder private var latestButton: some View {
        if model.awayFromLatest {
            Button { model.scrollToLatest() } label: {
                Image(systemName: "arrow.down").font(.body.weight(.medium)).frame(width: 32, height: 32)
                    .background(Color(.tertiarySystemFill), in: Circle())
            }
            .buttonStyle(.plain).foregroundStyle(.primary)
            .accessibilityLabel(L10n.text("回到最新")).help(L10n.text("回到最新（⇧⌘↓）"))
        }
    }

    private var controls: some View {
        HStack(spacing: 10) {
            Menu {
                PhotosPicker(selection: $photos, maxSelectionCount: 6, matching: .images) { Label(L10n.text("照片"), systemImage: "photo.on.rectangle") }
                Button(L10n.text("文件中的图片"), systemImage: "folder") { importing = true }
            } label: {
                Image(systemName: "plus").font(.body.weight(.medium)).frame(width: 32, height: 32)
                    .background(Color(.tertiarySystemFill), in: Circle())
            }
            .foregroundStyle(.primary)
            .disabled(!model.composer.canEditTarget || model.busy || model.peer == "preview")
            .accessibilityLabel(L10n.text("添加附件")).help(L10n.text("添加图片附件"))
            if model.isNew {
                Button {
                    projectSearch = ""
                    choosingProject = true
                } label: {
                    Label(projectName, systemImage: "folder").lineLimit(1).composerChip()
                }
                .buttonStyle(.plain)
                .disabled(model.busy)
                .accessibilityLabel(L10n.text("项目"))
                .accessibilityValue(projectName)
            }
            targetMenu
            Spacer(minLength: 8)
            latestButton
            if model.busy && model.composer.sending == nil { ProgressView().controlSize(.small) }
            if model.isRunning {
                Button(model.stopTitle, systemImage: "stop.fill") { model.stop() }.buttonStyle(.bordered).buttonBorderShape(.capsule)
                    .disabled(!model.canStopTurn).accessibilityLabel(model.stopTitle).help(model.stopHelp)
                if model.composer.canSteer {
                    Button(L10n.text("插入本轮")) { model.composer.steer() }.buttonStyle(.bordered).buttonBorderShape(.capsule).help(L10n.text("插入正在运行的本轮（⌘Return）"))
                }
            }
            Button { model.composer.send(); focused = true } label: {
                Label(model.composer.primarySubmit == .queue ? L10n.text("排队") : L10n.text("发送"), systemImage: model.composer.primarySubmit == .queue ? "text.badge.plus" : "arrow.up")
                    .fontWeight(.semibold)
            }
            .buttonStyle(.borderedProminent).buttonBorderShape(.capsule)
            .disabled(model.composer.primarySubmit == nil)
            .help(model.composer.primarySubmit == .queue ? L10n.text("加入队列（Return）") : L10n.text("发送（Return）"))
        }
        .font(.callout)
        .padding(.horizontal, 2)
    }

    private var projectPicker: some View {
        NavigationStack {
            List {
                if projectSearch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Button {
                        controller.chooseProject(nil, for: model)
                        choosingProject = false
                    } label: {
                        choiceRow(L10n.text("无项目"), selected: model.composer.destination.project == nil && model.cwd == nil)
                    }
                }
                ForEach(controller.lists.browsers, id: \.peer) { source in
                    ForEach(matchingProjects(in: source), id: \.project) { project in
                        Button {
                            if source.peer == model.peer {
                                controller.chooseProject(project, for: model)
                                choosingProject = false
                            } else if model.composer.inputAttachments.isEmpty {
                                controller.moveNewConversation(model, to: source.peer, selecting: project)
                                choosingProject = false
                            } else {
                                projectOnAnotherDevice = (source.peer, project)
                            }
                        } label: {
                            choiceRow(project.name, detail: executionDeviceDetail(source.peer),
                                      selected: source.peer == model.peer && model.composer.destination.project == project.project)
                        }
                        .disabled(model.busy)
                    }
                }
            }
            .searchable(text: $projectSearch, prompt: L10n.text("搜索项目"))
            .confirmationDialog(L10n.text("切换执行设备"), isPresented: Binding(
                get: { projectOnAnotherDevice != nil },
                set: { if !$0 { projectOnAnotherDevice = nil } }
            ), titleVisibility: .visible) {
                if let target = projectOnAnotherDevice {
                    Button(L10n.text("选择 {value}", target.project.name)) {
                        controller.moveNewConversation(model, to: target.peer, selecting: target.project)
                        choosingProject = false
                    }
                }
            } message: {
                Text(L10n.text("正文会带到新设备，附件留在原设备。"))
            }
            .navigationTitle(L10n.text("选择项目"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L10n.text("取消")) { choosingProject = false } }
                if let browser {
                    ToolbarItem(placement: .primaryAction) {
                        NavigationLink(L10n.text("管理项目")) { ProjectManagementList(browser: browser, model: model) }
                    }
                }
            }
        }
    }

    private var agentPicker: some View {
        NavigationStack {
            List(harnesses, id: \.id) { agent in
                Button {
                    browser?.choose(agent.id, for: model)
                    choosingAgent = false
                } label: {
                    choiceRow(agent.name, detail: agent.environmentDetail + "\n" + executionDeviceDetail(model.peer),
                              selected: agent.id == model.runtimeID && model.composer.projectAvailable)
                }
                .disabled(!model.composer.canChooseAgent)
            }
            .navigationTitle(L10n.text("选择代理"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button(L10n.text("取消")) { choosingAgent = false } } }
        }
    }

    private var executionDevicePicker: some View {
        NavigationStack {
            List(controller.newConversationDevices, id: \.peer) { device in
                Button {
                    guard device.peer != model.peer else { choosingDevice = false; return }
                    if model.composer.inputAttachments.isEmpty {
                        controller.moveNewConversation(model, to: device.peer)
                        choosingDevice = false
                    } else {
                        movingToDevice = device.peer
                    }
                } label: {
                    choiceRow(controller.windowStore.directory.configuredDeviceName(device.peer),
                              detail: controller.windowStore.directory.duplicateDeviceIdentifier(device.peer).map { L10n.text("设备 ID：{value}", $0) },
                              selected: device.peer == model.peer)
                }
                .disabled(model.busy)
            }
            .confirmationDialog(L10n.text("切换执行设备"), isPresented: Binding(
                get: { movingToDevice != nil },
                set: { if !$0 { movingToDevice = nil } }
            ), titleVisibility: .visible) {
                if let peer = movingToDevice {
                    Button(L10n.text("切换到 {value}", controller.windowStore.directory.configuredDeviceName(peer))) {
                        controller.moveNewConversation(model, to: peer)
                        choosingDevice = false
                    }
                }
            } message: {
                Text(L10n.text("正文会带到新设备，附件留在原设备。"))
            }
            .navigationTitle(L10n.text("执行设备"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button(L10n.text("取消")) { choosingDevice = false } } }
        }
    }

    private func executionDeviceDetail(_ peer: String) -> String {
        let device = L10n.text("执行设备：{value}", controller.windowStore.directory.configuredDeviceName(peer))
        guard let identifier = controller.windowStore.directory.duplicateDeviceIdentifier(peer) else { return device }
        return L10n.text("{0}\n设备 ID：{1}", device, identifier)
    }

    private func choiceRow(_ name: String, detail: String? = nil, selected: Bool) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 3) {
                Text(name)
                if let detail { Text(detail).font(.caption).foregroundStyle(.secondary) }
            }
            Spacer()
            if selected { Image(systemName: "checkmark").foregroundStyle(.tint).accessibilityHidden(true) }
        }
        .foregroundStyle(.primary)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var targetMenu: some View {
        Menu {
            if model.isNew {
                Button(executionDeviceDetail(model.peer), systemImage: "desktopcomputer") { choosingDevice = true }
                    .disabled(controller.newConversationDevices.isEmpty)
            } else {
                Text(executionDeviceDetail(model.peer))
            }
            if let harness, model.composer.projectAvailable { Text(harness.environmentDetail) }
            Button(L10n.text("选择代理…"), systemImage: "person.crop.circle") { choosingAgent = true }
                .disabled(!model.composer.canChooseAgent || harnesses.isEmpty)
            Picker(L10n.text("模型"), selection: Binding(get: { model.composer.shownModel }, set: { model.composer.chooseModel($0) })) {
                if model.composer.shownModel == nil { Text(L10n.text("代理默认")).tag(nil as ModelSelection?) }
                ForEach(model.composer.modelEntries, id: \.selection) { Text($0.name).tag(Optional($0.selection)) }
            }.pickerStyle(.menu).disabled(!model.composer.projectAvailable || model.composer.modelEntries.isEmpty)
            if model.composer.projectAvailable, !model.composer.effortOptions.isEmpty {
                Menu(L10n.text("推理强度")) {
                    ForEach(model.composer.effortOptions, id: \.self) { effort in
                        Button {
                            model.composer.chooseEffort(effort)
                        } label: {
                            if model.composer.effectiveEffort == effort {
                                Label(effort, systemImage: "checkmark")
                            } else {
                                Text(effort)
                            }
                        }
                        .accessibilityAddTraits(model.composer.effectiveEffort == effort ? .isSelected : [])
                    }
                }
            }
            if model.composer.projectAvailable, !model.composer.permissionOptions.isEmpty {
                Picker(L10n.text("权限模式"), selection: Binding(get: { model.composer.shownPermission }, set: model.composer.choosePermission)) {
                    if model.composer.shownPermission == nil { Text(L10n.text("代理默认")).tag(nil as String?) }
                    ForEach(model.composer.permissionOptions, id: \.id) { Text(L10n.text($0.label)).tag(Optional($0.id)) }
                }.pickerStyle(.menu)
            }
            if !model.isNew, let cwd = model.cwd {
                Button(L10n.text("拷贝工作目录"), systemImage: "doc.on.doc") { UIPasteboard.general.string = cwd }
            }
            Divider()
            Button(L10n.text("重新读取模型"), systemImage: "arrow.clockwise") { Task { await model.composer.loadModels() } }
        } label: {
            HStack(spacing: 4) {
                if model.composer.catalog.loading { ProgressView().controlSize(.mini) }
                Text(executionSummary)
                    .lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").imageScale(.small).foregroundStyle(.secondary)
            }
            .composerChip()
        }
        .disabled(model.busy || !model.composer.canEditTarget)
        .accessibilityLabel(L10n.text("执行设置"))
        .accessibilityValue([controller.windowStore.directory.configuredDeviceName(model.peer), runtimeName, modelName, model.composer.effectiveEffort].compactMap { $0 }.joined(separator: L10n.text("，")))
    }

    private func attach(_ item: PhotosPickerItem) async {
        guard let data = try? await item.loadTransferable(type: Data.self) else { return }
        let type = item.supportedContentTypes.first { $0.conforms(to: .image) }
        let ext = type?.preferredFilenameExtension ?? "jpg"
        model.composer.addAttachment(name: "image-\(Int(Date().timeIntervalSince1970)).\(ext)", data: data)
    }
}

private struct ProjectManagementView: View {
    let browser: ConversationBrowserModel
    let model: ConversationModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ProjectManagementList(browser: browser, model: model)
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button(L10n.text("关闭")) { dismiss() } } }
        }
    }
}

private struct ProjectManagementList: View {
    @ObservedObject var browser: ConversationBrowserModel
    @ObservedObject var model: ConversationModel

    var body: some View {
        List {
            Section(L10n.text("单次工作目录")) {
                if browser.runtimes.first(where: { $0.id == model.runtimeID })?.typeId == .cohub {
                    Text(L10n.text("此代理使用默认工作区或所选项目。")).foregroundStyle(.secondary)
                } else {
                    NavigationLink(L10n.text("使用指定目录")) { OneTimeDirectoryEditor(model: model) }
                }
            }
        }
        .navigationTitle(L10n.text("管理项目"))
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct OneTimeDirectoryEditor: View {
    @ObservedObject var model: ConversationModel
    @Environment(\.dismiss) private var dismiss
    @State private var directory = ""

    var body: some View {
        Form {
            TextField(L10n.text("目标运行环境上的绝对路径"), text: $directory)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
        }
        .navigationTitle(L10n.text("使用指定目录"))
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button(L10n.text("使用目录")) {
                    model.composer.chooseProject(directory.trimmingCharacters(in: .whitespaces))
                    dismiss()
                }
                .disabled(model.busy || directory.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
    }
}

private extension View {
    func composerChip() -> some View {
        foregroundStyle(.primary)
            .padding(.horizontal, 12).frame(height: 32)
            .background(Color(.tertiarySystemFill), in: Capsule())
            .contentShape(Capsule()).hoverEffectDisabled()
    }
}

struct LegacyComposerTextView: UIViewRepresentable {
    @Binding var text: String
    @Binding var focused: Bool
    var placeholder: String
    var submit: (UIKeyModifierFlags) -> Bool
    @State private var height: CGFloat = 36

    func makeUIView(context: Context) -> ComposerTextView {
        let view = ComposerTextView()
        view.delegate = context.coordinator
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.backgroundColor = .clear
        view.textContainerInset = UIEdgeInsets(top: 8, left: 2, bottom: 8, right: 2)
        view.autocorrectionType = .no
        view.autocapitalizationType = .none
        view.smartQuotesType = .no
        view.smartDashesType = .no
        view.isScrollEnabled = false
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        view.accessibilityLabel = placeholder
        view.placeholder.text = placeholder
        return view
    }

    func updateUIView(_ view: ComposerTextView, context: Context) {
        context.coordinator.parent = self
        view.submit = submit
        if view.text != text && view.markedTextRange == nil { view.text = text; view.updatePlaceholder() }
        DispatchQueue.main.async {
            if focused && !view.isFirstResponder && view.window != nil { _ = view.becomeFirstResponder() }
            context.coordinator.measure(view)
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: ComposerTextView, context: Context) -> CGSize? {
        let width = proposal.width ?? 400
        let fitting = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let line = uiView.font?.lineHeight ?? 20
        let maximum = line * 8 + 16
        uiView.isScrollEnabled = fitting > maximum
        return CGSize(width: width, height: min(max(fitting, line + 16), maximum))
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: LegacyComposerTextView
        init(_ parent: LegacyComposerTextView) { self.parent = parent }
        func textViewDidChange(_ view: UITextView) {
            (view as? ComposerTextView)?.updatePlaceholder()
            if parent.text != view.text { parent.text = view.text }
            view.invalidateIntrinsicContentSize()
        }
        func textViewDidBeginEditing(_ view: UITextView) { if !parent.focused { parent.focused = true } }
        func textViewDidEndEditing(_ view: UITextView) { if parent.focused { parent.focused = false } }
        func measure(_ view: UITextView) { view.invalidateIntrinsicContentSize() }
    }
}
#endif
