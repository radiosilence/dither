import UIKit
import UniformTypeIdentifiers

/// "Share → dither" for pictures and videos, from Photos or any app that
/// shares them.
///
/// An extension gets a sliver of memory and no session, so it sends nothing
/// and asks nothing: it copies what it is handed into the app group, into a
/// folder of its own under `Staging/` moved whole into `Inbox/`, and opens
/// the app at `dither://shared/<folder>`. The app starts sending at once
/// and opens its compose screen on the share, where the person titles,
/// captions and curates it and posts (`app/gui/src/shared.rs`). Where the
/// app cannot be opened it says to open it, and a running app is told with
/// a Darwin notification. Files are copied as they are; the app converts
/// what the server will not take (a HEIC through ImageIO).
final class ShareViewController: UIViewController {
    static let group = "group.cc.blit.dither"

    private let label = UILabel()
    private let spinner = UIActivityIndicatorView(style: .medium)

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        label.text = "opening dither…"
        label.font = .monospacedSystemFont(ofSize: 17, weight: .regular)
        label.numberOfLines = 0
        label.textAlignment = .center
        spinner.startAnimating()
        let stack = UIStackView(arrangedSubviews: [spinner, label])
        stack.axis = .vertical
        stack.spacing = 16
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            stack.leadingAnchor.constraint(
                greaterThanOrEqualTo: view.leadingAnchor, constant: 24),
        ])
    }

    /// Whether the share has been taken: a view can appear more than once.
    private var started = false

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        guard !started else { return }
        started = true
        Task { await take() }
    }

    private func take() async {
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? [])
            .flatMap { $0.attachments ?? [] }
        let files = FileManager.default
        guard
            let group = files.containerURL(
                forSecurityApplicationGroupIdentifier: Self.group)
        else {
            return finish("dither couldn't take these.")
        }
        let inbox = group.appending(path: "Inbox", directoryHint: .isDirectory)
        // Written beside the inbox and moved in whole, so the app never takes
        // a share still being copied.
        let staging = group.appending(
            path: "Staging/\(UUID().uuidString)", directoryHint: .isDirectory)
        guard
            (try? files.createDirectory(at: inbox, withIntermediateDirectories: true)) != nil,
            (try? files.createDirectory(at: staging, withIntermediateDirectories: true)) != nil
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
        // A running app hears this and takes the share even when it cannot
        // be opened.
        CFNotificationCenterPostNotification(
            CFNotificationCenterGetDarwinNotifyCenter(),
            CFNotificationName("cc.blit.dither.shared" as CFString), nil, nil, true)
        if let url = URL(string: "dither://shared/\(share.lastPathComponent)"),
            await openApp(url)
        {
            extensionContext?.completeRequest(returningItems: nil)
            return
        }
        finish(saved == 1 ? "saved: open dither to post it." : "saved: open dither to post them.")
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

    /// Opens `url` through the application object up the responder chain,
    /// since an extension has no `UIApplication.shared`. False when there
    /// is none, or the system would not open it.
    private func openApp(_ url: URL) async -> Bool {
        var responder: UIResponder? = self
        while let next = responder {
            if let application = next as? UIApplication {
                return await withCheckedContinuation { done in
                    Self.openURL(url, with: application) { done.resume(returning: $0) }
                }
            }
            responder = next.next
        }
        return false
    }

    /// `open(_:options:completionHandler:)`, which the SDK marks unavailable
    /// to extensions, so it is looked up at run time; `then` hears whether
    /// it opened.
    private static func openURL(
        _ url: URL, with application: UIApplication,
        then: @escaping @Sendable (Bool) -> Void
    ) {
        let selector = NSSelectorFromString("openURL:options:completionHandler:")
        guard application.responds(to: selector), let method = application.method(for: selector)
        else {
            return then(false)
        }
        typealias Open = @convention(c) (
            AnyObject, Selector, NSURL, NSDictionary, @convention(block) (Bool) -> Void
        ) -> Void
        let opened: @convention(block) (Bool) -> Void = { then($0) }
        unsafeBitCast(method, to: Open.self)(application, selector, url as NSURL, NSDictionary(), opened)
    }

    private func finish(_ message: String) {
        spinner.stopAnimating()
        spinner.isHidden = true
        label.text = message
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            extensionContext?.completeRequest(returningItems: nil)
        }
    }
}
