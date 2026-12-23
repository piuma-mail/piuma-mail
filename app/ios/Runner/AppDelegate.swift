import AuthenticationServices
import BackgroundTasks
import Darwin
import Flutter
import SwiftUI
import UIKit
import UserNotifications
#if canImport(Translation)
  import Translation
#endif
#if canImport(FoundationModels)
  import FoundationModels
#endif

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  private let webSignIn = WebSignIn()

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    Shell.sweepArrivals()
    BackgroundRefresh.register()
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "OnDeviceModel") {
      OnDeviceModel.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "SavedFiles") {
      SavedFiles.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "Translate") {
      Translate.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DeviceName") {
      DeviceName.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "WebSignIn") {
      webSignIn.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "BootClock") {
      BootClock.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "Shell") {
      Shell.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "UnreadBadge") {
      UnreadBadge.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "ClipboardImage") {
      ClipboardImage.listen(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "BackgroundRefresh") {
      BackgroundRefresh.listen(registrar.messenger())
    }
  }
}

/// The active key window, for sheets and alerts.
private func activeKeyWindow() -> UIWindow? {
  let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
  let active = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
  return active?.windows.first(where: \.isKeyWindow) ?? active?.windows.first
}

/// The topmost presented view controller in the active window.
private func topViewController() -> UIViewController? {
  var top = activeKeyWindow()?.rootViewController
  while let shown = top?.presentedViewController { top = shown }
  return top
}

/// The provider's sign-in page, in the system's own sheet
/// (`ASWebAuthenticationSession`, over the "piuma/oauth" channel): the
/// person's browser with its logins and passkeys, never a web view of the
/// app's own.
final class WebSignIn: NSObject, ASWebAuthenticationPresentationContextProviding {
  private var session: ASWebAuthenticationSession?
  /// The Dart call waiting for the callback address, or for the sheet to
  /// close: answered once, then nil.
  private var answer: FlutterResult?
  /// Tells the sheet on screen from one already closed or replaced.
  private var number = 0

  func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/oauth", binaryMessenger: messenger)
    channel.setMethodCallHandler { [weak self] call, result in
      switch call.method {
      case "authenticate":
        let args = call.arguments as? [String: Any]
        guard let self,
          let address = args?["url"] as? String, let url = URL(string: address),
          url.scheme?.lowercased() == "https",
          let scheme = args?["callbackScheme"] as? String, !scheme.isEmpty
        else {
          result(FlutterError(code: "arguments", message: "not a sign-in page", details: nil))
          return
        }
        DispatchQueue.main.async { self.start(url, scheme, result) }
      case "cancel":
        DispatchQueue.main.async {
          self?.close()
          result(nil)
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }

  private func start(_ url: URL, _ scheme: String, _ result: @escaping FlutterResult) {
    close()
    let mine = number
    let session = ASWebAuthenticationSession(url: url, callbackURLScheme: scheme) {
      [weak self] address, error in
      DispatchQueue.main.async {
        guard let self, self.number == mine else { return }
        if let address {
          self.finish(address.absoluteString)
        } else if (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin {
          self.finish(Self.cancelled)
        } else {
          self.finish(
            FlutterError(code: "failed", message: error?.localizedDescription, details: nil))
        }
      }
    }
    session.presentationContextProvider = self
    // The browser's own session: someone already signed in there, or with
    // a passkey, doesn't start over.
    session.prefersEphemeralWebBrowserSession = false
    self.session = session
    answer = result
    if !session.start() {
      finish(FlutterError(code: "failed", message: "the sign-in page did not open", details: nil))
    }
  }

  /// Closes the sheet on screen, if any, telling who waits for it.
  private func close() {
    let open = session
    finish(Self.cancelled)
    open?.cancel()
  }

  private func finish(_ value: Any?) {
    number += 1
    session = nil
    let answer = self.answer
    self.answer = nil
    answer?(value)
  }

  private static var cancelled: FlutterError {
    FlutterError(code: "cancelled", message: nil, details: nil)
  }

  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    return activeKeyWindow() ?? ASPresentationAnchor()
  }
}

/// The clock App Lock's wrong-PIN wait runs on (`lock_platform.dart`, over
/// the "piuma/boot_clock" channel): it counts through sleep and nobody can
/// set it.
enum BootClock {
  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/boot_clock", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard call.method == "clock" else {
        result(FlutterMethodNotImplemented)
        return
      }
      // CLOCK_MONOTONIC_RAW goes on while the device sleeps, as Linux's
      // CLOCK_BOOTTIME does; CLOCK_UPTIME_RAW and systemUptime stop.
      let now = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW)
      guard now > 0, let id = bootId() else {
        result(nil)
        return
      }
      result(["bootId": id, "uptimeMs": Int64(now / 1_000_000)])
    }
  }

  /// Different after every boot, the same through sleep: the kernel's
  /// boot session. Should it not be readable, the time of the boot, which
  /// iOS moves along when the clock is changed: the id then changes too,
  /// and the wait starts over in full, never shorter.
  private static func bootId() -> String? {
    var size = 0
    if sysctlbyname("kern.bootsessionuuid", nil, &size, nil, 0) == 0, size > 0 {
      var text = [CChar](repeating: 0, count: size + 1)
      if sysctlbyname("kern.bootsessionuuid", &text, &size, nil, 0) == 0 {
        let id = String(cString: text)
        if !id.isEmpty { return id }
      }
    }
    var boot = timeval()
    size = MemoryLayout<timeval>.stride
    var name = [CTL_KERN, KERN_BOOTTIME]
    guard sysctl(&name, 2, &boot, &size, nil, 0) == 0, boot.tv_sec > 0 else { return nil }
    return String(boot.tv_sec)
  }
}

/// Links and `.eml` files the system opens with Piuma (`lib/outside/` in
/// Dart, over the "piuma/shell" channel). Arrivals that come before Dart
/// listens wait here.
enum Shell {
  private static var channel: FlutterMethodChannel?
  private static var ready = false
  private static var waiting: [[String]] = []

  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/shell", binaryMessenger: messenger)
    Shell.channel = channel
    channel.setMethodCallHandler { call, result in
      switch call.method {
      case "ready":
        DispatchQueue.main.async {
          ready = true
          let all = waiting
          waiting.removeAll()
          for words in all { send(words) }
          result(nil)
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }

  static func open(_ urls: [URL]) {
    let words: [String] = urls.prefix(64).compactMap { url in
      if url.scheme?.lowercased() == "mailto" { return url.absoluteString }
      if url.isFileURL { return copyEml(url) }
      return nil
    }
    if words.isEmpty { return }
    DispatchQueue.main.async {
      if ready {
        send(words)
      } else if waiting.count < 16 {
        waiting.append(words)
      }
    }
  }

  /// Matches `piuma_core::eml::EML_MAX` (50 MiB).
  private static let maxEmlBytes: Int64 = 50 * 1024 * 1024

  /// Removes temporary `.eml` copies left in `tmp/arrivals/` by earlier runs.
  /// Lists existing entries synchronously at launch (before `SceneDelegate`
  /// handles any incoming URLs for this run) and deletes them off the main thread.
  static func sweepArrivals() {
    let fm = FileManager.default
    let root = fm.temporaryDirectory.appendingPathComponent("arrivals", isDirectory: true)
    guard let stale = try? fm.contentsOfDirectory(at: root, includingPropertiesForKeys: nil),
      !stale.isEmpty
    else { return }
    DispatchQueue.global(qos: .utility).async {
      for entry in stale {
        try? fm.removeItem(at: entry)
      }
    }
  }

  /// Copies a security-scoped `.eml` file into temporary storage so Dart
  /// can read it after the security scope ends, enforcing the 50 MiB cap
  /// and cleaning up iOS `Documents/Inbox/` copies afterwards.
  private static func copyEml(_ url: URL) -> String? {
    let accessed = url.startAccessingSecurityScopedResource()
    defer { if accessed { url.stopAccessingSecurityScopedResource() } }
    guard url.pathExtension.lowercased() == "eml" else { return nil }
    let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
    if values?.isRegularFile == false { return nil }
    let fileSize: Int64?
    if let size = values?.fileSize {
      fileSize = Int64(size)
    } else if let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
      let size = attrs[.size] as? NSNumber
    {
      fileSize = size.int64Value
    } else {
      fileSize = nil
    }
    guard let fileSize, fileSize <= maxEmlBytes else {
      removeInboxCopyIfNeeded(url)
      return nil
    }
    let root = FileManager.default.temporaryDirectory
      .appendingPathComponent("arrivals", isDirectory: true)
    let dir = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
    let name = url.lastPathComponent.isEmpty ? "message.eml" : url.lastPathComponent
    let dest = dir.appendingPathComponent(name)
    do {
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
      try FileManager.default.copyItem(at: url, to: dest)
      removeInboxCopyIfNeeded(url)
      return dest.path
    } catch {
      try? FileManager.default.removeItem(at: dir)
      return nil
    }
  }

  /// Removes a copy iOS placed into `Documents/Inbox/` after copying it into
  /// `tmp/arrivals/` (or rejecting it as oversized), leaving external URLs
  /// untouched.
  private static func removeInboxCopyIfNeeded(_ url: URL) {
    guard
      let docs = FileManager.default.urls(
        for: .documentDirectory, in: .userDomainMask
      ).first
    else { return }
    let inbox = docs.appendingPathComponent("Inbox", isDirectory: true)
      .resolvingSymlinksInPath().standardizedFileURL
    let target = url.resolvingSymlinksInPath().standardizedFileURL
    let prefix = inbox.path.hasSuffix("/") ? inbox.path : inbox.path + "/"
    if target.path.hasPrefix(prefix) {
      try? FileManager.default.removeItem(at: url)
    }
  }

  private static func send(_ words: [String]) {
    channel?.invokeMethod("open", arguments: words)
  }
}

/// How many emails are unread, on the app's icon (`unread_badge.dart`).
enum UnreadBadge {
  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/badge", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard call.method == "set" else {
        result(FlutterMethodNotImplemented)
        return
      }
      let count = max(0, (call.arguments as? [String: Any])?["count"] as? Int ?? 0)
      if #available(iOS 16.0, *) {
        UNUserNotificationCenter.current().setBadgeCount(count) { error in
          DispatchQueue.main.async {
            if let error {
              result(
                FlutterError(code: "badge", message: error.localizedDescription, details: nil))
            } else {
              result(nil)
            }
          }
        }
      } else {
        DispatchQueue.main.async {
          UIApplication.shared.applicationIconBadgeNumber = count
          result(nil)
        }
      }
    }
  }
}

/// The picture on the system pasteboard, for compose's "Paste picture"
/// and hardware-keyboard ⌘V (`engine_compose.dart`).
enum ClipboardImage {
  /// The most compose takes for one message (`maxDraftFilesSize`).
  private static let maxBytes = 18_000_000

  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/clipboard", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard call.method == "picture" else {
        result(FlutterMethodNotImplemented)
        return
      }
      DispatchQueue.main.async {
        let board = UIPasteboard.general
        guard board.hasImages, let image = board.image else {
          result(nil)
          return
        }
        DispatchQueue.global(qos: .userInitiated).async {
          guard let png = image.pngData() else {
            DispatchQueue.main.async { result(nil) }
            return
          }
          if png.count > maxBytes {
            DispatchQueue.main.async { result(["tooBig": true]) }
            return
          }
          let payload: [String: Any] = [
            "data": FlutterStandardTypedData(bytes: png),
            "mime": "image/png",
          ]
          DispatchQueue.main.async { result(payload) }
        }
      }
    }
  }
}

/// Periodic background fetch (`BGAppRefreshTask`) wired to Dart over
/// "piuma/bg_sync" (`ios_background.dart`).
enum BackgroundRefresh {
  static let identifier = "mail.piuma.piumaMail.refresh"
  private static var registered = false
  private static var channel: FlutterMethodChannel?

  static func register() {
    guard !registered else { return }
    registered = true
    BGTaskScheduler.shared.register(forTaskWithIdentifier: identifier, using: nil) { task in
      guard let refresh = task as? BGAppRefreshTask else { return }
      handle(refresh)
    }
  }

  static func listen(_ messenger: FlutterBinaryMessenger) {
    channel = FlutterMethodChannel(name: "piuma/bg_sync", binaryMessenger: messenger)
  }

  static func schedule() {
    let request = BGAppRefreshTaskRequest(identifier: identifier)
    request.earliestBeginDate = Date(timeIntervalSinceNow: 15 * 60)
    try? BGTaskScheduler.shared.submit(request)
  }

  private static func handle(_ task: BGAppRefreshTask) {
    schedule()
    var done = false
    let finish: (Bool) -> Void = { success in
      DispatchQueue.main.async {
        guard !done else { return }
        done = true
        task.setTaskCompleted(success: success)
      }
    }
    task.expirationHandler = {
      DispatchQueue.main.async {
        channel?.invokeMethod("cancel", arguments: nil)
        finish(false)
      }
    }
    DispatchQueue.main.async {
      guard let channel else {
        finish(false)
        return
      }
      channel.invokeMethod("refresh", arguments: nil) { response in
        let ok = (response as? Bool) ?? false
        finish(ok)
      }
    }
  }
}

/// The device's name for Devices & sync: "iPad" or "iPhone", or the
/// name the person gave it where iOS shares it.
enum DeviceName {
  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "mail.piuma/device", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard call.method == "name" else {
        result(FlutterMethodNotImplemented)
        return
      }
      DispatchQueue.main.async { result(UIDevice.current.name) }
    }
  }
}

/// Saved attachments and exports (`phone_files.dart`): previewable files
/// open in Quick Look, and files without a preview (`.mbox`, `.zip`,
/// `.json`, `.eml`, binaries) fall back to the Share Sheet (`Save to
/// Files`, AirDrop, etc.) with a popover anchor on iPad.
final class SavedFiles: NSObject, UIDocumentInteractionControllerDelegate {
  static let shared = SavedFiles()
  private var showing: UIDocumentInteractionController?

  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "mail.piuma/files", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard let path = (call.arguments as? [String: Any])?["path"] as? String else {
        result(FlutterMethodNotImplemented)
        return
      }
      let url = URL(fileURLWithPath: path)
      switch call.method {
      case "open":
        DispatchQueue.main.async {
          let preview = UIDocumentInteractionController(url: url)
          preview.delegate = SavedFiles.shared
          SavedFiles.shared.showing = preview
          if preview.presentPreview(animated: true) {
            result(nil)
          } else {
            SavedFiles.shared.showing = nil
            SavedFiles.presentShareSheet(url: url) { _, error in
              if let error {
                result(
                  FlutterError(code: "files", message: error.localizedDescription, details: nil))
              } else {
                result(nil)
              }
            }
          }
        }
      case "share":
        DispatchQueue.main.async {
          SavedFiles.presentShareSheet(url: url) { completed, error in
            if let error {
              result(
                FlutterError(code: "files", message: error.localizedDescription, details: nil))
            } else {
              result(completed)
            }
          }
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }

  private static func presentShareSheet(
    url: URL,
    completion: @escaping (Bool, Error?) -> Void
  ) {
    guard let top = topViewController() else {
      completion(
        false,
        NSError(
          domain: "mail.piuma.files",
          code: 1,
          userInfo: [NSLocalizedDescriptionKey: "No active window to present share sheet"]
        ))
      return
    }
    let sheet = UIActivityViewController(activityItems: [url], applicationActivities: nil)
    if let popover = sheet.popoverPresentationController {
      popover.sourceView = top.view
      popover.sourceRect = CGRect(
        x: top.view.bounds.midX,
        y: top.view.bounds.midY,
        width: 1,
        height: 1
      )
      popover.permittedArrowDirections = []
    }
    var finished = false
    sheet.completionWithItemsHandler = { _, completed, _, error in
      DispatchQueue.main.async {
        guard !finished else { return }
        finished = true
        completion(completed && error == nil, error)
      }
    }
    top.present(sheet, animated: true)
  }

  func documentInteractionControllerViewControllerForPreview(
    _ controller: UIDocumentInteractionController
  ) -> UIViewController {
    return topViewController() ?? UIViewController()
  }

  func documentInteractionControllerDidEndPreview(_ controller: UIDocumentInteractionController) {
    showing = nil
  }
}

/// Apple Intelligence's on-device model (macOS and iOS 26), for "In short"
/// (`on_device_model.dart`). Without it the app keeps its own rules.
enum OnDeviceModel {
  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "mail.piuma/model", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      switch call.method {
      case "status":
        result(status())
      case "generate":
        let prompt = (call.arguments as? [String: Any])?["prompt"] as? String ?? ""
        Task {
          do {
            let text = try await generate(prompt)
            await MainActor.run { result(text) }
          } catch {
            await MainActor.run {
              result(FlutterError(code: "model", message: error.localizedDescription, details: nil))
            }
          }
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }

  /// "off" and "downloading" are asked again next time: the person may
  /// turn Apple Intelligence on, and the model may finish downloading.
  static func status() -> String {
    #if canImport(FoundationModels)
      if #available(macOS 26.0, iOS 26.0, *) {
        switch SystemLanguageModel.default.availability {
        case .available:
          return "available"
        case .unavailable(.modelNotReady):
          return "downloading"
        case .unavailable(.appleIntelligenceNotEnabled):
          return "off"
        default:
          return "unavailable"
        }
      }
    #endif
    return "unavailable"
  }

  static func generate(_ prompt: String) async throws -> String? {
    #if canImport(FoundationModels)
      if #available(macOS 26.0, iOS 26.0, *) {
        let session = LanguageModelSession()
        let response = try await session.respond(
          to: prompt,
          options: GenerationOptions(temperature: 0.2, maximumResponseTokens: 160)
        )
        return response.content
      }
    #endif
    return nil
  }
}

/// Apple's own translation (macOS 15, iOS 18 and later), for Translate in
/// the reader (`translator.dart`). It runs on the device; a language not
/// yet downloaded is offered by the system first. The framework hands out
/// sessions only to a SwiftUI view, so a tiny one is added while it works.
enum Translate {
  enum Failure: Error {
    case unavailable
    case noWindow
  }

  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "mail.piuma/translate", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      let args = call.arguments as? [String: Any] ?? [:]
      let from = args["from"] as? String ?? ""
      let to = args["to"] as? String ?? ""
      switch call.method {
      case "status":
        Task { @MainActor in
          result(await status(from, to))
        }
      case "translate":
        let texts = args["texts"] as? [String] ?? []
        Task { @MainActor in
          do {
            result(try await translate(texts, from, to))
          } catch {
            // Done on the system's download sheet without downloading.
            let missing = await status(from, to) != "installed"
            result(FlutterError(
              code: missing ? "download" : "translate",
              message: error.localizedDescription, details: nil))
          }
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }

  /// "installed", "supported" (downloaded first) or "unsupported".
  static func status(_ from: String, _ to: String) async -> String {
    #if canImport(Translation)
      if #available(macOS 15.0, iOS 18.0, *) {
        let status = await LanguageAvailability().status(
          from: Locale.Language(identifier: from),
          to: Locale.Language(identifier: to)
        )
        switch status {
        case .installed:
          return "installed"
        case .supported:
          return "supported"
        default:
          return "unsupported"
        }
      }
    #endif
    return "unsupported"
  }

  @MainActor
  static func translate(_ texts: [String], _ from: String, _ to: String) async throws -> [String] {
    #if canImport(Translation)
      if #available(macOS 15.0, iOS 18.0, *) {
        return try await withCheckedThrowingContinuation { done in
          let job = TranslateJob(done)
          let view = TranslateHost(
            configuration: TranslationSession.Configuration(
              source: Locale.Language(identifier: from),
              target: Locale.Language(identifier: to)
            )
          ) { session in
            do {
              try await session.prepareTranslation()
              let requests = texts.enumerated().map {
                TranslationSession.Request(sourceText: $0.element, clientIdentifier: String($0.offset))
              }
              var out = texts
              for response in try await session.translations(from: requests) {
                if let id = response.clientIdentifier, let i = Int(id), i < out.count {
                  out[i] = response.targetText
                }
              }
              await job.finish(.success(out))
            } catch {
              await job.finish(.failure(error))
            }
          }
          job.host = attach(view)
          if job.host == nil {
            job.finish(.failure(Failure.noWindow))
          }
        }
      }
    #endif
    throw Failure.unavailable
  }
}

#if canImport(Translation)
  /// One translation: answers Flutter once, then takes its view away.
  @MainActor
  final class TranslateJob {
    private var done: CheckedContinuation<[String], Error>?
    var host: AnyObject?

    init(_ done: CheckedContinuation<[String], Error>) {
      self.done = done
    }

    func finish(_ result: Result<[String], Error>) {
      done?.resume(with: result)
      done = nil
      detach(host)
      host = nil
    }
  }

  @available(macOS 15.0, iOS 18.0, *)
  struct TranslateHost: View {
    let configuration: TranslationSession.Configuration
    let work: (TranslationSession) async -> Void

    var body: some View {
      Color.clear
        .frame(width: 1, height: 1)
        .translationTask(configuration) { session in
          await work(session)
        }
    }
  }

  @MainActor
  func attach<V: View>(_ view: V) -> AnyObject? {
    guard let parent = topViewController() else { return nil }
    let hosting = UIHostingController(rootView: view)
    hosting.view.frame = CGRect(x: 0, y: 0, width: 1, height: 1)
    hosting.view.backgroundColor = .clear
    parent.addChild(hosting)
    parent.view.addSubview(hosting.view)
    hosting.didMove(toParent: parent)
    return hosting
  }

  @MainActor
  func detach(_ host: AnyObject?) {
    guard let hosting = host as? UIViewController else { return }
    hosting.willMove(toParent: nil)
    hosting.view.removeFromSuperview()
    hosting.removeFromParent()
  }
#endif
