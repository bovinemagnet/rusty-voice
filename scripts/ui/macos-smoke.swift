// Native macOS AX smoke. No controller calls or headless UI injection.
// Compile: swiftc scripts/ui/macos-smoke.swift -o /tmp/rusty-voice-macos-smoke
// Run: /tmp/rusty-voice-macos-smoke /absolute/path/to/rusty-voice
import Foundation
import ApplicationServices
import AppKit

struct Failure: Error, CustomStringConvertible { let description: String }
func value(_ node: AXUIElement, _ key: CFString) -> CFTypeRef? {
    var result: CFTypeRef?
    guard AXUIElementCopyAttributeValue(node, key, &result) == .success else { return nil }
    return result
}
func title(_ node: AXUIElement) -> String {
    return (value(node, kAXTitleAttribute as CFString) as? String)
        ?? (value(node, kAXDescriptionAttribute as CFString) as? String) ?? ""
}
func tree(_ root: AXUIElement) -> [AXUIElement] {
    var nodes: [AXUIElement] = []; var pending = [root]
    while let n = pending.popLast(), nodes.count < 10000 {
        nodes.append(n)
        if let children = value(n, kAXChildrenAttribute as CFString) as? [AXUIElement] { pending += children }
    }
    return nodes
}
func find(_ app: AXUIElement, _ name: String) throws -> AXUIElement {
    let deadline = Date().addingTimeInterval(15)
    while Date() < deadline {
        let matches = tree(app).filter { title($0) == name }
        if matches.count == 1 { return matches[0] }
        if matches.count > 1 { throw Failure(description: "Ambiguous native control: \(name)") }
        Thread.sleep(forTimeInterval: 0.05)
    }
    throw Failure(description: "Missing native control: \(name). Tree: \(tree(app).map(title))")
}
func press(_ app: AXUIElement, _ name: String) throws {
    let n = try find(app, name)
    if let enabled = value(n, kAXEnabledAttribute as CFString) as? Bool, !enabled {
        throw Failure(description: "Disabled native control: \(name)")
    }
    guard AXUIElementPerformAction(n, kAXPressAction as CFString) == .success else {
        throw Failure(description: "AXPress failed: \(name)")
    }
    print("ACTION \(name)")
}
func run() throws {
    guard CommandLine.arguments.count == 2 else { throw Failure(description: "Usage: macos-smoke <ui-test-feature executable>") }
    guard AXIsProcessTrusted() else { throw Failure(description: "BLOCKED: macOS Accessibility permission is required for this automation executable. No UI test ran.") }
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("rusty-voice-native-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    try Data().write(to: dir.appendingPathComponent(".rusty-voice-ui-test"))
    defer { try? FileManager.default.removeItem(at: dir) }
    for pass in 0..<2 {
        let p = Process(); p.executableURL = URL(fileURLWithPath: CommandLine.arguments[1])
        p.arguments = ["--ui-test-data-dir", dir.path]
        try p.run()
        defer { if p.isRunning { p.terminate(); p.waitUntilExit() } }
        let app = AXUIElementCreateApplication(p.processIdentifier)
        _ = try find(app, "Library")
        NSRunningApplication(processIdentifier: p.processIdentifier)?.activate(options: [])
        if pass == 0 {
            try press(app, "Profile & Range")
            try press(app, "Save Comfortable Range")
            try press(app, "Reduced Motion")
            try press(app, "Library")
        } else {
            let toggle = try find(app, "Reduced Motion")
            let checked = value(toggle, kAXValueAttribute as CFString) as? NSNumber
            guard checked?.intValue == 1 else { throw Failure(description: "Preference did not survive native process restart") }
        }
        // Closing through native window controls exercises normal application shutdown.
        let windows = value(app, kAXWindowsAttribute as CFString) as? [AXUIElement] ?? []
        guard let window = windows.first,
              let close = value(window, kAXCloseButtonAttribute as CFString) else {
            throw Failure(description: "Native close button unavailable")
        }
        let closeButton = unsafeBitCast(close, to: AXUIElement.self)
        guard AXUIElementPerformAction(closeButton, kAXPressAction as CFString) == .success else { throw Failure(description: "Native close failed") }
        let deadline = Date().addingTimeInterval(10)
        while p.isRunning && Date() < deadline { Thread.sleep(forTimeInterval: 0.05) }
        guard !p.isRunning, p.terminationStatus == 0 else { throw Failure(description: "Native app failed to close cleanly") }
    }
    print("PASS: native macOS navigation, save, preference toggle, close and restart (simulated audio)")
}
do { try run() } catch { fputs("\(error)\n", stderr); exit(1) }
