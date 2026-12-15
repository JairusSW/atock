import AppKit
import SwiftUI

enum LogoAssets {
    private static func resourceBase() -> URL? {
        if let res = Bundle.main.resourceURL {
            let bundled = res.appendingPathComponent("logos")
            if FileManager.default.fileExists(atPath: bundled.path) {
                return bundled
            }
        }
        // Dev fallback when running from swift build directly
        let dev = URL(fileURLWithPath: "/Users/work/Code/Tools/atock/logos")
        if FileManager.default.fileExists(atPath: dev.path) {
            return dev
        }
        return nil
    }

    /// Menu bar template icon (0..6 filled bars) — macOS auto-tints for light/dark menu bars.
    static func menubarIcon(filled count: Int) -> NSImage? {
        let clamped = max(0, min(6, count))
        guard let base = resourceBase()?.appendingPathComponent("menubar") else { return nil }

        let img = NSImage(size: NSSize(width: 16, height: 16))
        var loaded = false
        for (suffix, px) in [("", 18), ("@2x", 36), ("@3x", 54)] {
            let url = base.appendingPathComponent("menubar-\(clamped)\(suffix).png")
            if let data = try? Data(contentsOf: url),
               let rep = NSBitmapImageRep(data: data) {
                rep.size = NSSize(width: 16, height: 16)
                _ = px
                img.addRepresentation(rep)
                loaded = true
            }
        }
        guard loaded else { return nil }
        img.isTemplate = true
        return img
    }

    /// Agent logo from `logos/agents/<name>.png` (512x512 RGBA).
    @MainActor
    private static var agentCache: [String: NSImage] = [:]

    @MainActor
    static func agentIcon(name: String?) -> NSImage? {
        guard let raw = name?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
              !raw.isEmpty
        else {
            return nil
        }
        if let cached = agentCache[raw] {
            return cached
        }
        guard let dir = resourceBase()?.appendingPathComponent("agents") else { return nil }
        let candidates = raw == "claude-code" ? ["claude-code", "claude"] : [raw]
        for cand in candidates {
            let url = dir.appendingPathComponent("\(cand).png")
            if let img = NSImage(contentsOf: url) {
                agentCache[raw] = img
                return img
            }
        }
        return nil
    }

    /// Rounded-square tile icon (0..6 filled bars) for the popover header / Now Playing artwork.
    static func tileImage(filled count: Int, dark: Bool) -> NSImage? {
        let clamped = max(0, min(6, count))
        let theme = dark ? "dark" : "light"
        guard let url = resourceBase()?
            .appendingPathComponent("states")
            .appendingPathComponent("tile-\(theme)-\(clamped).png")
        else {
            return nil
        }
        return NSImage(contentsOf: url)
    }
}
