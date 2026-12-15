import SwiftUI
import UniformTypeIdentifiers

struct PopoverView: View {
    @Bindable var store: DaemonStore

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            hostStrip
            Divider().opacity(0.4)

            if !store.connected {
                emptyState(title: "atockd offline", subtitle: "Start atockd to view queue")
            } else if let host = store.activeHostSnapshot {
                if !host.online {
                    emptyState(title: "\(host.displayName) offline", subtitle: "Waiting for connection")
                } else {
                    queueBody(host)
                }
                Divider().opacity(0.4)
                minimalFooter(host)
            }
        }
        .frame(width: 330)
        .background(.regularMaterial)
        .contentShape(Rectangle())
        .onTapGesture {
            if store.expandedTaskId != nil {
                withAnimation(.easeInOut(duration: 0.12)) {
                    store.expandedTaskId = nil
                }
            }
        }
    }

    // MARK: - Minimal Host Switcher

    private var hostStrip: some View {
        HStack(spacing: 4) {
            if let hosts = store.cluster?.hosts {
                ForEach(hosts) { h in
                    hostPill(h)
                }
            }
            Spacer()
            if let host = store.activeHostSnapshot, host.host == store.cluster?.localHost {
                Button {
                    store.togglePauseLocal()
                } label: {
                    Image(systemName: host.pause.paused ? "play.fill" : "pause.fill")
                        .font(.system(size: 10.5))
                        .foregroundStyle(host.pause.paused ? .yellow : .secondary)
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(host.pause.paused ? "Resume queue" : "Pause queue")
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
    }

    private func hostPill(_ h: HostSnapshot) -> some View {
        let selected = store.activeHostSnapshot?.host == h.host
        let dot: Color = {
            if !h.online { return .secondary.opacity(0.35) }
            if h.pause.paused { return .yellow }
            if h.hasStall { return .red }
            if !h.running.isEmpty { return .primary }
            return .green
        }()
        let eta = !h.online ? "off" : (h.pause.paused ? "paused" : formatCompactEta(h.headlineWaitSecs))

        return Button {
            store.selectedHost = h.host
            store.draggingId = nil
            store.expandedTaskId = nil
            store.localQueueOrder = store.activeHostSnapshot?.queued ?? []
        } label: {
            HStack(spacing: 5) {
                Circle()
                    .fill(dot)
                    .frame(width: 6, height: 6)
                Text(h.host)
                    .font(.system(size: 11.5, weight: selected ? .semibold : .regular))
                Text(eta)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 4)
            .background(selected ? Color.primary.opacity(0.08) : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
    }

    // MARK: - Song Queue Body (Now Playing + Up Next)

    private func queueBody(_ host: HostSnapshot) -> some View {
        let isLocal = (host.host == store.cluster?.localHost)
        let queueItems = store.draggingId != nil ? store.localQueueOrder : host.queued

        return ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if host.running.isEmpty && queueItems.isEmpty {
                    idleQueueView(host)
                } else {
                    if !host.running.isEmpty {
                        nowPlayingSection(host, isLocal: isLocal)
                    }
                    if !queueItems.isEmpty {
                        upNextSection(host, items: queueItems, isLocal: isLocal)
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
        }
        .frame(maxHeight: 380)
    }

    private func idleQueueView(_ host: HostSnapshot) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(host.pause.paused ? "Queue paused" : "Idle")
                .font(.system(size: 12.5, weight: .medium))
            Text(host.pause.paused ? (host.pause.reason ?? "Paused") : "Ready for tasks")
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, 6)
    }

    // MARK: - Running

    private func nowPlayingSection(_ host: HostSnapshot, isLocal: Bool) -> some View {
        return VStack(alignment: .leading, spacing: 6) {
            Text("RUNNING")
                .font(.system(size: 9.5, weight: .semibold))
                .tracking(0.6)
                .foregroundStyle(.secondary)

            ForEach(host.running) { task in
                let est = host.runningEstimates[String(task.id)]
                let progress = progressFraction(est: est)

                VStack(alignment: .leading, spacing: 6) {
                    HStack(alignment: .center, spacing: 8) {
                        AgentIconView(agent: task.agent)

                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 5) {
                                Text(task.displayTitle)
                                    .font(.system(size: 12.5, weight: .semibold))
                                    .lineLimit(1)
                                Spacer(minLength: 4)
                                if let e = est {
                                    Text(e.overrunSecs > 0
                                         ? "+\(formatDuration(e.overrunSecs))"
                                         : formatDuration(e.remainingSecs))
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(e.overrunSecs > 0 ? .orange : .secondary)
                                }
                            }

                        HStack(spacing: 6) {
                            Text(task.agentDisplayName)
                                .font(.system(size: 10.5))
                                .foregroundStyle(.secondary)
                            Text("·")
                                .foregroundStyle(.quaternary)
                            Text(task.category)
                                .font(.system(size: 10.5, design: .monospaced))
                                .foregroundStyle(.secondary)
                            Text("·")
                                .foregroundStyle(.quaternary)
                            Text(task.shortCwd)
                                .font(.system(size: 10.5))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            Spacer()
                            if task.stall?.stalled == true {
                                Text("stalled")
                                    .font(.system(size: 10, weight: .semibold))
                                    .foregroundStyle(.red)
                            } else if isLocal && store.hoveredTaskId == task.id {
                                Button {
                                    store.cancelTask(taskId: task.id, force: true)
                                } label: {
                                    Image(systemName: "stop.fill")
                                        .font(.system(size: 9))
                                        .foregroundStyle(.secondary)
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                    }

                    if store.expandedTaskId == task.id {
                        taskDetailBox(task)
                    }

                    // Minimal track scrubber bar
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(Color.primary.opacity(0.08))
                            Capsule()
                                .fill(task.stall?.stalled == true ? Color.red : (est?.overrunSecs ?? 0 > 0 ? Color.orange : Color.primary.opacity(0.55)))
                                .frame(width: max(6, geo.size.width * progress))
                        }
                    }
                    .frame(height: 2.5)
                }
                .padding(8)
                .background(Color.primary.opacity(store.expandedTaskId == task.id ? 0.07 : 0.04))
                .clipShape(RoundedRectangle(cornerRadius: 9))
                .contentShape(Rectangle())
                .onTapGesture {
                    withAnimation(.easeInOut(duration: 0.14)) {
                        store.expandedTaskId = (store.expandedTaskId == task.id) ? nil : task.id
                    }
                }
                .onHover { inside in
                    store.hoveredTaskId = inside ? task.id : (store.hoveredTaskId == task.id ? nil : store.hoveredTaskId)
                }
            }
        }
    }

    // MARK: - Up Next (Draggable Song Queue)

    private func upNextSection(_ host: HostSnapshot, items: [AtockTask], isLocal: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text("UP NEXT")
                    .font(.system(size: 9.5, weight: .semibold))
                    .tracking(0.6)
                    .foregroundStyle(.secondary)
                Spacer()
                if isLocal && items.count > 1 {
                    Text("drag to reorder")
                        .font(.system(size: 9.5))
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.bottom, 2)

            ForEach(items) { task in
                let est = host.queuedEstimates[String(task.id)]
                let row = queueRow(task: task, est: est, isLocal: isLocal)

                if isLocal {
                    row
                        .opacity(store.draggingId == task.id ? 0.35 : 1.0)
                        .onDrag {
                            store.localQueueOrder = host.queued
                            store.draggingId = task.id
                            return NSItemProvider(object: String(task.id) as NSString)
                        }
                        .onDrop(
                            of: [UTType.text],
                            delegate: QueueDropDelegate(
                                target: task,
                                store: store
                            )
                        )
                } else {
                    row
                }
            }
        }
    }

    private func queueRow(task: AtockTask, est: QueuedEstimate?, isLocal: Bool) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 8) {
                AgentIconView(agent: task.agent)

                VStack(alignment: .leading, spacing: 1.5) {
                    Text(task.displayTitle)
                        .font(.system(size: 12, weight: .medium))
                        .lineLimit(1)
                    HStack(spacing: 5) {
                        Text(task.agentDisplayName)
                            .font(.system(size: 10))
                        Text("·")
                            .foregroundStyle(.quaternary)
                        Text(task.category)
                            .font(.system(size: 10, design: .monospaced))
                        Text("·")
                            .foregroundStyle(.quaternary)
                        Text(task.shortCwd)
                            .font(.system(size: 10))
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    .foregroundStyle(.secondary)
                }

                Spacer(minLength: 6)

                if isLocal && store.hoveredTaskId == task.id {
                    Button {
                        store.cancelTask(taskId: task.id, force: false)
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(.secondary)
                            .frame(width: 18, height: 18)
                    }
                    .buttonStyle(.plain)
                } else if let e = est {
                    Text(e.waitSecs == 0 ? "next" : formatCompactEta(e.waitSecs))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                }
            }

            if store.expandedTaskId == task.id {
                taskDetailBox(task)
            }
        }
        .padding(.horizontal, 7)
        .padding(.vertical, 6)
        .background(
            store.expandedTaskId == task.id
                ? Color.primary.opacity(0.07)
                : (store.hoveredTaskId == task.id ? Color.primary.opacity(0.04) : Color.clear)
        )
        .clipShape(RoundedRectangle(cornerRadius: 7))
        .contentShape(Rectangle())
        .onTapGesture {
            withAnimation(.easeInOut(duration: 0.14)) {
                store.expandedTaskId = (store.expandedTaskId == task.id) ? nil : task.id
            }
        }
        .onHover { inside in
            store.hoveredTaskId = inside ? task.id : (store.hoveredTaskId == task.id ? nil : store.hoveredTaskId)
        }
    }

    private func taskDetailBox(_ task: AtockTask) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            if let desc = task.description?.trimmingCharacters(in: .whitespacesAndNewlines), !desc.isEmpty {
                Text(desc)
                    .font(.system(size: 11))
                    .foregroundStyle(.primary.opacity(0.9))
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !task.fullCommand.isEmpty {
                Text("$ \(task.fullCommand)")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Text("\(task.agentDisplayName) · \(task.shortCwd)")
                .font(.system(size: 10))
                .foregroundStyle(.tertiary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.top, 2)
        .padding(.leading, 24)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: - Minimal Footer

    private func minimalFooter(_ host: HostSnapshot) -> some View {
        HStack(spacing: 8) {
            if host.online {
                Text("slots \(host.usedSlots)/\(host.cpuSlots)")
                if let v = host.vitals, !v.telemetryPaused, v.memTotalMb > 0 {
                    Text("·")
                    Text(String(format: "%.0f%%", v.cpuPct))
                }
            } else {
                Text("offline")
            }
            Spacer()
            Button("Quit") {
                NSApp.terminate(nil)
            }
            .buttonStyle(.plain)
        }
        .font(.system(size: 10.5, design: .monospaced))
        .foregroundStyle(.tertiary)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
    }

    private func emptyState(title: String, subtitle: String) -> some View {
        VStack(spacing: 4) {
            Text(title)
                .font(.system(size: 12.5, weight: .medium))
            Text(subtitle)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 26)
    }

    private func progressFraction(est: RunningEstimate?) -> CGFloat {
        guard let e = est else { return 0.1 }
        let total = e.elapsedSecs + e.remainingSecs
        guard total > 0 else { return 1.0 }
        return min(1.0, max(0.05, CGFloat(e.elapsedSecs) / CGFloat(total)))
    }
}

// MARK: - Smooth Drag-to-Reorder Delegate

struct QueueDropDelegate: DropDelegate {
    let target: AtockTask
    let store: DaemonStore

    func dropEntered(info: DropInfo) {
        guard let dragId = store.draggingId,
              dragId != target.id,
              let fromIndex = store.localQueueOrder.firstIndex(where: { $0.id == dragId }),
              let toIndex = store.localQueueOrder.firstIndex(where: { $0.id == target.id })
        else {
            return
        }
        withAnimation(.easeInOut(duration: 0.14)) {
            let moved = store.localQueueOrder.remove(at: fromIndex)
            store.localQueueOrder.insert(moved, at: toIndex)
        }
    }

    func dropUpdated(info: DropInfo) -> DropProposal? {
        DropProposal(operation: .move)
    }

    func performDrop(info: DropInfo) -> Bool {
        let finalOrder = store.localQueueOrder
        store.draggingId = nil
        store.reorderQueue(taskIds: finalOrder.map(\.id))
        return true
    }
}

// MARK: - Minimal Agent Logo Marks

struct AgentIconView: View {
    let agent: String?

    var body: some View {
        let key = (agent ?? "").lowercased()
        ZStack {
            switch key {
            case "claude":
                ClaudeStarburstShape()
                    .stroke(Color(red: 0.85, green: 0.47, blue: 0.34), style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
                    .frame(width: 13, height: 13)
            case "gemini", "antigravity":
                GeminiSparkleShape()
                    .fill(
                        LinearGradient(
                            colors: [Color(red: 0.29, green: 0.56, blue: 0.98), Color(red: 0.62, green: 0.44, blue: 0.98)],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                    .frame(width: 13, height: 13)
            case "codex":
                Image(systemName: "hexagon")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(Color(red: 0.16, green: 0.72, blue: 0.56))
            case "opencode":
                Image(systemName: "chevron.left.forwardslash.chevron.right")
                    .font(.system(size: 9.5, weight: .semibold))
                    .foregroundStyle(.secondary)
            case "cursor":
                Image(systemName: "cursorarrow")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.primary.opacity(0.8))
            default:
                Image(systemName: "terminal")
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: 16, height: 16)
    }
}

/// Four-point concave sparkle (Gemini / Antigravity)
struct GeminiSparkleShape: Shape {
    func path(in rect: CGRect) -> Path {
        let cx = rect.midX
        let cy = rect.midY
        let rx = rect.width / 2
        let ry = rect.height / 2
        var p = Path()
        p.move(to: CGPoint(x: cx, y: rect.minY))
        p.addQuadCurve(to: CGPoint(x: rect.maxX, y: cy), control: CGPoint(x: cx + rx * 0.12, y: cy - ry * 0.12))
        p.addQuadCurve(to: CGPoint(x: cx, y: rect.maxY), control: CGPoint(x: cx + rx * 0.12, y: cy + ry * 0.12))
        p.addQuadCurve(to: CGPoint(x: rect.minX, y: cy), control: CGPoint(x: cx - rx * 0.12, y: cy + ry * 0.12))
        p.addQuadCurve(to: CGPoint(x: cx, y: rect.minY), control: CGPoint(x: cx - rx * 0.12, y: cy - ry * 0.12))
        p.closeSubpath()
        return p
    }
}

/// 8-ray starburst (Claude)
struct ClaudeStarburstShape: Shape {
    func path(in rect: CGRect) -> Path {
        let cx = rect.midX
        let cy = rect.midY
        let r = min(rect.width, rect.height) / 2
        var p = Path()
        for i in 0..<8 {
            let angle = Double(i) * (.pi / 4.0)
            let inner = r * 0.22
            p.move(to: CGPoint(x: cx + cos(angle) * inner, y: cy + sin(angle) * inner))
            p.addLine(to: CGPoint(x: cx + cos(angle) * r, y: cy + sin(angle) * r))
        }
        return p
    }
}
