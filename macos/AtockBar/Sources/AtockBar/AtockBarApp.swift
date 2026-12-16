import AppKit
import SwiftUI

@main
struct AtockBarMain {
    static func main() {
        let args = CommandLine.arguments
        if let idx = args.firstIndex(of: "--render-preview"), idx + 1 < args.count {
            let outDir = args[idx + 1]
            let app = NSApplication.shared
            app.setActivationPolicy(.prohibited)
            MainActor.assumeIsolated {
                renderPreviewScreenshots(to: outDir)
            }
            return
        }
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = AppDelegate()
        app.delegate = delegate
        app.run()
    }
}

@MainActor
private func renderPreviewScreenshots(to outDir: String) {
    let sampleCluster = ClusterSnapshot(
        localHost: "mac",
        generatedAt: "2026-12-15T07:00:00Z",
        hosts: [
            HostSnapshot(
                host: "mac",
                label: nil,
                tags: ["macos", "arm64"],
                online: true,
                transport: "local",
                updatedAt: "2026-12-15T07:00:00Z",
                bootId: "mac-boot",
                pause: PauseState(paused: false, drainCutoffId: nil, reason: nil, since: nil),
                vitals: HostVitals(cpuPct: 42, memUsedMb: 18600, memTotalMb: 65536, loadAvg1m: 4.2, telemetryPaused: false),
                running: [
                    AtockTask(
                        id: 42,
                        host: "mac",
                        command: ["cargo", "build", "--release"],
                        cwd: "/Users/work/Code/Tools/atock",
                        category: "build",
                        priority: 50,
                        description: "atock: release build",
                        agent: "antigravity",
                        state: "running",
                        estDurationSecs: 180,
                        exitCode: nil,
                        statusNote: nil,
                        cpuPct: 185,
                        rssMb: 420,
                        stall: nil,
                        startedAt: "2026-12-15T06:58:50Z",
                        endedAt: nil
                    ),
                    AtockTask(
                        id: 43,
                        host: "mac",
                        command: ["go", "test", "./..."],
                        cwd: "/Users/work/Code/Wago/wago",
                        category: "test",
                        priority: 50,
                        description: "wago: arm64 codegen test suite",
                        agent: "codex",
                        state: "running",
                        estDurationSecs: 120,
                        exitCode: nil,
                        statusNote: nil,
                        cpuPct: 112,
                        rssMb: 210,
                        stall: nil,
                        startedAt: "2026-12-15T06:59:15Z",
                        endedAt: nil
                    ),
                ],
                runningEstimates: [
                    "42": RunningEstimate(taskId: 42, elapsedSecs: 70, remainingSecs: 110, overrunSecs: 0),
                    "43": RunningEstimate(taskId: 43, elapsedSecs: 45, remainingSecs: 75, overrunSecs: 0),
                ],
                queued: [
                    AtockTask(
                        id: 44,
                        host: "mac",
                        command: ["node", "probe.mjs", "plan.json"],
                        cwd: "/Users/work/Code/Wago/wago",
                        category: "bench",
                        priority: 70,
                        description: "wago: arm64 paired execution",
                        agent: "claude-code",
                        state: "queued",
                        estDurationSecs: 240,
                        exitCode: nil,
                        statusNote: nil,
                        cpuPct: nil,
                        rssMb: nil,
                        stall: nil,
                        startedAt: nil,
                        endedAt: nil
                    ),
                    AtockTask(
                        id: 45,
                        host: "mac",
                        command: ["./scripts/bench-simd.sh"],
                        cwd: "/Users/work/Code/AssemblyScript/as-simd",
                        category: "bench",
                        priority: 50,
                        description: "as-simd: SWAR bulk map comparison",
                        agent: "gemini",
                        state: "queued",
                        estDurationSecs: 180,
                        exitCode: nil,
                        statusNote: nil,
                        cpuPct: nil,
                        rssMb: nil,
                        stall: nil,
                        startedAt: nil,
                        endedAt: nil
                    ),
                    AtockTask(
                        id: 46,
                        host: "mac",
                        command: ["bun", "test"],
                        cwd: "/Users/work/Code/Web/wasm.fyi",
                        category: "test",
                        priority: 50,
                        description: "wasm.fyi: snapshot validation",
                        agent: "opencode",
                        state: "queued",
                        estDurationSecs: 60,
                        exitCode: nil,
                        statusNote: nil,
                        cpuPct: nil,
                        rssMb: nil,
                        stall: nil,
                        startedAt: nil,
                        endedAt: nil
                    ),
                ],
                queuedEstimates: [
                    "44": QueuedEstimate(taskId: 44, position: 1, effectivePriority: 70, waitSecs: 110, backfilled: false, blockedBy: "draining #42, #43"),
                    "45": QueuedEstimate(taskId: 45, position: 2, effectivePriority: 50, waitSecs: 350, backfilled: false, blockedBy: "draining #42, #43"),
                    "46": QueuedEstimate(taskId: 46, position: 3, effectivePriority: 50, waitSecs: 530, backfilled: false, blockedBy: nil),
                ],
                recent: [],
                nextSlotEta: ["bench": 530],
                headlineWaitSecs: 530,
                cooldownRemainingSecs: 0,
                recoveredOnBoot: 0
            ),
            HostSnapshot(
                host: "remote",
                label: "remote (5950X)",
                tags: ["linux", "x86_64"],
                online: true,
                transport: "direct",
                updatedAt: "2026-12-15T07:00:00Z",
                bootId: "remote-boot",
                pause: PauseState(paused: false, drainCutoffId: nil, reason: nil, since: nil),
                vitals: HostVitals(cpuPct: 14, memUsedMb: 7100, memTotalMb: 24576, loadAvg1m: 2.1, telemetryPaused: false),
                running: [],
                runningEstimates: [:],
                queued: [],
                queuedEstimates: [:],
                recent: [],
                nextSlotEta: ["bench": 0],
                headlineWaitSecs: 0,
                cooldownRemainingSecs: 0,
                recoveredOnBoot: 0
            ),
            HostSnapshot(
                host: "hub",
                label: "hub (PC)",
                tags: ["linux"],
                online: false,
                transport: nil,
                updatedAt: "2026-12-15T03:00:00Z",
                bootId: "",
                pause: PauseState(paused: false, drainCutoffId: nil, reason: nil, since: nil),
                vitals: nil,
                running: [],
                runningEstimates: [:],
                queued: [],
                queuedEstimates: [:],
                recent: [],
                nextSlotEta: [:],
                headlineWaitSecs: 0,
                cooldownRemainingSecs: 0,
                recoveredOnBoot: 0
            ),
        ]
    )

    try? FileManager.default.createDirectory(atPath: outDir, withIntermediateDirectories: true)

    for (name, scheme, bg) in [
        ("atockbar-dark.png", ColorScheme.dark, Color(red: 0.11, green: 0.11, blue: 0.12)),
        ("atockbar-light.png", ColorScheme.light, Color(red: 0.96, green: 0.96, blue: 0.97)),
    ] {
        let store = DaemonStore()
        store.connected = true
        store.cluster = sampleCluster
        store.selectedHost = "mac"
        store.localQueueOrder = sampleCluster.hosts[0].queued
        store.expandedTaskId = 44

        let view = PopoverView(store: store, scrollable: false)
            .background(bg)
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .overlay(
                RoundedRectangle(cornerRadius: 12)
                    .stroke(scheme == .dark ? Color.white.opacity(0.12) : Color.black.opacity(0.10), lineWidth: 1)
            )
            .padding(16)
            .environment(\.colorScheme, scheme)

        let renderer = ImageRenderer(content: view)
        renderer.scale = 2.0
        if let cgImage = renderer.cgImage {
            let rep = NSBitmapImageRep(cgImage: cgImage)
            if let png = rep.representation(using: .png, properties: [:]) {
                try? png.write(to: URL(fileURLWithPath: "\(outDir)/\(name)"))
            }
        }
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
        store.draggingId = nil
        store.dropSplitTargetId = nil
        store.contextMenu = nil
        store.showOpenWithSubmenu = false
        store.hoveredMenuItem = nil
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
