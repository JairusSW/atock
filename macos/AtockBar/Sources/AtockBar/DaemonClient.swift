import Foundation
import Observation

struct ContextMenuTarget: Sendable {
    let host: HostSnapshot
    let task: AtockTask
    let isRunning: Bool
}

@MainActor
@Observable
final class DaemonStore {
    var cluster: ClusterSnapshot?
    var connected: Bool = false
    var selectedHost: String?
    var localQueueOrder: [AtockTask] = []
    var draggingId: UInt64?
    var dropSplitTargetId: UInt64?
    var hoveredTaskId: UInt64?
    var hoveredHost: String?
    var hoveredControl: String?
    var expandedTaskId: UInt64?
    var contextMenu: ContextMenuTarget?
    var showOpenWithSubmenu: Bool = false
    var hoveredMenuItem: String?
    var onStatusChange: (() -> Void)?

    private let baseURL: String
    private var sseTask: Task<Void, Never>?
    private var pollTask: Task<Void, Never>?

    init(baseURL: String = "http://127.0.0.1:9742") {
        self.baseURL = baseURL
    }

    var activeHostSnapshot: HostSnapshot? {
        guard let cluster else { return nil }
        if let sel = selectedHost, let match = cluster.hosts.first(where: { $0.host == sel }) {
            return match
        }
        return cluster.hosts.first
    }

    var localSnapshot: HostSnapshot? {
        cluster?.hosts.first
    }

    func start() {
        sseTask?.cancel()
        pollTask?.cancel()
        sseTask = Task { [weak self] in
            guard let self else { return }
            await self.streamLoop()
        }
        pollTask = Task { [weak self] in
            guard let self else { return }
            await self.periodicRefreshLoop()
        }
    }

    /// Periodic 10s snapshot refresh alongside SSE so UI stays fresh across sleep/wake.
    private func periodicRefreshLoop() async {
        let decoder = JSONDecoder()
        let url = URL(string: "\(baseURL)/v1/cluster")!
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(10))
            if Task.isCancelled { break }
            do {
                let (data, response) = try await URLSession.shared.data(from: url)
                if let http = response as? HTTPURLResponse,
                   (200..<300).contains(http.statusCode),
                   let snap = try? decoder.decode(ClusterSnapshot.self, from: data) {
                    self.connected = true
                    self.cluster = snap
                    if self.selectedHost == nil {
                        self.selectedHost = snap.localHost
                    }
                    if self.draggingId == nil {
                        self.localQueueOrder = self.activeHostSnapshot?.queued ?? []
                    }
                    self.onStatusChange?()
                }
            } catch {
                // SSE loop handles reconnect state
            }
        }
    }

    private func streamLoop() async {
        let decoder = JSONDecoder()
        let url = URL(string: "\(baseURL)/v1/cluster/events")!
        let config = URLSessionConfiguration.default
        config.timeoutIntervalForRequest = 300
        config.timeoutIntervalForResource = 0
        let session = URLSession(configuration: config)

        while !Task.isCancelled {
            do {
                var req = URLRequest(url: url)
                req.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                let (bytes, response) = try await session.bytes(for: req)
                guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
                    connected = false
                    onStatusChange?()
                    try? await Task.sleep(for: .seconds(2))
                    continue
                }
                connected = true
                for try await line in bytes.lines {
                    if line.hasPrefix("data:") {
                        let jsonStr = line.dropFirst(5).trimmingCharacters(in: .whitespaces)
                        if let data = jsonStr.data(using: .utf8),
                           let snap = try? decoder.decode(ClusterSnapshot.self, from: data) {
                            self.cluster = snap
                            if self.selectedHost == nil {
                                self.selectedHost = snap.localHost
                            }
                            if self.draggingId == nil {
                                self.localQueueOrder = self.activeHostSnapshot?.queued ?? []
                            }
                            self.onStatusChange?()
                        }
                    }
                }
            } catch {
                connected = false
                onStatusChange?()
            }
            try? await Task.sleep(for: .seconds(2))
        }
    }

    func setPaused(host: HostSnapshot, paused: Bool, drain: Bool = false) {
        let isLocal = (host.host == cluster?.localHost)
        let action = paused ? "pause" : "resume"
        let path = isLocal ? "/v1/host/\(action)" : "/v1/peers/\(host.host)/host/\(action)"
        let body: [String: Any] = paused
            ? ["drain": drain, "reason": drain ? "draining queue" : "paused from menu bar"]
            : [:]
        postJSON(path: path, body: body)
    }

    func setPriority(taskId: UInt64, priority: Int) {
        postJSON(path: "/v1/tasks/\(taskId)/priority", body: ["priority": priority])
    }

    func reorderQueue(host: String, taskIds: [UInt64]) {
        let isLocal = (host == cluster?.localHost)
        let path = isLocal ? "/v1/queue/reorder" : "/v1/peers/\(host)/queue/reorder"
        postJSON(path: path, body: ["task_ids": taskIds])
    }

    func cancelTask(host: String, taskId: UInt64, force: Bool) {
        let isLocal = (host == cluster?.localHost)
        let path = isLocal
            ? "/v1/tasks/\(taskId)/cancel"
            : "/v1/peers/\(host)/tasks/\(taskId)/cancel"
        postJSON(
            path: path,
            body: ["force": force, "reason": force ? "force killed from menu bar" : "cancelled from menu bar"] as [String: Any]
        )
    }

    func editTask(host: String, taskId: UInt64, fields: [String: Any]) {
        let isLocal = (host == cluster?.localHost)
        let path = isLocal
            ? "/v1/tasks/\(taskId)/edit"
            : "/v1/peers/\(host)/tasks/\(taskId)/edit"
        postJSON(path: path, body: fields)
    }

    func fetchLogs(host: String, taskId: UInt64, tail: Int = 300) async -> String {
        let isLocal = (host == cluster?.localHost)
        let path = isLocal
            ? "/v1/tasks/\(taskId)/logs?tail=\(tail)"
            : "/v1/peers/\(host)/tasks/\(taskId)/logs?tail=\(tail)"
        guard let url = URL(string: "\(baseURL)\(path)") else { return "" }
        do {
            let (data, _) = try await URLSession.shared.data(from: url)
            return String(data: data, encoding: .utf8) ?? ""
        } catch {
            return "(failed to fetch output: \(error.localizedDescription))"
        }
    }

    private func postJSON(path: String, body: Any) {
        guard let url = URL(string: "\(baseURL)\(path)") else { return }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try? JSONSerialization.data(withJSONObject: body)
        Task.detached {
            _ = try? await URLSession.shared.data(for: req)
        }
    }
}
