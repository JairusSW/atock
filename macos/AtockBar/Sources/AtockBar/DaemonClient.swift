import Foundation
import Observation

@MainActor
@Observable
final class DaemonStore {
    var cluster: ClusterSnapshot?
    var connected: Bool = false
    var selectedHost: String?
    var localQueueOrder: [AtockTask] = []
    var draggingId: UInt64?
    var hoveredTaskId: UInt64?
    var expandedTaskId: UInt64?
    var onStatusChange: (() -> Void)?

    private let baseURL: String
    private var sseTask: Task<Void, Never>?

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
        sseTask = Task { [weak self] in
            guard let self else { return }
            await self.streamLoop()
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

    func togglePauseLocal() {
        guard let local = localSnapshot else { return }
        let path = local.pause.paused ? "/v1/host/resume" : "/v1/host/pause"
        let body: [String: String?] = local.pause.paused ? [:] : ["reason": "paused from menu bar"]
        postJSON(path: path, body: body)
    }

    func setPriority(taskId: UInt64, priority: Int) {
        postJSON(path: "/v1/tasks/\(taskId)/priority", body: ["priority": priority])
    }

    func reorderQueue(taskIds: [UInt64]) {
        postJSON(path: "/v1/queue/reorder", body: ["task_ids": taskIds])
    }

    func cancelTask(taskId: UInt64, force: Bool) {
        postJSON(path: "/v1/tasks/\(taskId)/cancel", body: ["force": force, "reason": "cancelled from menu bar"] as [String: Any])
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
