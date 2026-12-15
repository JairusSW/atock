import AppKit
import SwiftUI

@MainActor
final class LogWindowManager {
    static let shared = LogWindowManager()
    private var windows: [String: NSWindow] = [:]

    func open(store: DaemonStore, host: String, task: AtockTask) {
        let key = "\(host)#\(task.id)"
        if let existing = windows[key], existing.isVisible {
            existing.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }

        let view = TaskLogView(store: store, host: host, task: task)
        let hosting = NSHostingController(rootView: view)
        let win = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 660, height: 420),
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered,
            defer: false
        )
        win.title = "#\(task.id) \(task.displayTitle) — \(host)"
        win.contentViewController = hosting
        win.isReleasedWhenClosed = false
        win.center()
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        windows[key] = win
    }
}

@MainActor
@Observable
final class TaskLogModel {
    var text: String = "Loading output..."
    var lastUpdated: String = ""
    private var pollTask: Task<Void, Never>?

    func start(store: DaemonStore, host: String, taskId: UInt64) {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                let output = await store.fetchLogs(host: host, taskId: taskId, tail: 300)
                guard let self, !Task.isCancelled else { return }
                self.text = output.isEmpty ? "(no output yet)" : output
                let fmt = DateFormatter()
                fmt.dateFormat = "HH:mm:ss"
                self.lastUpdated = fmt.string(from: Date())
                try? await Task.sleep(for: .milliseconds(1500))
            }
        }
    }

    func stop() {
        pollTask?.cancel()
        pollTask = nil
    }
}

struct TaskLogView: View {
    let store: DaemonStore
    let host: String
    let task: AtockTask
    private let model = TaskLogModel()

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                AgentIconView(agent: task.agent)
                VStack(alignment: .leading, spacing: 1) {
                    Text(task.displayTitle)
                        .font(.system(size: 12.5, weight: .semibold))
                        .lineLimit(1)
                    Text("$ \(task.fullCommand)")
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                Spacer()
                if !model.lastUpdated.isEmpty {
                    Text("read-only · \(model.lastUpdated)")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(.tertiary)
                }
                Button("Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(model.text, forType: .string)
                }
                .controlSize(.small)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(Color(nsColor: .windowBackgroundColor))

            Divider()

            ScrollView([.vertical, .horizontal]) {
                Text(model.text)
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(Color(red: 0.90, green: 0.93, blue: 0.95))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(12)
            }
            .background(Color(red: 0.05, green: 0.07, blue: 0.09))
        }
        .frame(minWidth: 520, minHeight: 300)
        .onAppear {
            model.start(store: store, host: host, taskId: task.id)
        }
        .onDisappear {
            model.stop()
        }
    }
}
