// Finder and Launch Services deliver URLs as Apple events instead of argv.
// Keep this adapter separate so the main executable can still run headless.
import AppKit

@MainActor
final class Review: NSObject, NSApplicationDelegate {
    private var opening = false

    private func fail(_ explanation: String) {
        let alert = NSAlert()
        alert.messageText = "Could not review the link"
        alert.informativeText = explanation
        alert.runModal()
        NSApp.terminate(nil)
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        guard !opening else { return }
        opening = true
        guard urls.count == 1, let url = urls.first else {
            fail("Choose one web link at a time.")
            return
        }
        let args: [String]
        if url.isFileURL && ["url", "webloc", "txt"].contains(url.pathExtension.lowercased()) {
            args = ["--review-file", url.path]
        } else if url.scheme?.lowercased() == "drift" {
            args = ["--open", url.absoluteString]
        } else {
            fail("Choose a Drift link, web shortcut or single-link text file.")
            return
        }
        let target = Bundle.main.bundleURL.deletingLastPathComponent().appendingPathComponent("Drift.app")
        guard Bundle(url: target)?.bundleIdentifier == "io.github.hassanraza_ai.Drift" else {
            fail("Install Review Link in Drift and Drift in the same Applications folder.")
            return
        }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.arguments = args
        // A running instance receives the request through the same-user socket.
        configuration.createsNewApplicationInstance = true
        NSWorkspace.shared.openApplication(at: target, configuration: configuration) { _, error in
            DispatchQueue.main.async {
                if error != nil {
                    self.fail("Unable to open Drift.")
                } else {
                    NSApp.terminate(nil)
                }
            }
        }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard !opening else { return }
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        panel.prompt = "Review"
        if panel.runModal() == .OK {
            application(NSApp, open: panel.urls)
        } else {
            NSApp.terminate(nil)
        }
    }
}

@main
struct ReviewApplication {
    @MainActor
    static func main() {
        let app = NSApplication.shared
        let reviewer = Review()
        app.delegate = reviewer
        withExtendedLifetime(reviewer) {
            app.run()
        }
    }
}
