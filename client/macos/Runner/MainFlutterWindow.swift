import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSToolbarDelegate {
  private var channel: FlutterMethodChannel!
  private var labels: [String: String] = [:]
  private var lensIDs: [String] = []
  private let lens = NSSegmentedControl()
  private let back = NSToolbarItem(itemIdentifier: .init("back"))
  private let inspector = NSToolbarItem(itemIdentifier: .init("inspector"))

  override func awakeFromNib() {
    let controller = FlutterViewController()
    let initialFrame = frame
    contentViewController = controller
    setFrame(initialFrame, display: true)
    RegisterGeneratedPlugins(registry: controller)
    super.awakeFromNib()
    channel = FlutterMethodChannel(name: "synap/window", binaryMessenger: controller.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self = self else { result(false); return }
      switch call.method {
      case "attach":
        self.installToolbar()
        result(true)
      case "update":
        if let data = call.arguments as? [String: Any] { self.updateWorkspace(data) }
        result(nil)
      default: result(FlutterMethodNotImplemented)
      }
    }
  }

  private func installToolbar() {
    guard toolbar == nil else { return }
    title = "Synap"
    let bar = NSToolbar(identifier: "SynapWorkspace")
    bar.displayMode = .iconOnly
    bar.delegate = self
    toolbar = bar
    if #available(macOS 11.0, *) { toolbarStyle = .unified }
    let menu = NSMenu(title: "工作区")
    let root = NSMenuItem(title: menu.title, action: nil, keyEquivalent: "")
    root.submenu = menu
    NSApp.mainMenu?.insertItem(root, at: 1)
    for (command, title, shortcut) in [("capture","新建记录","n"),("search","查找…","k"),("sidebar","显示或隐藏侧栏",""),("inspector","上下文与检查","")] {
      let item = menu.addItem(withTitle: title, action: #selector(runCommand(_:)), keyEquivalent: shortcut)
      item.target = self
      item.representedObject = command
    }
    if let preferences = NSApp.mainMenu?.items.first?.submenu?.items.first(where: { $0.keyEquivalent == "," }) {
      preferences.target = self
      preferences.action = #selector(runCommand(_:))
      preferences.representedObject = "settings"
    }
  }

  func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
    [.init("sidebar"), .init("back"), .flexibleSpace, .init("lens"), .init("inspector"), .init("search")]
  }
  func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
    toolbarDefaultItemIdentifiers(toolbar)
  }
  func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier, willBeInsertedIntoToolbar flag: Bool) -> NSToolbarItem? {
    let name = id.rawValue
    let item = name == "back" ? back : name == "inspector" ? inspector : NSToolbarItem(itemIdentifier: id)
    if name == "lens" {
      item.label = "视角"
      lens.target = self
      lens.action = #selector(chooseLens(_:))
      item.view = lens
      return item
    }
    let details = ["sidebar":("侧栏","sidebar.left"), "back":("返回","chevron.left"), "search":("查找","magnifyingglass"), "inspector":("上下文与检查","sidebar.right")]
    guard let (label,symbol) = details[name] else { return nil }
    item.label = label
    item.toolTip = label
    item.autovalidates = false
    item.target = self
    item.action = #selector(runCommand(_:))
    if #available(macOS 11.0, *) { item.image = NSImage(systemSymbolName:symbol,accessibilityDescription:label) }
    else { item.view = NSButton(title:label,target:self,action:#selector(runCommand(_:))); item.view?.identifier = .init(id.rawValue) }
    return item
  }

  private func updateWorkspace(_ data: [String:Any]) {
    title = data["title"] as? String ?? "Synap"
    back.isEnabled = data["back"] as? Bool ?? false
    inspector.isEnabled = data["inspection"] as? Bool ?? false
    labels = data["lenses"] as? [String:String] ?? [:]
    lensIDs = data["lensOrder"] as? [String] ?? labels.keys.sorted()
    lens.segmentCount = lensIDs.count
    for (index,id) in lensIDs.enumerated() {
      lens.setLabel(labels[id] ?? id, forSegment:index)
      lens.setSelected(id == (data["lens"] as? String), forSegment:index)
    }
    lens.isHidden = lensIDs.isEmpty
  }
  @objc private func chooseLens(_ sender: NSSegmentedControl) {
    guard lensIDs.indices.contains(sender.selectedSegment) else { return }
    channel.invokeMethod("lens", arguments:lensIDs[sender.selectedSegment])
  }
  @objc private func runCommand(_ sender: AnyObject) {
    let command = (sender as? NSMenuItem)?.representedObject as? String ??
      (sender as? NSToolbarItem)?.itemIdentifier.rawValue ?? (sender as? NSView)?.identifier?.rawValue
    if let command = command { channel.invokeMethod(command,arguments:nil) }
  }
}
