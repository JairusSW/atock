import SwiftUI
import UniformTypeIdentifiers

struct PopoverView: View {
    @Bindable var store: DaemonStore
    var scrollable: Bool = true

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
        .overlay {
            if let menu = store.contextMenu {
                ZStack {
                    Color.black.opacity(0.14)
                        .contentShape(Rectangle())
                        .onTapGesture {
                            withAnimation(.easeInOut(duration: 0.10)) {
                                store.contextMenu = nil
                                store.showOpenWithSubmenu = false
                                store.hoveredMenuItem = nil
                            }
                        }
                    minimalContextMenuCard(menu)
                }
            }
        }
        .contentShape(Rectangle())
        .onTapGesture {
            if store.contextMenu != nil {
                withAnimation(.easeInOut(duration: 0.10)) {
                    store.contextMenu = nil
                    store.hoveredMenuItem = nil
                }
            } else if store.expandedTaskId != nil {
                withAnimation(.easeInOut(duration: 0.12)) {
                    store.expandedTaskId = nil
                }
            }
        }
    }

    // MARK: - Minimal Host Switcher

    private var hostStrip: some View {
        HStack(spacing: 6) {
            if let hosts = store.cluster?.hosts, !hosts.isEmpty {
                HStack(spacing: 2) {
                    ForEach(hosts) { h in
                        hostPill(h)
                    }
                }
                .padding(3)
                .background(Color.primary.opacity(0.055))
                .clipShape(RoundedRectangle(cornerRadius: 9))
                .overlay(
                    RoundedRectangle(cornerRadius: 9)
                        .strokeBorder(Color.primary.opacity(0.06), lineWidth: 0.5)
                )
            }

            if let host = store.activeHostSnapshot, host.online {
                hostControlPill(host)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
    }

    private func hostControlPill(_ host: HostSnapshot) -> some View {
        HStack(spacing: 2) {
            if host.pause.paused {
                Button {
                    store.setPaused(host: host, paused: false)
                } label: {
                    Image(systemName: "play.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(.yellow)
                        .frame(width: 30, height: 30)
                        .background(
                            store.hoveredControl == "resume"
                                ? Color.yellow.opacity(0.14)
                                : Color.clear
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { store.hoveredControl = $0 ? "resume" : (store.hoveredControl == "resume" ? nil : store.hoveredControl) }
                .help("Resume queue")
            } else {
                Button {
                    store.setPaused(host: host, paused: true, drain: true)
                } label: {
                    Image(systemName: "line.3.horizontal.decrease.circle")
                        .font(.system(size: 12))
                        .foregroundStyle(store.hoveredControl == "drain" ? .primary : .secondary)
                        .frame(width: 28, height: 30)
                        .background(
                            store.hoveredControl == "drain"
                                ? Color.primary.opacity(0.08)
                                : Color.clear
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { store.hoveredControl = $0 ? "drain" : (store.hoveredControl == "drain" ? nil : store.hoveredControl) }
                .help("Drain queue, then pause")

                Button {
                    store.setPaused(host: host, paused: true, drain: false)
                } label: {
                    Image(systemName: "pause.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(store.hoveredControl == "pause" ? .primary : .secondary)
                        .frame(width: 28, height: 30)
                        .background(
                            store.hoveredControl == "pause"
                                ? Color.primary.opacity(0.08)
                                : Color.clear
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { store.hoveredControl = $0 ? "pause" : (store.hoveredControl == "pause" ? nil : store.hoveredControl) }
                .help("Pause new tasks now")
            }
        }
        .padding(3)
        .background(Color.primary.opacity(0.055))
        .clipShape(RoundedRectangle(cornerRadius: 9))
        .overlay(
            RoundedRectangle(cornerRadius: 9)
                .strokeBorder(Color.primary.opacity(0.06), lineWidth: 0.5)
        )
    }

    private func hostPill(_ h: HostSnapshot) -> some View {
        let selected = store.activeHostSnapshot?.host == h.host
        let hovered = store.hoveredHost == h.host
        let dot: Color = {
            if !h.online { return .secondary.opacity(0.35) }
            if h.pause.paused { return .yellow }
            if h.hasStall { return .red }
            if !h.running.isEmpty { return .primary }
            return .green
        }()
        let eta = !h.online ? "off" : (h.pause.paused ? "paused" : formatCompactEta(h.headlineWaitSecs))

        return Button {
            withAnimation(.easeOut(duration: 0.12)) {
                store.selectedHost = h.host
                store.draggingId = nil
                store.expandedTaskId = nil
                store.localQueueOrder = store.activeHostSnapshot?.queued ?? []
            }
        } label: {
            HStack(spacing: 5) {
                Circle()
                    .fill(dot)
                    .frame(width: 6.5, height: 6.5)
                Text(h.host)
                    .font(.system(size: 11.5, weight: selected ? .semibold : .medium))
                    .foregroundStyle(selected ? Color.primary : (h.online ? Color.primary.opacity(0.75) : Color.secondary))
                    .lineLimit(1)
                Text(eta)
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, minHeight: 30)
            .padding(.horizontal, 8)
            .background(
                selected
                    ? Color.primary.opacity(0.11)
                    : (hovered ? Color.primary.opacity(0.05) : Color.clear)
            )
            .clipShape(RoundedRectangle(cornerRadius: 6.5))
            .overlay(
                RoundedRectangle(cornerRadius: 6.5)
                    .strokeBorder(
                        selected ? Color.primary.opacity(0.10) : Color.clear,
                        lineWidth: 0.5
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: 6.5))
        }
        .buttonStyle(.plain)
        .onHover { isHovering in
            if isHovering {
                store.hoveredHost = h.host
            } else if store.hoveredHost == h.host {
                store.hoveredHost = nil
            }
        }
    }

    // MARK: - Song Queue Body (Now Playing + Up Next)

    private func queueBody(_ host: HostSnapshot) -> some View {
        let queueItems = store.draggingId != nil ? store.localQueueOrder : host.queued

        let content = VStack(alignment: .leading, spacing: 14) {
            if host.running.isEmpty && queueItems.isEmpty {
                idleQueueView(host)
            } else {
                if !host.running.isEmpty {
                    nowPlayingSection(host)
                }
                if !queueItems.isEmpty {
                    upNextSection(host, items: queueItems)
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)

        return Group {
            if scrollable {
                ScrollView { content }
                    .frame(maxHeight: 380)
            } else {
                content
            }
        }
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

    private func nowPlayingSection(_ host: HostSnapshot) -> some View {
        return VStack(alignment: .leading, spacing: 6) {
            Text(host.running.count > 1 ? "RUNNING (\(host.running.count))" : "RUNNING")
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
                            }
                            if store.hoveredTaskId == task.id || store.expandedTaskId == task.id {
                                Button {
                                    store.cancelTask(host: host.host, taskId: task.id, force: true)
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .font(.system(size: 11.5))
                                        .foregroundStyle(.red.opacity(0.85))
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                    }

                    if store.expandedTaskId == task.id {
                        taskDetailBox(task, host: host.host, isRunning: true)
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
                .overlay(RightClickCatcher {
                    withAnimation(.easeInOut(duration: 0.10)) {
                        store.showOpenWithSubmenu = false
                        store.contextMenu = ContextMenuTarget(host: host, task: task, isRunning: true)
                    }
                })
            }
        }
    }

    // MARK: - Up Next (Draggable Song Queue)

    private func upNextSection(_ host: HostSnapshot, items: [AtockTask]) -> some View {
        let waves = groupIntoWaves(items: items, estimates: host.queuedEstimates)

        return VStack(alignment: .leading, spacing: 5) {
            HStack {
                Text("UP NEXT")
                    .font(.system(size: 9.5, weight: .semibold))
                    .tracking(0.6)
                    .foregroundStyle(.secondary)
                Spacer()
                if items.count > 1 {
                    Text("drag to reorder · side to split")
                        .font(.system(size: 9.5))
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.bottom, 2)

            ForEach(waves) { wave in
                if wave.tasks.count == 1, let task = wave.tasks.first {
                    draggableQueueItem(host: host, task: task, compact: false)
                } else {
                    // Parallel wave: tasks scheduled to start together render side-by-side
                    HStack(alignment: .top, spacing: 5) {
                        ForEach(wave.tasks) { task in
                            draggableQueueItem(host: host, task: task, compact: true)
                                .frame(maxWidth: .infinity)
                        }
                    }
                }
            }
        }
        .modifier(ConditionalQueueDropModifier(enabled: scrollable, host: host.host, store: store))
    }

    @ViewBuilder
    private func draggableQueueItem(host: HostSnapshot, task: AtockTask, compact: Bool) -> some View {
        let est = host.queuedEstimates[String(task.id)]
        let row = queueRow(host: host.host, task: task, est: est, compact: compact)
            .overlay(alignment: .trailing) {
                if store.dropSplitTargetId == task.id {
                    HStack(spacing: 3) {
                        Image(systemName: "square.split.2x1")
                            .font(.system(size: 9.5))
                        Text("parallel")
                            .font(.system(size: 9.5, weight: .semibold))
                    }
                    .foregroundStyle(Color.accentColor)
                    .padding(.horizontal, 8)
                    .frame(maxHeight: .infinity)
                    .background(Color.accentColor.opacity(0.16))
                    .clipShape(RoundedRectangle(cornerRadius: 6))
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .stroke(Color.accentColor.opacity(0.5), lineWidth: 1)
                    )
                    .allowsHitTesting(false)
                }
            }

        if scrollable {
            row
                .opacity(store.draggingId == task.id ? 0.35 : 1.0)
                .onDrag {
                    store.localQueueOrder = host.queued
                    store.draggingId = task.id
                    store.dropSplitTargetId = nil
                    return NSItemProvider(object: String(task.id) as NSString)
                }
                .onDrop(
                    of: [UTType.text],
                    delegate: QueueDropDelegate(
                        host: host.host,
                        target: task,
                        store: store
                    )
                )
        } else {
            row
        }
    }

    /// Automatically pairs queued tasks whose simulated start times match into side-by-side parallel waves.
    private func groupIntoWaves(items: [AtockTask], estimates: [String: QueuedEstimate]) -> [QueueWave] {
        var waves: [QueueWave] = []
        for task in items {
            let wait = estimates[String(task.id)]?.waitSecs ?? 0
            if let last = waves.last,
               last.tasks.count < 2,
               abs(Int64(last.waitSecs) - Int64(wait)) <= 2 {
                var merged = last.tasks
                merged.append(task)
                waves[waves.count - 1] = QueueWave(waitSecs: last.waitSecs, tasks: merged)
            } else {
                waves.append(QueueWave(waitSecs: wait, tasks: [task]))
            }
        }
        return waves
    }

    private func queueRow(host: String, task: AtockTask, est: QueuedEstimate?, compact: Bool) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: compact ? 6 : 8) {
                AgentIconView(agent: task.agent)

                VStack(alignment: .leading, spacing: 1.5) {
                    Text(task.displayTitle)
                        .font(.system(size: compact ? 11 : 12, weight: .medium))
                        .lineLimit(1)
                    HStack(spacing: 4) {
                        if !compact {
                            Text(task.agentDisplayName)
                                .font(.system(size: 10))
                            Text("·")
                                .foregroundStyle(.quaternary)
                        }
                        Text(task.category)
                            .font(.system(size: 9.5, design: .monospaced))
                        if !compact {
                            Text("·")
                                .foregroundStyle(.quaternary)
                            Text(task.shortCwd)
                                .font(.system(size: 10))
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                    .foregroundStyle(.secondary)
                }

                Spacer(minLength: 4)

                if store.hoveredTaskId == task.id {
                    Button {
                        store.cancelTask(host: host, taskId: task.id, force: false)
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(.secondary)
                            .frame(width: 16, height: 16)
                    }
                    .buttonStyle(.plain)
                } else if let e = est {
                    Text(e.waitSecs == 0 ? "next" : formatCompactEta(e.waitSecs))
                        .font(.system(size: compact ? 10 : 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                }
            }

            if store.expandedTaskId == task.id {
                taskDetailBox(task, host: host, isRunning: false)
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
        .overlay(RightClickCatcher {
            if let h = store.activeHostSnapshot {
                withAnimation(.easeInOut(duration: 0.10)) {
                    store.showOpenWithSubmenu = false
                    store.contextMenu = ContextMenuTarget(host: h, task: task, isRunning: false)
                }
            }
        })
    }

    private func taskDetailBox(_ task: AtockTask, host: String, isRunning: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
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
            HStack {
                Text("\(task.agentDisplayName) · \(task.shortCwd)")
                    .font(.system(size: 10))
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                Button {
                    LogWindowManager.shared.open(store: store, host: host, task: task)
                } label: {
                    Text("Output")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2.5)
                        .background(Color.primary.opacity(0.08))
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                }
                .buttonStyle(.plain)
                Button {
                    store.cancelTask(host: host, taskId: task.id, force: isRunning)
                    store.expandedTaskId = nil
                } label: {
                    Text(isRunning ? "Force Kill" : "Cancel")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.red)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2.5)
                        .background(Color.red.opacity(0.12))
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.top, 2)
        .padding(.leading, 24)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func minimalContextMenuCard(_ menu: ContextMenuTarget) -> some View {
        let host = menu.host
        let task = menu.task
        let isRunning = menu.isRunning

        return VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                AgentIconView(agent: task.agent)
                Text("#\(task.id) \(task.displayTitle)")
                    .font(.system(size: 11, weight: .semibold))
                    .lineLimit(1)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)

            Divider().opacity(0.4)

            contextActionRow(id: "open", label: "Open", icon: "terminal") {
                LogWindowManager.shared.open(store: store, host: host.host, task: task)
            }

            // Open With > inline submenu using the same minimal card style
            Button {
                withAnimation(.easeInOut(duration: 0.10)) {
                    store.showOpenWithSubmenu.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "arrow.up.forward.app")
                        .font(.system(size: 10.5))
                        .frame(width: 14)
                    Text("Open With")
                        .font(.system(size: 11.5))
                    Spacer()
                    Image(systemName: store.showOpenWithSubmenu ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(.secondary)
                }
                .foregroundStyle(.primary)
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(store.hoveredMenuItem == "open-with" ? Color.primary.opacity(0.08) : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { inside in
                store.hoveredMenuItem = inside ? "open-with" : (store.hoveredMenuItem == "open-with" ? nil : store.hoveredMenuItem)
            }

            if store.showOpenWithSubmenu {
                VStack(alignment: .leading, spacing: 1) {
                    ForEach(LogWindowManager.shared.installedTerminals()) { term in
                        contextActionRow(id: "open-\(term.id)", label: term.name, icon: "chevron.right") {
                            LogWindowManager.shared.open(store: store, host: host.host, task: task, using: term.id)
                        }
                    }
                }
                .padding(.leading, 12)
                .padding(.vertical, 2)
            }

            contextActionRow(id: "copy-cmd", label: "Copy Command", icon: "doc.on.doc") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(task.fullCommand, forType: .string)
            }
            contextActionRow(id: "copy-cwd", label: "Copy Directory", icon: "folder") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(task.cwd, forType: .string)
            }

            Divider().opacity(0.4).padding(.vertical, 2)

            if !isRunning {
                contextActionRow(id: "top", label: "Move to Top", icon: "arrow.up.to.line") {
                    var ids = host.queued.map(\.id).filter { $0 != task.id }
                    ids.insert(task.id, at: 0)
                    store.reorderQueue(host: host.host, taskIds: ids)
                }

                HStack(spacing: 4) {
                    Text("Priority")
                        .font(.system(size: 10.5))
                        .foregroundStyle(.secondary)
                    Spacer()
                    ForEach([("bg", 10), ("low", 30), ("norm", 50), ("high", 70), ("urg", 90)], id: \.0) { label, val in
                        Button {
                            store.editTask(host: host.host, taskId: task.id, fields: ["priority": val])
                            store.contextMenu = nil
                        } label: {
                            Text(label)
                                .font(.system(size: 9.5, design: .monospaced))
                                .padding(.horizontal, 4.5)
                                .padding(.vertical, 2)
                                .background(task.priority == val ? Color.primary.opacity(0.16) : Color.primary.opacity(0.05))
                                .clipShape(RoundedRectangle(cornerRadius: 4))
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
            }

            contextActionRow(id: "parallel", label: "Allow Parallel", icon: "square.split.2x1") {
                store.editTask(host: host.host, taskId: task.id, fields: ["exclusive": false])
            }
            contextActionRow(id: "exclusive", label: "Force Exclusive", icon: "lock") {
                store.editTask(host: host.host, taskId: task.id, fields: ["exclusive": true])
            }
            if isRunning {
                contextActionRow(id: "no-stall", label: "Disable Stall Check", icon: "bell.slash") {
                    store.editTask(host: host.host, taskId: task.id, fields: ["stall_timeout_secs": 0])
                }
            }

            Divider().opacity(0.4).padding(.vertical, 2)

            contextActionRow(
                id: "kill",
                label: isRunning ? "Force Kill" : "Cancel Task",
                icon: isRunning ? "xmark.circle" : "trash",
                destructive: true
            ) {
                store.cancelTask(host: host.host, taskId: task.id, force: isRunning)
                store.expandedTaskId = nil
            }
        }
        .padding(6)
        .frame(width: 225)
        .background(.regularMaterial)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(Color.primary.opacity(0.12), lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.28), radius: 14, y: 6)
    }

    private func contextActionRow(
        id: String,
        label: String,
        icon: String,
        destructive: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        let hovered = store.hoveredMenuItem == id
        return Button {
            action()
            store.contextMenu = nil
            store.hoveredMenuItem = nil
        } label: {
            HStack(spacing: 8) {
                Image(systemName: icon)
                    .font(.system(size: 10.5))
                    .frame(width: 14)
                Text(label)
                    .font(.system(size: 11.5, weight: destructive ? .medium : .regular))
                Spacer()
            }
            .foregroundStyle(destructive ? Color.red : Color.primary)
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(hovered ? (destructive ? Color.red.opacity(0.12) : Color.primary.opacity(0.08)) : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { inside in
            store.hoveredMenuItem = inside ? id : (store.hoveredMenuItem == id ? nil : store.hoveredMenuItem)
        }
    }

    // MARK: - Minimal Footer

    private func minimalFooter(_ host: HostSnapshot) -> some View {
        HStack(spacing: 8) {
            if host.online {
                if host.running.isEmpty {
                    Text("idle")
                } else {
                    Text("\(host.running.count) running")
                }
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

struct QueueWave: Identifiable {
    var id: String { tasks.map { String($0.id) }.joined(separator: "-") }
    let waitSecs: UInt64
    let tasks: [AtockTask]
}

// MARK: - Smooth Drag-to-Reorder & Side-Split Delegate

struct QueueDropDelegate: DropDelegate {
    let host: String
    let target: AtockTask
    let store: DaemonStore

    func validateDrop(info: DropInfo) -> Bool {
        store.draggingId != nil
    }

    func dropEntered(info: DropInfo) {
        guard let dragId = store.draggingId, dragId != target.id else { return }
        if info.location.x > 185 {
            withAnimation(.easeInOut(duration: 0.10)) {
                store.dropSplitTargetId = target.id
            }
            return
        }
        store.dropSplitTargetId = nil
        guard let fromIndex = store.localQueueOrder.firstIndex(where: { $0.id == dragId }),
              let toIndex = store.localQueueOrder.firstIndex(where: { $0.id == target.id })
        else {
            return
        }
        withAnimation(.easeInOut(duration: 0.14)) {
            let moved = store.localQueueOrder.remove(at: fromIndex)
            store.localQueueOrder.insert(moved, at: toIndex)
        }
        store.reorderQueue(host: host, taskIds: store.localQueueOrder.map(\.id))
    }

    func dropUpdated(info: DropInfo) -> DropProposal? {
        guard let dragId = store.draggingId, dragId != target.id else {
            return DropProposal(operation: .move)
        }
        let inSideZone = info.location.x > 185
        if inSideZone && store.dropSplitTargetId != target.id {
            withAnimation(.easeInOut(duration: 0.10)) {
                store.dropSplitTargetId = target.id
            }
        } else if !inSideZone && store.dropSplitTargetId == target.id {
            withAnimation(.easeInOut(duration: 0.10)) {
                store.dropSplitTargetId = nil
            }
        }
        return DropProposal(operation: .move)
    }

    func dropExited(info: DropInfo) {
        if store.dropSplitTargetId == target.id {
            store.dropSplitTargetId = nil
        }
    }

    func performDrop(info: DropInfo) -> Bool {
        guard let dragId = store.draggingId else { return false }
        let splitWithTarget = (store.dropSplitTargetId == target.id && dragId != target.id)
        store.dropSplitTargetId = nil

        if splitWithTarget {
            // Side-split drop: mark both tasks parallel and place them adjacent in the queue!
            if let fromIdx = store.localQueueOrder.firstIndex(where: { $0.id == dragId }) {
                let moved = store.localQueueOrder.remove(at: fromIdx)
                if let targetIdx = store.localQueueOrder.firstIndex(where: { $0.id == target.id }) {
                    store.localQueueOrder.insert(moved, at: targetIdx + 1)
                } else {
                    store.localQueueOrder.append(moved)
                }
            }
            let finalOrder = store.localQueueOrder
            store.draggingId = nil
            store.editTask(host: host, taskId: dragId, fields: ["exclusive": false])
            store.editTask(host: host, taskId: target.id, fields: ["exclusive": false])
            store.reorderQueue(host: host, taskIds: finalOrder.map(\.id))
            return true
        }

        let finalOrder = store.localQueueOrder
        store.draggingId = nil
        store.reorderQueue(host: host, taskIds: finalOrder.map(\.id))
        return true
    }
}

struct ConditionalQueueDropModifier: ViewModifier {
    let enabled: Bool
    let host: String
    let store: DaemonStore

    func body(content: Content) -> some View {
        if enabled {
            content.onDrop(of: [UTType.text], delegate: QueueContainerDropDelegate(host: host, store: store))
        } else {
            content
        }
    }
}

struct QueueContainerDropDelegate: DropDelegate {
    let host: String
    let store: DaemonStore

    func validateDrop(info: DropInfo) -> Bool {
        store.draggingId != nil
    }

    func dropUpdated(info: DropInfo) -> DropProposal? {
        DropProposal(operation: .move)
    }

    func performDrop(info: DropInfo) -> Bool {
        let finalOrder = store.localQueueOrder
        store.draggingId = nil
        store.reorderQueue(host: host, taskIds: finalOrder.map(\.id))
        return true
    }
}

// MARK: - Right-Click Event Catcher (passes left-clicks & drags straight through)

struct RightClickCatcher: NSViewRepresentable {
    let onRightClick: () -> Void

    func makeNSView(context: Context) -> RightClickNSView {
        let v = RightClickNSView()
        v.onRightClick = onRightClick
        return v
    }

    func updateNSView(_ nsView: RightClickNSView, context: Context) {
        nsView.onRightClick = onRightClick
    }
}

final class RightClickNSView: NSView {
    var onRightClick: (() -> Void)?

    override func rightMouseDown(with event: NSEvent) {
        onRightClick?()
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let event = NSApp.currentEvent else { return nil }
        if event.type == .rightMouseDown || event.type == .rightMouseUp {
            return super.hitTest(point)
        }
        return nil
    }
}

// MARK: - Agent Logo Marks (from logos/agents/)

struct AgentIconView: View {
    let agent: String?

    var body: some View {
        ZStack {
            if let img = LogoAssets.agentIcon(name: agent) {
                Image(nsImage: img)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
                    .frame(width: 15, height: 15)
                    .clipShape(RoundedRectangle(cornerRadius: 3.5))
            } else {
                Image(systemName: "terminal")
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: 16, height: 16)
    }
}
