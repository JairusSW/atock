import AppKit
import SwiftUI

@main
struct AtockBarMain {
    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = AppDelegate()
        app.delegate = delegate
        app.run()
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSPopoverDelegate {
    private var statusItem: NSStatusItem!
    private var popover: NSPopover!
    private let store = DaemonStore()
    private var pinnedOpen = false
    private var closeTask: Task<Void, Never>?
    private var trackingView: HoverStatusView?

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)

        popover = NSPopover()
        popover.behavior = .transient
        popover.animates = true
        popover.delegate = self
        popover.contentViewController = NSHostingController(rootView: PopoverView(store: store))

        if let button = statusItem.button {
            button.target = self
            button.action = #selector(togglePinned)
            button.imagePosition = .imageLeading

            let hover = HoverStatusView(frame: button.bounds)
            hover.autoresizingMask = [.width, .height]
            hover.onEnter = { [weak self] in
                Task { @MainActor in self?.handleHoverEnter() }
            }
            hover.onExit = { [weak self] in
                Task { @MainActor in self?.handleHoverExit() }
            }
            button.addSubview(hover)
            trackingView = hover
        }

        store.onStatusChange = { [weak self] in
            self?.updateStatusBarTitle()
        }
        updateStatusBarTitle()
        store.start()
    }

    private func updateStatusBarTitle() {
        guard let button = statusItem.button else { return }

        let (bars, label): (Int, String?) = {
            guard store.connected, let local = store.localSnapshot else {
                return (0, "off")
            }
            let totalTasks = local.running.count + local.queued.count
            if local.pause.paused {
                return (totalTasks, "paused")
            }
            if local.hasStall {
                return (totalTasks, "stall")
            }
            let wait = local.headlineWaitSecs
            if wait == 0 && totalTasks == 0 {
                return (0, nil)
            }
            let eta = formatCompactEta(wait)
            let suffix = totalTasks > 0 ? " (\(totalTasks))" : ""
            return (totalTasks, "\(eta)\(suffix)")
        }()

        button.image = LogoAssets.menubarIcon(filled: bars)
        if let label {
            button.imagePosition = .imageLeading
            button.attributedTitle = NSAttributedString(
                string: " \(label)",
                attributes: [
                    .font: NSFont.monospacedDigitSystemFont(ofSize: 11.5, weight: .medium),
                ]
            )
        } else {
            button.imagePosition = .imageOnly
            button.attributedTitle = NSAttributedString(string: "")
        }
    }

    @objc private func togglePinned() {
        closeTask?.cancel()
        if popover.isShown && pinnedOpen {
            pinnedOpen = false
            popover.performClose(nil)
        } else {
            pinnedOpen = true
            showPopover()
        }
    }

    private func handleHoverEnter() {
        closeTask?.cancel()
        if !popover.isShown {
            showPopover()
        }
    }

    private func handleHoverExit() {
        if pinnedOpen { return }
        scheduleHoverCloseCheck()
    }

    private func showPopover() {
        guard let button = statusItem.button else { return }
        if !popover.isShown {
            popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        }
    }

    private func scheduleHoverCloseCheck() {
        closeTask?.cancel()
        closeTask = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(350))
                guard let self else { return }
                if self.pinnedOpen || !self.popover.isShown {
                    return
                }
                let mouse = NSEvent.mouseLocation
                var inside = false
                if let btnWin = self.statusItem.button?.window {
                    if btnWin.frame.insetBy(dx: -8, dy: -8).contains(mouse) {
                        inside = true
                    }
                }
                if let popWin = self.popover.contentViewController?.view.window {
                    if popWin.frame.insetBy(dx: -10, dy: -10).contains(mouse) {
                        inside = true
                    }
                }
                if !inside {
                    self.popover.performClose(nil)
                    return
                }
            }
        }
    }

    func popoverDidClose(_ notification: Notification) {
        pinnedOpen = false
        closeTask?.cancel()
        store.expandedTaskId = nil
        store.hoveredTaskId = nil
    }
}

final class HoverStatusView: NSView {
    var onEnter: (() -> Void)?
    var onExit: (() -> Void)?
    private var area: NSTrackingArea?

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = area {
            removeTrackingArea(existing)
        }
        let next = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(next)
        area = next
    }

    override func mouseEntered(with event: NSEvent) {
        onEnter?()
    }

    override func mouseExited(with event: NSEvent) {
        onExit?()
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}
