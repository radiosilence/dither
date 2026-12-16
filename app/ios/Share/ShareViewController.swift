import ImageIO
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// "Share → dither" for pictures and videos, from Photos or any app that
/// shares them.
///
/// An extension gets a sliver of memory, so it sends nothing itself. While
/// the person says what the share is for, what it was handed is copied into
/// the app group, into a folder of its own under `Staging/`: a new album
/// (the default), with a title, and a caption for one thing or a
/// description for several; or one of their albums, listed with the session
/// the app leaves in the group (`session.json`), and a caption for one
/// thing. That goes beside the files as `.intent.json`, and the folder is
/// moved whole into `Inbox/`. The extension then opens the app at
/// `dither://shared/<folder>`, and the app sends it, showing the album and,
/// for one thing, the picture or video once it is up
/// (`app/gui/src/shared.rs`). Where the app cannot be opened it says to open
/// it. Files are copied as they are; the app converts what the server will
/// not take (a HEIC through ImageIO).
final class ShareViewController: UIViewController {
    static let group = "group.cc.blit.dither"

    private var model: ShareModel?

    override func viewDidLoad() {
        super.viewDidLoad()
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? [])
            .flatMap { $0.attachments ?? [] }
        let model = ShareModel(providers: providers)
        model.cancelled = { [weak self] in
            self?.extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
        }
        model.saved = { [weak self] name in self?.open(name) }
        model.closing = { [weak self] in self?.close() }
        self.model = model

        let host = UIHostingController(rootView: ShareView(model: model))
        addChild(host)
        host.view.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(host.view)
        NSLayoutConstraint.activate([
            host.view.topAnchor.constraint(equalTo: view.topAnchor),
            host.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            host.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])
        host.didMove(toParent: self)
        model.begin()
    }

    /// Opens the app at the share just saved, or says to open it.
    private func open(_ name: String) {
        Task {
            if let url = URL(string: "dither://shared/\(name)"), await openApp(url) {
                extensionContext?.completeRequest(returningItems: nil)
            } else {
                model?.say(model?.count == 1
                    ? "saved: open dither to send it." : "saved: open dither to send them.")
            }
        }
    }

    /// Closes once what was said has been read.
    private func close() {
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            extensionContext?.completeRequest(returningItems: nil)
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
}

/// What a share is becoming: the things handed over, being copied into the
/// app group meanwhile, and what the person asks of them.
@MainActor
@Observable
final class ShareModel {
    enum Kind: Hashable {
        case new
        case album
    }

    enum Albums {
        /// No session to list them with, and why.
        case signedOut(String)
        case loading
        case loaded([AlbumRow])
        case failed(String)
    }

    enum Phase: Equatable {
        case composing
        case saving
        case said(String)
    }

    /// The pictures and videos handed over.
    let count: Int
    let videos: Int
    var thumbnail: UIImage?
    var kind: Kind = .new
    var title = ""
    /// The one thing's caption, or a new album's description for several.
    var caption = ""
    var albums: Albums = .loading
    var chosen: AlbumRow?
    var phase: Phase = .composing

    @ObservationIgnored var cancelled: () -> Void = {}
    /// The share is in the inbox, under this folder name.
    @ObservationIgnored var saved: (String) -> Void = { _ in }
    /// Something was said, and the extension should close once read.
    @ObservationIgnored var closing: () -> Void = {}

    private let providers: [(NSItemProvider, UTType)]
    @ObservationIgnored private var staging: URL?
    @ObservationIgnored private var copying: Task<Int, Never>?

    init(providers: [NSItemProvider]) {
        let wanted = providers.compactMap { provider in
            Self.type(of: provider).map { (provider, $0) }
        }
        self.providers = wanted
        count = wanted.count
        videos = wanted.filter { $0.1.conforms(to: .movie) }.count
    }

    var signedIn: Bool {
        if case .signedOut = albums { return false }
        return true
    }

    var canSend: Bool {
        phase == .composing && count > 0 && (kind == .new || chosen != nil)
    }

    /// Starts copying, and listing the albums.
    func begin() {
        if count == 0 {
            return say("nothing here dither can send.")
        }
        let files = FileManager.default
        guard
            let group = files.containerURL(
                forSecurityApplicationGroupIdentifier: ShareViewController.group)
        else {
            return say("dither couldn't take these.")
        }
        let staging = group.appending(
            path: "Staging/\(UUID().uuidString)", directoryHint: .isDirectory)
        guard (try? files.createDirectory(at: staging, withIntermediateDirectories: true)) != nil
        else {
            return say("dither couldn't take these.")
        }
        self.staging = staging
        copying = Task { await copyAll(into: staging) }
        Task { await listAlbums(group: group) }
    }

    func say(_ message: String) {
        phase = .said(message)
        closing()
    }

    func cancel() {
        copying?.cancel()
        if let staging {
            try? FileManager.default.removeItem(at: staging)
        }
        cancelled()
    }

    /// Waits for the copies, then leaves the share and what was asked of it
    /// in the inbox, for the app.
    func send() {
        guard canSend, let staging else { return }
        phase = .saving
        let asked = intent()
        Task {
            let copied = await copying?.value ?? 0
            let files = FileManager.default
            guard copied > 0 else {
                try? files.removeItem(at: staging)
                return say("nothing here dither can send.")
            }
            let inbox = staging.deletingLastPathComponent().deletingLastPathComponent()
                .appending(path: "Inbox", directoryHint: .isDirectory)
            let share = inbox.appending(
                path: staging.lastPathComponent, directoryHint: .isDirectory)
            do {
                try JSONEncoder().encode(asked)
                    .write(to: staging.appending(path: ".intent.json"), options: .atomic)
                try files.createDirectory(at: inbox, withIntermediateDirectories: true)
                // Moved in whole, so the app never takes a share still being
                // copied or without what was asked of it.
                try files.moveItem(at: staging, to: share)
            } catch {
                try? files.removeItem(at: staging)
                return say("dither couldn't take these.")
            }
            // A running app hears this and sends the share even when it
            // cannot be opened.
            CFNotificationCenterPostNotification(
                CFNotificationCenterGetDarwinNotifyCenter(),
                CFNotificationName("cc.blit.dither.shared" as CFString), nil, nil, true)
            saved(share.lastPathComponent)
        }
    }

    /// What `app/gui/src/shared.rs` reads as `Intent`.
    private func intent() -> Intent {
        let words = caption.trimmingCharacters(in: .whitespacesAndNewlines)
        let one = count == 1 ? words : nil
        switch kind {
        case .album:
            return Intent(
                kind: "album", id: chosen?.id, uploads: chosen?.uploads, caption: one)
        case .new:
            return Intent(
                kind: "new",
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                description: count > 1 ? words : nil, caption: one)
        }
    }

    private func copyAll(into folder: URL) async -> Int {
        var copied = 0
        for (index, (provider, type)) in providers.enumerated() {
            if Task.isCancelled { break }
            guard let file = await save(provider, as: type, into: folder, index: index) else {
                continue
            }
            copied += 1
            if thumbnail == nil, type.conforms(to: .image) {
                thumbnail = await Self.thumbnail(of: file)
            }
        }
        return copied
    }

    /// A video or a picture, copied as it is under its own name; a second of
    /// one name is kept beside the first.
    private func save(
        _ provider: NSItemProvider, as type: UTType, into folder: URL, index: Int
    ) async -> URL? {
        await withCheckedContinuation { done in
            _ = provider.loadFileRepresentation(for: type, openInPlace: false) { url, _, _ in
                // The file is only there for the length of this handler.
                guard let url else { return done.resume(returning: nil) }
                let name = url.lastPathComponent
                    .replacingOccurrences(of: "\n", with: " ")
                    .replacingOccurrences(of: "\r", with: " ")
                var dest = folder.appending(path: name)
                if FileManager.default.fileExists(atPath: dest.path) {
                    dest = folder.appending(path: "\(index) \(name)")
                }
                let copied = (try? FileManager.default.copyItem(at: url, to: dest)) != nil
                done.resume(returning: copied ? dest : nil)
            }
        }
    }

    private static func type(of provider: NSItemProvider) -> UTType? {
        let types = provider.registeredContentTypes
        return types.first(where: { $0.conforms(to: .movie) })
            ?? types.first(where: { $0.conforms(to: .image) })
    }

    /// A small picture of `file`, made off the main thread from as little
    /// of it as ImageIO needs.
    private static func thumbnail(of file: URL) async -> UIImage? {
        await Task.detached(priority: .userInitiated) { () -> UIImage? in
            guard let source = CGImageSourceCreateWithURL(file as CFURL, nil) else { return nil }
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 240,
            ]
            guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
            else { return nil }
            return UIImage(cgImage: image)
        }.value
    }

    /// The account's albums, newest first, as the app's session reads them.
    private func listAlbums(group: URL) async {
        guard
            let data = try? Data(contentsOf: group.appending(path: "session.json")),
            let session = try? JSONDecoder().decode(Session.self, from: data)
        else {
            albums = .signedOut("sign in to dither to add to an album.")
            return
        }
        guard let url = session.url(session.albums) else {
            albums = .failed("dither's session is not one this can use.")
            return
        }
        var request = URLRequest(url: url, timeoutInterval: 20)
        request.setValue("Bearer \(session.token)", forHTTPHeaderField: "Authorization")
        request.setValue("1", forHTTPHeaderField: "x-dither")
        do {
            let (body, response) = try await URLSession.shared.data(
                for: request, delegate: NoRedirects())
            switch (response as? HTTPURLResponse)?.statusCode {
            case 200:
                albums = .loaded(try JSONDecoder().decode(AlbumList.self, from: body).albums)
            case 401:
                albums = .failed("sign in to dither again to add to an album.")
            case let status:
                albums = .failed("dither answered \(status.map { String($0) } ?? "nothing").")
            }
        } catch {
            albums = .failed("couldn't reach dither.")
        }
    }
}

/// What the extension leaves for the app beside a share.
struct Intent: Encodable {
    var kind: String
    var title: String?
    var description: String?
    var id: String?
    var uploads: String?
    var caption: String?
}

/// The app's session, as it hands it over (`shared::Handover`).
struct Session: Decodable {
    var server: String
    var token: String
    var albums: String

    /// `path` on the server, and never anywhere else, since the token goes
    /// with it.
    func url(_ path: String) -> URL? {
        guard
            path.hasPrefix("/"), !path.hasPrefix("//"),
            let base = URL(string: server), let host = base.host(),
            let url = URL(string: path, relativeTo: base)?.absoluteURL,
            url.host() == host, url.scheme == base.scheme
        else {
            return nil
        }
        return url
    }
}

struct AlbumList: Decodable {
    var albums: [AlbumRow]
}

struct AlbumRow: Decodable, Identifiable, Hashable {
    var id: String
    var title: String
    var uploads: String
    var count: Int
}

/// Refuses redirects, as the app does: dither's API answers with none, and
/// one would carry the token somewhere else.
final class NoRedirects: NSObject, URLSessionTaskDelegate, Sendable {
    func urlSession(
        _ session: URLSession, task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest
    ) async -> URLRequest? {
        nil
    }
}

/// kōan's look: monospaced, square, flat, lowercase, the mint accent.
enum Theme {
    static let mint = Color(
        UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(red: 0x7D / 255, green: 0xD3 / 255, blue: 0xA7 / 255, alpha: 1)
                : UIColor(red: 0x1F / 255, green: 0x7A / 255, blue: 0x50 / 255, alpha: 1)
        })
    static let onMint = Color(
        UIColor { traits in traits.userInterfaceStyle == .dark ? .black : .white })
    static let line = Color(UIColor.separator)

    static func font(_ style: Font.TextStyle) -> Font {
        .system(style, design: .monospaced)
    }
}

/// A square button, filled for the one that goes ahead.
struct SquareButton: ButtonStyle {
    var filled = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Theme.font(.body))
            .lineLimit(1)
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity)
            .foregroundStyle(filled ? Theme.onMint : Theme.mint)
            .background(filled ? Theme.mint : Color.clear)
            .overlay(Rectangle().stroke(Theme.mint, lineWidth: 1))
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

struct ShareView: View {
    @Bindable var model: ShareModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                header
                switch model.phase {
                case .said(let message):
                    Text(message)
                case .composing, .saving:
                    form
                }
            }
            .padding(20)
        }
        .scrollDismissesKeyboard(.interactively)
        .font(Theme.font(.body))
        .tint(Theme.mint)
        .background(Color(UIColor.systemBackground))
    }

    private var header: some View {
        HStack(spacing: 14) {
            ZStack {
                Rectangle().fill(Color(UIColor.secondarySystemBackground))
                if let thumbnail = model.thumbnail {
                    Image(uiImage: thumbnail).resizable().scaledToFill()
                } else {
                    Image(systemName: model.videos == model.count && model.count > 0
                        ? "video" : "photo")
                        .foregroundStyle(.secondary)
                }
            }
            .frame(width: 56, height: 56)
            .clipped()
            VStack(alignment: .leading, spacing: 4) {
                Text("dither").foregroundStyle(Theme.mint)
                Text(summary).font(Theme.font(.footnote)).foregroundStyle(.secondary)
            }
        }
    }

    private var summary: String {
        let pictures = model.count - model.videos
        var parts: [String] = []
        if pictures > 0 { parts.append(pictures == 1 ? "1 picture" : "\(pictures) pictures") }
        if model.videos > 0 { parts.append(model.videos == 1 ? "1 video" : "\(model.videos) videos") }
        return parts.isEmpty ? "nothing to send" : parts.joined(separator: ", ")
    }

    private var sendLabel: String {
        model.phase == .saving ? "saving…" : "send"
    }

    @ViewBuilder
    private var form: some View {
        HStack(spacing: 0) {
            Button("new album") { model.kind = .new }
                .buttonStyle(SquareButton(filled: model.kind == .new))
            Button("add to album") { model.kind = .album }
                .buttonStyle(SquareButton(filled: model.kind == .album))
                .disabled(!model.signedIn)
                .opacity(model.signedIn ? 1 : 0.4)
        }
        if case .signedOut(let why) = model.albums {
            note(why)
        }
        switch model.kind {
        case .new:
            field("title") {
                TextField("", text: $model.title, prompt: Text("untitled"))
            }
            field(model.count == 1 ? "caption" : "description") {
                TextField("", text: $model.caption, prompt: Text("markdown"), axis: .vertical)
                    .lineLimit(3...8)
            }
        case .album:
            albums
            if model.count == 1 {
                field("caption") {
                    TextField("", text: $model.caption, prompt: Text("markdown"), axis: .vertical)
                        .lineLimit(3...8)
                }
            }
        }
        HStack(spacing: 12) {
            Button("cancel") { model.cancel() }
                .buttonStyle(SquareButton())
                .disabled(model.phase == .saving)
            Button(sendLabel) { model.send() }
                .buttonStyle(SquareButton(filled: true))
                .disabled(!model.canSend)
                .opacity(model.canSend || model.phase == .saving ? 1 : 0.4)
        }
        .padding(.top, 4)
    }

    @ViewBuilder
    private var albums: some View {
        switch model.albums {
        case .signedOut:
            EmptyView()
        case .loading:
            ProgressView().frame(maxWidth: .infinity)
        case .failed(let why):
            note(why)
        case .loaded(let albums) where albums.isEmpty:
            note("no albums yet.")
        case .loaded(let albums):
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(albums) { album in
                        Button {
                            model.chosen = album
                        } label: {
                            HStack {
                                Text(album.title.isEmpty ? "untitled" : album.title)
                                    .lineLimit(1)
                                Spacer()
                                Text("\(album.count)").foregroundStyle(.secondary)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                            .foregroundStyle(model.chosen == album ? Theme.onMint : Color.primary)
                            .background(model.chosen == album ? Theme.mint : Color.clear)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        Rectangle().fill(Theme.line).frame(height: 1)
                    }
                }
            }
            .frame(maxHeight: 260)
            .overlay(Rectangle().stroke(Theme.line, lineWidth: 1))
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(Theme.font(.footnote)).foregroundStyle(.secondary)
    }

    private func field<Input: View>(
        _ label: String, @ViewBuilder input: () -> Input
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label).font(Theme.font(.footnote)).foregroundStyle(.secondary)
            input()
                .textFieldStyle(.plain)
                .padding(10)
                .overlay(Rectangle().stroke(Theme.line, lineWidth: 1))
        }
    }
}
