import AppKit
import Foundation

struct TerminalApp: Identifiable, Sendable {
    let id: String
    let name: String
    let appPath: String
}

@MainActor
final class LogWindowManager {
    static let shared = LogWindowManager()

    private static let candidates: [TerminalApp] = [
        TerminalApp(id: "ghostty", name: "Ghostty", appPath: "/Applications/Ghostty.app"),
        TerminalApp(id: "iterm", name: "iTerm", appPath: "/Applications/iTerm.app"),
        TerminalApp(id: "wezterm", name: "WezTerm", appPath: "/Applications/WezTerm.app"),
        TerminalApp(id: "kitty", name: "Kitty", appPath: "/Applications/kitty.app"),
        TerminalApp(id: "alacritty", name: "Alacritty", appPath: "/Applications/Alacritty.app"),
        TerminalApp(id: "warp", name: "Warp", appPath: "/Applications/Warp.app"),
        TerminalApp(id: "terminal", name: "Terminal", appPath: "/System/Applications/Utilities/Terminal.app"),
    ]

    func installedTerminals() -> [TerminalApp] {
        Self.candidates.filter { FileManager.default.fileExists(atPath: $0.appPath) }
    }

    func open(store: DaemonStore, host: String, task: AtockTask, using terminalId: String? = nil) {
        let installed = installedTerminals()
        let chosen = terminalId.flatMap { id in installed.first(where: { $0.id == id }) }
            ?? installed.first
            ?? TerminalApp(id: "terminal", name: "Terminal", appPath: "/System/Applications/Utilities/Terminal.app")

        let atockBin = findAtockBinary()
        let isLocal = (host == store.cluster?.localHost)
        let title = "#\(task.id) \(task.displayTitle) — \(host)"

        var atockArgs = ["logs", "-f", String(task.id)]
        if !isLocal {
            atockArgs += ["--on", host]
        }

        switch chosen.id {
        case "ghostty":
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            var args = [
                "-na", chosen.appPath,
                "--args",
                "--title=\(title)",
                "--wait-after-command=true",
                "-e", atockBin,
            ]
            args.append(contentsOf: atockArgs)
            proc.arguments = args
            try? proc.run()

        case "iterm":
            let cmdLine = ([atockBin] + atockArgs).map(shellQuote).joined(separator: " ")
            let escaped = cmdLine.replacingOccurrences(of: "\"", with: "\\\"")
            let script = """
            tell application "iTerm"
                activate
                create window with default profile command "\(escaped)"
            end tell
            """
            runAppleScript(script)

        case "kitty":
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            var args = ["-na", chosen.appPath, "--args", "--hold", "--title", title, atockBin]
            args.append(contentsOf: atockArgs)
            proc.arguments = args
            try? proc.run()

        case "wezterm":
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            var args = ["-na", chosen.appPath, "--args", "start", "--", atockBin]
            args.append(contentsOf: atockArgs)
            proc.arguments = args
            try? proc.run()

        case "alacritty":
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            var args = ["-na", chosen.appPath, "--args", "--hold", "-t", title, "-e", atockBin]
            args.append(contentsOf: atockArgs)
            proc.arguments = args
            try? proc.run()

        default:
            let cmdLine = ([atockBin] + atockArgs).map(shellQuote).joined(separator: " ")
            let escaped = cmdLine.replacingOccurrences(of: "\"", with: "\\\"")
            let script = """
            tell application "Terminal"
                activate
                do script "\(escaped)"
            end tell
            """
            runAppleScript(script)
        }
    }

    private func runAppleScript(_ source: String) {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        proc.arguments = ["-e", source]
        try? proc.run()
    }

    private func findAtockBinary() -> String {
        for path in [
            "/opt/homebrew/bin/atock",
            "/usr/local/bin/atock",
            NSHomeDirectory() + "/.local/bin/atock",
        ] {
            if FileManager.default.isExecutableFile(atPath: path) {
                return path
            }
        }
        return "atock"
    }

    private func shellQuote(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }
}
