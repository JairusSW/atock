import Foundation

struct ClusterSnapshot: Codable, Sendable {
    let localHost: String
    let generatedAt: String
    let hosts: [HostSnapshot]

    enum CodingKeys: String, CodingKey {
        case localHost = "local_host"
        case generatedAt = "generated_at"
        case hosts
    }
}

struct HostSnapshot: Codable, Identifiable, Sendable {
    var id: String { host }
    let host: String
    let label: String?
    let tags: [String]
    let online: Bool
    let transport: String?
    let updatedAt: String
    let bootId: String
    let pause: PauseState
    let vitals: HostVitals?
    let running: [AtockTask]
    let runningEstimates: [String: RunningEstimate]
    let queued: [AtockTask]
    let queuedEstimates: [String: QueuedEstimate]
    let recent: [AtockTask]
    let nextSlotEta: [String: UInt64]
    let headlineWaitSecs: UInt64
    let cooldownRemainingSecs: UInt64
    let recoveredOnBoot: Int

    var displayName: String { label ?? host }

    var hasStall: Bool {
        running.contains { $0.stall?.stalled == true }
    }

    var hasOverrun: Bool {
        runningEstimates.values.contains { $0.overrunSecs > 0 }
    }

    enum CodingKeys: String, CodingKey {
        case host, label, tags, online, transport, pause, vitals, running, queued, recent
        case updatedAt = "updated_at"
        case bootId = "boot_id"
        case runningEstimates = "running_estimates"
        case queuedEstimates = "queued_estimates"
        case nextSlotEta = "next_slot_eta"
        case headlineWaitSecs = "headline_wait_secs"
        case cooldownRemainingSecs = "cooldown_remaining_secs"
        case recoveredOnBoot = "recovered_on_boot"
    }
}

struct PauseState: Codable, Sendable {
    let paused: Bool
    let drainCutoffId: UInt64?
    let reason: String?
    let since: String?

    enum CodingKeys: String, CodingKey {
        case paused, reason, since
        case drainCutoffId = "drain_cutoff_id"
    }
}

struct HostVitals: Codable, Sendable {
    let cpuPct: Float
    let memUsedMb: UInt64
    let memTotalMb: UInt64
    let loadAvg1m: Float
    let telemetryPaused: Bool

    enum CodingKeys: String, CodingKey {
        case cpuPct = "cpu_pct"
        case memUsedMb = "mem_used_mb"
        case memTotalMb = "mem_total_mb"
        case loadAvg1m = "load_avg_1m"
        case telemetryPaused = "telemetry_paused"
    }
}

struct StallInfo: Codable, Sendable {
    let stalled: Bool
    let stalledSince: String?
    let idleSecs: UInt64
    let reason: String?

    enum CodingKeys: String, CodingKey {
        case stalled, reason
        case stalledSince = "stalled_since"
        case idleSecs = "idle_secs"
    }
}

struct AtockTask: Codable, Identifiable, Sendable {
    let id: UInt64
    let host: String
    let command: [String]
    let cwd: String
    let category: String
    let priority: Int
    let description: String?
    let agent: String?
    let state: String
    let estDurationSecs: UInt64
    let exitCode: Int?
    let statusNote: String?
    let cpuPct: Float?
    let rssMb: Float?
    let stall: StallInfo?
    let startedAt: String?
    let endedAt: String?

    var displayTitle: String {
        if let d = description, !d.trimmingCharacters(in: .whitespaces).isEmpty {
            return d
        }
        return command.joined(separator: " ")
    }

    var fullCommand: String {
        command.joined(separator: " ")
    }

    var agentDisplayName: String {
        switch (agent ?? "").lowercased() {
        case "antigravity": return "Antigravity"
        case "gemini": return "Gemini"
        case "claude-code": return "Claude Code"
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        case "cursor": return "Cursor"
        case "windsurf": return "Windsurf"
        case "copilot": return "Copilot"
        case "cline": return "Cline"
        case "roo-code": return "Roo Code"
        case "kilo-code": return "Kilo Code"
        case "openhands": return "OpenHands"
        case "devin": return "Devin"
        case "goose": return "Goose"
        case "junie": return "Junie"
        case "kiro": return "Kiro"
        case "kimi": return "Kimi"
        case "qwen": return "Qwen"
        case "replit": return "Replit"
        case "trae": return "Trae"
        case "amp": return "Amp"
        case "": return "Terminal"
        case let other: return other
        }
    }

    var hoverTooltip: String {
        var parts: [String] = []
        parts.append("\(agentDisplayName) · \(category)")
        if let d = description?.trimmingCharacters(in: .whitespacesAndNewlines), !d.isEmpty {
            parts.append(d)
        }
        if !fullCommand.isEmpty {
            parts.append("$ \(fullCommand)")
        }
        parts.append("cwd: \(shortCwd)")
        return parts.joined(separator: "\n")
    }

    var shortCwd: String {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if cwd == home { return "~" }
        if cwd.hasPrefix(home + "/") {
            return "~" + cwd.dropFirst(home.count)
        }
        return cwd
    }

    var priorityLabel: String {
        switch priority {
        case 85...: return "urgent"
        case 65..<85: return "high"
        case 40..<65: return "norm"
        case 20..<40: return "low"
        default: return "bg"
        }
    }

    enum CodingKeys: String, CodingKey {
        case id, host, command, cwd, category, priority, description, agent, state, stall
        case estDurationSecs = "est_duration_secs"
        case exitCode = "exit_code"
        case statusNote = "status_note"
        case cpuPct = "cpu_pct"
        case rssMb = "rss_mb"
        case startedAt = "started_at"
        case endedAt = "ended_at"
    }
}

struct RunningEstimate: Codable, Sendable {
    let taskId: UInt64
    let elapsedSecs: UInt64
    let remainingSecs: UInt64
    let overrunSecs: UInt64

    enum CodingKeys: String, CodingKey {
        case taskId = "task_id"
        case elapsedSecs = "elapsed_secs"
        case remainingSecs = "remaining_secs"
        case overrunSecs = "overrun_secs"
    }
}

struct QueuedEstimate: Codable, Sendable {
    let taskId: UInt64
    let position: Int
    let effectivePriority: Int
    let waitSecs: UInt64
    let backfilled: Bool
    let blockedBy: String?

    enum CodingKeys: String, CodingKey {
        case position, backfilled
        case taskId = "task_id"
        case effectivePriority = "effective_priority"
        case waitSecs = "wait_secs"
        case blockedBy = "blocked_by"
    }
}

func formatDuration(_ secs: UInt64) -> String {
    if secs < 60 { return "\(secs)s" }
    let m = secs / 60
    let s = secs % 60
    if m < 60 {
        return s == 0 ? "\(m)m" : "\(m)m\(s)s"
    }
    let h = m / 60
    let rm = m % 60
    return rm == 0 ? "\(h)h" : "\(h)h\(rm)m"
}

func formatCompactEta(_ secs: UInt64) -> String {
    if secs == 0 { return "free" }
    if secs < 60 { return "\(secs)s" }
    if secs < 3600 {
        let m = (secs + 59) / 60
        return "\(m)m"
    }
    let h = secs / 3600
    let m = (secs % 3600) / 60
    return m == 0 ? "\(h)h" : "\(h)h\(m)m"
}
