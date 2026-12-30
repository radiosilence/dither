// dither's iOS entry: GPUI owns the application delegate and the run loop,
// so all there is to do is hand over to the Rust library
// (`dither_gui_main` in app/gui/src/lib.rs), which does not return. The Rust
// functions called here are declared in Bridge.h.
//
// It also holds what Rust asks of UIKit that GPUI does not offer: Apple's
// Photos picker, for choosing what to upload (`gui::photos`); the share
// sheet, for posting a picture, video or album elsewhere (`gui::share_out`);
// the sheet a browser signs the app in from (`gui::browser`); and the
// background task that keeps uploads going when the app leaves the front
// (`gui::sending::keep_running`).

import AuthenticationServices
import PhotosUI
import UIKit
import UniformTypeIdentifiers

/// The paths copied out of Photos, and how many could not be, from the item
/// providers' queues.
private final class Copies: @unchecked Sendable {
    private let lock = NSLock()
    private var paths: [(Int, String)] = []
    private var failures: UInt32 = 0

    func add(_ index: Int, _ path: String) {
        lock.lock()
        paths.append((index, path))
        lock.unlock()
    }

    func fail() {
        lock.lock()
        failures += 1
        lock.unlock()
    }

    var failed: UInt32 {
        lock.lock()
        defer { lock.unlock() }
        return failures
    }

    /// One a line, in the order they were chosen.
    func joined() -> String {
        lock.lock()
        defer { lock.unlock() }
        return paths.sorted { $0.0 < $1.0 }.map(\.1).joined(separator: "\n")
    }
}

/// The controller in front, to present over.
@MainActor
private func topController() -> UIViewController? {
    let windows = UIApplication.shared.connectedScenes
        .compactMap { $0 as? UIWindowScene }
        .flatMap(\.windows)
    var top = (windows.first { $0.isKeyWindow } ?? windows.first)?.rootViewController
    while let presented = top?.presentedViewController {
        top = presented
    }
    return top
}

/// Apple's Photos picker. It runs outside the app, so it asks for no access
/// to the library. In its compatible mode it hands over a HEIC photo as a
/// JPEG and an HEVC video as H.264; asked for originals, it hands over what
/// was recorded. Each choice is copied into
/// `tmp/dither-picked`, since the system deletes its own file when the
/// handler returns, and the paths go back to Rust in one call.
@MainActor
private final class PhotoPicker: NSObject {
    static let shared = PhotoPicker()

    func present(originals: Bool) {
        self.originals = originals
        var configuration = PHPickerConfiguration()
        configuration.selectionLimit = 0
        configuration.filter = .any(of: [.images, .videos])
        configuration.preferredAssetRepresentationMode = originals ? .current : .compatible
        configuration.selection = .ordered
        let picker = PHPickerViewController(configuration: configuration)
        picker.delegate = self
        guard let top = topController() else {
            dither_photos_picked(nil, 0)
            return
        }
        top.present(picker, animated: true)
    }

    /// Whether the picker on screen hands over originals.
    private var originals = true

    /// What to ask a provider for: a video as a movie, a picture as its raw
    /// where originals are wanted, else as whatever image it is, a JPEG first
    /// where copies are.
    private func type(of provider: NSItemProvider) -> UTType? {
        [UTType.movie, originals ? .rawImage : .jpeg, .image].first {
            provider.hasItemConformingToTypeIdentifier($0.identifier)
        }
    }
}

// UIKit calls the delegate on the main thread.
extension PhotoPicker: @preconcurrency PHPickerViewControllerDelegate {
    func picker(
        _ picker: PHPickerViewController,
        didFinishPicking results: [PHPickerResult]
    ) {
        let providers = results.map(\.itemProvider)
        picker.dismiss(animated: true)
        if !providers.isEmpty {
            dither_photos_loading(UInt32(providers.count))
        }
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("dither-picked", isDirectory: true)
        let copies = Copies()
        let group = DispatchGroup()
        for (index, provider) in providers.enumerated() {
            guard let type = type(of: provider) else {
                copies.fail()
                continue
            }
            group.enter()
            provider.loadFileRepresentation(forTypeIdentifier: type.identifier) { url, _ in
                defer { group.leave() }
                guard let url else {
                    copies.fail()
                    return
                }
                let into = folder.appendingPathComponent(UUID().uuidString, isDirectory: true)
                let name = url.lastPathComponent
                    .replacingOccurrences(of: "\n", with: " ")
                    .replacingOccurrences(of: "\r", with: " ")
                let to = into.appendingPathComponent(name)
                do {
                    try FileManager.default.createDirectory(
                        at: into, withIntermediateDirectories: true)
                    try FileManager.default.copyItem(at: url, to: to)
                    copies.add(index, to.path)
                } catch {
                    copies.fail()
                    NSLog("dither: couldn't copy a chosen item: \(error)")
                }
            }
        }
        group.notify(queue: .main) {
            copies.joined().withCString { dither_photos_picked($0, copies.failed) }
        }
    }
}

/// Shows the Photos picker, handing over originals with `originals`; called
/// by Rust on the main thread.
@_cdecl("dither_pick_photos")
func ditherPickPhotos(_ originals: Bool) {
    MainActor.assumeIsolated {
        PhotoPicker.shared.present(originals: originals)
    }
}

/// The system's share sheet with `link`, a page's address, and `file`, a
/// copy of the picture or video made to be shared, whichever there are: an app
/// that posts links (Narwhal) takes the address, and one that posts media
/// (WhatsApp) the file, as real media. The file is handed over by its URL so
/// it is streamed, and its folder is deleted once the sheet is done with it.
/// Called by Rust on the main thread.
@_cdecl("dither_share")
func ditherShare(_ link: UnsafePointer<CChar>?, _ file: UnsafePointer<CChar>?) {
    let link = link.flatMap { URL(string: String(cString: $0)) }
    let file = file.map { URL(fileURLWithPath: String(cString: $0)) }
    MainActor.assumeIsolated {
        var items: [Any] = []
        if let link {
            items.append(link)
        }
        if let file {
            items.append(file)
        }
        let done: @Sendable () -> Void = {
            if let file {
                try? FileManager.default.removeItem(at: file.deletingLastPathComponent())
            }
        }
        guard !items.isEmpty, let top = topController() else {
            return done()
        }
        let sheet = UIActivityViewController(activityItems: items, applicationActivities: nil)
        sheet.completionWithItemsHandler = { _, _, _, _ in done() }
        if let popover = sheet.popoverPresentationController {
            // On an iPad it stands over the middle of the window.
            popover.sourceView = top.view
            popover.sourceRect = CGRect(
                x: top.view.bounds.midX, y: top.view.bounds.midY, width: 1, height: 1)
            popover.permittedArrowDirections = []
        }
        top.present(sheet, animated: true)
    }
}

/// Signing in on the server's own page, in the system's sheet: Safari with its
/// cookies and passwords, which the app sees nothing of but the address it is
/// sent back to.
@MainActor
private final class SignIn: NSObject, ASWebAuthenticationPresentationContextProviding {
    /// The one under way, held until it answers.
    private static var current: SignIn?

    private let window: UIWindow
    private var session: ASWebAuthenticationSession?

    private init(over window: UIWindow) {
        self.window = window
    }

    static func start(_ page: URL) {
        guard let window = topController()?.view.window else {
            return finish(nil, "the browser couldn't be opened")
        }
        let signIn = SignIn(over: window)
        let session = ASWebAuthenticationSession(url: page, callback: .customScheme("dither")) {
            // Not always called on the main thread.
            @Sendable address, error in
            let cancelled = (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin
            let problem = cancelled ? nil : error?.localizedDescription
            DispatchQueue.main.async {
                MainActor.assumeIsolated { finish(address, problem) }
            }
        }
        session.presentationContextProvider = signIn
        signIn.session = session
        current = signIn
        if !session.start() {
            finish(nil, "the browser couldn't be opened")
        }
    }

    private static func finish(_ address: URL?, _ problem: String?) {
        current = nil
        dither_signed_in(address?.absoluteString, problem)
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        window
    }
}

/// Shows `page` for someone to sign the app in; called by Rust on the main
/// thread.
@_cdecl("dither_sign_in")
func ditherSignIn(_ page: UnsafePointer<CChar>) {
    guard let page = URL(string: String(cString: page)) else {
        return dither_signed_in(nil, "the server's address couldn't be opened")
    }
    MainActor.assumeIsolated { SignIn.start(page) }
}

/// The background task held while anything is being sent, so leaving the
/// app does not stop an upload at once. The system ends it after a while,
/// and the uploads go on when the app is next in front.
@MainActor
private final class Uploading {
    static let shared = Uploading()

    private var task: UIBackgroundTaskIdentifier = .invalid

    func begin() {
        guard task == .invalid else { return }
        task = UIApplication.shared.beginBackgroundTask(withName: "dither uploads") {
            MainActor.assumeIsolated { Uploading.shared.end() }
        }
    }

    func end() {
        guard task != .invalid else { return }
        UIApplication.shared.endBackgroundTask(task)
        task = .invalid
    }
}

/// Something is being sent; called by Rust on the main thread.
@_cdecl("dither_uploads_begin")
func ditherUploadsBegin() {
    MainActor.assumeIsolated { Uploading.shared.begin() }
}

/// Nothing is being sent any more; called by Rust on the main thread.
@_cdecl("dither_uploads_end")
func ditherUploadsEnd() {
    MainActor.assumeIsolated { Uploading.shared.end() }
}

/// The app group "Share → dither" leaves its shares in (`Share/`). Only the
/// system knows where its container is, so it is found here and handed to
/// Rust, which sends the shares and opens its compose screen on them
/// (`app/gui/src/shared.rs`); the extension's notification that one arrived
/// is passed on as it comes. It opens the app at `dither://shared/<share>`
/// (Info.plist's URL type), which GPUI hands to Rust.
if let container = FileManager.default.containerURL(
    forSecurityApplicationGroupIdentifier: "group.cc.blit.dither")
{
    setenv("DITHER_SHARE_GROUP", container.path, 1)
    CFNotificationCenterAddObserver(
        CFNotificationCenterGetDarwinNotifyCenter(), nil,
        { _, _, _, _, _ in dither_share_arrived() },
        "cc.blit.dither.shared" as CFString, nil, .deliverImmediately)
}

dither_gui_main()
