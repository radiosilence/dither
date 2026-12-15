import UIKit
import UniformTypeIdentifiers

/// "Share → dither" for pictures and videos, from Photos or any app that
/// shares them.
///
/// An extension gets a sliver of memory and no session, so it sends nothing
/// itself. What it is handed goes into the app group's inbox, one folder per
/// share, and the app makes an album of it the next time it comes to the
/// front signed in (`app/gui/src/shared.rs`). An extension may not open its
/// app, so it says to. Files are copied as they are; the app converts what
/// the server will not take (a HEIC through ImageIO).
final class ShareViewController: UIViewController {
    static let group = "group.cc.blit.dither"

    private let label = UILabel()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        label.text = "saving…"
        label.font = .monospacedSystemFont(ofSize: 17, weight: .regular)
        label.numberOfLines = 0
        label.textAlignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            label.leadingAnchor.constraint(
                greaterThanOrEqualTo: view.leadingAnchor, constant: 24),
        ])
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        Task { await take() }
    }

    private func take() async {
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? [])
            .flatMap { $0.attachments ?? [] }
        let files = FileManager.default
        guard
            let inbox = files
                .containerURL(forSecurityApplicationGroupIdentifier: Self.group)?
                .appending(path: "Inbox", directoryHint: .isDirectory),
            (try? files.createDirectory(at: inbox, withIntermediateDirectories: true)) != nil
        else {
            return finish("dither couldn't take these.")
        }
        // Written beside the inbox and moved in whole, so the app never takes
        // a share still being copied.
        let staging = inbox.deletingLastPathComponent()
            .appending(path: "Staging/\(UUID().uuidString)", directoryHint: .isDirectory)
        guard (try? files.createDirectory(at: staging, withIntermediateDirectories: true)) != nil
        else {
            return finish("dither couldn't take these.")
        }

        var saved = 0
        for (n, provider) in providers.enumerated() {
            if await save(provider, into: staging, index: n) { saved += 1 }
        }
        if saved == 0 {
            try? files.removeItem(at: staging)
            return finish("nothing here dither can send.")
        }
        let share = inbox.appending(path: staging.lastPathComponent, directoryHint: .isDirectory)
        guard (try? files.moveItem(at: staging, to: share)) != nil else {
            try? files.removeItem(at: staging)
            return finish("dither couldn't take these.")
        }
        // A running app hears this and sends the share at once; otherwise it
        // is sent when dither next opens.
        CFNotificationCenterPostNotification(
            CFNotificationCenterGetDarwinNotifyCenter(),
            CFNotificationName("cc.blit.dither.shared" as CFString), nil, nil, true)
        finish(saved == 1 ? "saved: open dither to send it." : "saved: open dither to send them.")
    }

    /// A video or a picture, copied as it is under its own name; a second of
    /// one name is kept beside the first.
    private func save(_ provider: NSItemProvider, into folder: URL, index: Int) async -> Bool {
        let types = provider.registeredContentTypes
        guard
            let type = types.first(where: { $0.conforms(to: .movie) })
                ?? types.first(where: { $0.conforms(to: .image) })
        else {
            return false
        }
        return await withCheckedContinuation { done in
            _ = provider.loadFileRepresentation(for: type, openInPlace: false) { url, _, _ in
                // The file is only there for the length of this handler.
                guard let url else { return done.resume(returning: false) }
                let name = url.lastPathComponent
                    .replacingOccurrences(of: "\n", with: " ")
                    .replacingOccurrences(of: "\r", with: " ")
                var dest = folder.appending(path: name)
                if FileManager.default.fileExists(atPath: dest.path) {
                    dest = folder.appending(path: "\(index) \(name)")
                }
                done.resume(returning: (try? FileManager.default.copyItem(at: url, to: dest)) != nil)
            }
        }
    }

    private func finish(_ message: String) {
        label.text = message
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            extensionContext?.completeRequest(returningItems: nil)
        }
    }
}
