import AuthenticationServices
import Cocoa
import FlutterMacOS
import SwiftUI
#if canImport(Translation)
  import Translation
#endif
import desktop_multi_window
#if canImport(FoundationModels)
  import FoundationModels
#endif

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    let windowFrame = self.frame
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)
    // Back at the last size and place (and full screen or zoomed, which
    // macOS keeps itself), kept in the app's defaults.
    self.setFrameAutosaveName("PiumaMainWindow")

    RegisterGeneratedPlugins(registry: flutterViewController)
    OnDeviceModel.listen(flutterViewController.engine.binaryMessenger)
    Translate.listen(flutterViewController.engine.binaryMessenger)
    DeviceName.listen(flutterViewController.engine.binaryMessenger)
    Shell.listen(flutterViewController.engine.binaryMessenger)
    UnreadBadge.listen(flutterViewController.engine.binaryMessenger)
    WebSignIn.shared.listen(flutterViewController.engine.binaryMessenger, in: self)
    BootClock.listen(flutterViewController.engine.binaryMessenger)

    // A message opened in a window of its own gets the plugins too.
    FlutterMultiWindowPlugin.setOnWindowCreatedCallback { controller in
      RegisterGeneratedPlugins(registry: controller)
      OnDeviceModel.listen(controller.engine.binaryMessenger)
      Translate.listen(controller.engine.binaryMessenger)
    }

    super.awakeFromNib()
  }
}

/// The app and the rest of macOS (lib/outside/ in Dart, over the
/// "piuma/shell" channel): links and files the system opens with Piuma,
/// and the default mail app. Links and files that come before Dart
/// listens wait here.
enum Shell {
  private static var channel: FlutterMethodChannel?
  private static var ready = false
  private static var waiting: [[String]] = []
  /// The running session's marker (core/src/feedback.rs, session_marker).
  private static var sessionMarker: URL?

  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/shell", binaryMessenger: messenger)
    Shell.channel = channel
    // Every way out of a Mac app ends here (Cmd-Q and the Dock's Quit go
    // through applicationShouldTerminate, which asks Dart first; signing
    // out and shutting down too): a normal end, not a crash.
    NotificationCenter.default.addObserver(
      forName: NSApplication.willTerminateNotification, object: nil, queue: nil
    ) { _ in endSession() }
    channel.setMethodCallHandler { call, result in
      switch call.method {
      case "ready":
        ready = true
        let all = waiting
        waiting.removeAll()
        for words in all { send(words) }
        result(nil)
      case "defaultMail":
        result(defaultMail())
      case "makeDefault":
        // macOS asks the person to confirm, then answers.
        NSWorkspace.shared.setDefaultApplication(
          at: Bundle.main.bundleURL, toOpenURLsWithScheme: "mailto"
        ) { _ in
          DispatchQueue.main.async { result(defaultMail()) }
        }
      case "session":
        // Only ever the marker the engine names (an absolute path to a
        // file called "running"), never another file to remove.
        if let path = (call.arguments as? [String: Any])?["marker"] as? String,
          path.hasPrefix("/"), (path as NSString).lastPathComponent == "running"
        {
          sessionMarker = URL(fileURLWithPath: path)
        }
        result(nil)
      case "quit":
        result(nil)
        NSApp.terminate(nil)
      default:
        // Keeping running and starting at sign-in are the Dock's and
        // System Settings' on a Mac.
        result(FlutterMethodNotImplemented)
      }
    }
  }

  /// The app is ending normally (Cmd-Q, the Dock, signing out or shutting
  /// down): the next start offers no crash report. Dart ends the session
  /// too when it hears the exit request; this covers the times it can't.
  static func endSession() {
    if let marker = sessionMarker {
      try? FileManager.default.removeItem(at: marker)
    }
  }

  /// "piuma", "other" or "none": who opens mailto: links.
  static func defaultMail() -> String {
    guard let link = URL(string: "mailto:"),
      let app = NSWorkspace.shared.urlForApplication(toOpen: link)
    else { return "none" }
    let ours = Bundle.main.bundleURL.standardizedFileURL.resolvingSymlinksInPath()
    return app.standardizedFileURL.resolvingSymlinksInPath() == ours ? "piuma" : "other"
  }

  static func open(_ urls: [URL]) {
    let words: [String] = urls.prefix(64).compactMap { url in
      if url.isFileURL { return url.path }
      if url.scheme?.lowercased() == "mailto" { return url.absoluteString }
      return nil
    }
    if words.isEmpty { return }
    if ready {
      send(words)
    } else if waiting.count < 16 {
      waiting.append(words)
    }
  }

  private static func send(_ words: [String]) {
    channel?.invokeMethod("open", arguments: words)
  }
}

/// How many emails are unread, on the app's icon in the Dock; nothing
/// while none is.
enum UnreadBadge {
  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "piuma/badge", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard call.method == "set" else {
        result(FlutterMethodNotImplemented)
        return
      }
      let count = (call.arguments as? [String: Any])?["count"] as? Int ?? 0
      NSApp.dockTile.badgeLabel = count > 0 ? (count > 99 ? "99+" : String(count)) : nil
      result(nil)
    }
  }
}

/// The computer's name as the person set it ("MacBook Pro di Matteo"), for
/// Devices & sync; the host name can be a network's ("mbp.tail1.ts.net").
enum DeviceName {
  static func listen(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "mail.piuma/device", binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      guard call.method == "name" else {
        result(FlutterMethodNotImplemented)
        return
      }
      result(Host.current().localizedName)
    }
  }
}

/// A provider's sign-in page in the system's own sheet, for
/// `apple_sign_in.dart` over the "piuma/oauth" channel: the person's
/// browser, with its logins and passkeys. The address it comes back to is
/// handed to this app only, so the app needs no listener on the network
/// (nor the sandbox's network.server entitlement). One sheet at a time.
final class WebSignIn: NSObject, ASWebAuthenticationPresentationContextProviding {
  static let shared = WebSignIn()

  private weak var window: NSWindow?
  private var session: ASWebAuthenticationSession?
  /// Whom the sheet's end is told to: answered once, then nil.
  private var answer: FlutterResult?
  /// Tells the sheet on screen from one already closed or replaced.
  private var number = 0

  func listen(_ messenger: FlutterBinaryMessenger, in window: NSWindow) {
    self.window = window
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
        self.start(url, scheme, result)
      case "cancel":
        self?.close()
        result(nil)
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
    return window ?? NSApp.keyWindow ?? ASPresentationAnchor()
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
      // CLOCK_MONOTONIC_RAW goes on while the Mac sleeps, as Linux's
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
  /// macOS moves along when the clock is changed: the id then changes too,
  /// and the wait starts over in full, never shorter.
  private static func bootId() -> String? {
    var size = 0
    if sysctlbyname("kern.bootsessionuuid", nil, &size, nil, 0) == 0, size > 1 {
      var text = [CChar](repeating: 0, count: size)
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
    guard let content = NSApp.keyWindow?.contentView ?? NSApp.windows.first?.contentView else {
      return nil
    }
    let hosting = NSHostingView(rootView: view)
    hosting.frame = NSRect(x: 0, y: 0, width: 1, height: 1)
    content.addSubview(hosting)
    return hosting
  }

  @MainActor
  func detach(_ host: AnyObject?) {
    (host as? NSView)?.removeFromSuperview()
  }
#endif
