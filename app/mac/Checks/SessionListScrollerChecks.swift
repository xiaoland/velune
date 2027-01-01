#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

/// The scroller comes and goes as conversations are read, archived or folded away.
/// Rows must keep their width through all of it, whichever scroller style the system asks for.
@MainActor func checkListScrollerStability() {
    let device = DeviceStore.preview()
    func seed(_ count: Int) {
        seedList(device, (0..<count).map { listCheckRow(String(format: "row-%02d", $0), group: longProject) },
                 groups: [longProject], grouping: .project)
    }
    seed(60)
    let model = ConversationWindowModel(application: device, kind: .workspace)
    let list = SessionListViewController(window: model)
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 280, height: 420), styleMask: .titled, backing: .buffered, defer: true)
    window.isReleasedWhenClosed = false
    window.contentViewController = list
    window.setContentSize(NSSize(width: 280, height: 420))
    list.scrollView.scrollerStyle = .legacy
    var widths: [CGFloat] = []
    for count in [60, 3, 60] {
        seed(count)
        model.aggregated.rebuildSections()
        list.refresh()
        window.layoutIfNeeded()
        runListLoop(0.1)
        let overflows = list.tableView.rect(ofRow: list.tableView.numberOfRows - 1).maxY > list.scrollView.contentSize.height
        NativeCheck.require(overflows == (count == 60), "夹具须依次覆盖需要和不需要滚动的列表")
        widths.append(list.tableView.rect(ofRow: 0).width)
    }
    NativeCheck.require(Set(widths).count == 1 && list.scrollView.contentSize.width == list.scrollView.frame.width,
                        "滚动条出现或消失时，会话行的宽度不得变化：\(widths)")
    window.close()
    listCheckNote("PASS list rows keep width \(widths[0]) while the scroller comes and goes")
}
#endif
