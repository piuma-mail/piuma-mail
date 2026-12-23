import 'dart:async' show unawaited;
import 'dart:io' show File, Platform;

import 'package:flutter/foundation.dart' show kIsWeb, visibleForTesting;
import 'package:flutter_local_notifications/flutter_local_notifications.dart';

import '../dev_copy.dart';
import '../lock/app_lock.dart';
import '../widgets/bidi.dart' show safeBidi;
import 'notice_seal.dart';
import 'unread_badge.dart';

export 'notice_seal.dart' show NoticeSeal, noticeSeal;

/// One notification as the system shows it.
class SystemNotice {
  const SystemNotice({
    required this.id,
    required this.title,
    required this.subject,
    required this.preview,
    required this.payload,
    this.silent = false,
    this.buttons = false,
    this.standIn = false,
  });

  /// The same id replaces the notice already shown, so one sender keeps
  /// one notification.
  final int id;
  final String title;
  final String subject;
  final String preview;

  /// Given back when the notice is clicked.
  final String payload;

  /// Shown without a sound (quiet hours).
  final bool silent;

  /// Reply, Archive and Snooze, as on `Notifications`, then Delete and
  /// Mark read: for one email.
  final bool buttons;

  /// The one notice that stands for all new mail while the app lock is
  /// on ([lockedNotice]); on Android it shares its key with the
  /// background service's (`LockedNotices.kt`), so there is one either way.
  final bool standIn;
}

/// The words on a notice's buttons, and what to do when one is pressed:
/// [onAction] gets the notice's payload, the button ("reply", "archive",
/// "snooze", "delete" or "read") and, for Reply, the text typed into the
/// notice, when the system has a field for it.
class NoticeButtons {
  const NoticeButtons({
    required this.reply,
    required this.archive,
    required this.snooze,
    required this.delete,
    required this.markRead,
    required this.send,
    required this.replyHint,
    required this.onAction,
  });

  final String reply;
  final String archive;
  final String snooze;
  final String delete;
  final String markRead;
  final String send;
  final String replyHint;
  final void Function(String payload, String action, String? text) onAction;
}

/// The buttons, as the system hands them back.
const noticeActions = ['reply', 'archive', 'snooze', 'delete', 'read'];

/// Splits a system response into payload, button and typed text. Windows
/// hands back the button's own arguments in place of the payload, so
/// those carry the payload after a tab.
({String payload, String? action, String? text})? readNoticeResponse(
  NotificationResponse r,
) {
  var payload = r.payload;
  var action = r.actionId;
  if (action != null && action.contains('\t')) {
    final at = action.indexOf('\t');
    payload = action.substring(at + 1);
    action = action.substring(0, at);
  }
  if (payload == null) return null;
  if (!noticeActions.contains(action)) action = null;
  final typed = r.input ?? r.data['reply'];
  final text = typed is String && typed.trim().isNotEmpty ? typed.trim() : null;
  return (payload: payload, action: action, text: text);
}

/// The buttons on Windows, each with the notice's [sealed] payload in its
/// arguments ([readNoticeResponse]), as the notice itself carries it: what
/// a button brings back has its seal checked too. Windows shows five at
/// most: Send, Archive, Snooze, Mark read and Delete.
@visibleForTesting
List<WindowsAction> windowsActions(NoticeButtons buttons, String sealed) => [
  WindowsAction(
    content: buttons.send,
    arguments: 'reply\t$sealed',
    inputId: 'reply',
  ),
  WindowsAction(content: buttons.archive, arguments: 'archive\t$sealed'),
  WindowsAction(content: buttons.snooze, arguments: 'snooze\t$sealed'),
  WindowsAction(content: buttons.markRead, arguments: 'read\t$sealed'),
  WindowsAction(content: buttons.delete, arguments: 'delete\t$sealed'),
];

/// Acts on a clicked notice or one of its buttons, once its payload's
/// seal checks ([NoticeSeal]): a payload made up by another app opens
/// nothing. While the app is locked ([locked], [AppLock.lockedNow]) a
/// button does nothing to the mail: the notice opens the app instead, at
/// its lock screen. A notice shown before the lock was turned on can
/// still have buttons.
Future<void> handleNoticeResponse(
  NotificationResponse r, {
  required void Function(String payload) onOpen,
  NoticeButtons? buttons,
  NoticeSeal? seal,
  bool Function()? locked,
}) async {
  final read = readNoticeResponse(r);
  if (read == null) return;
  final payload = await (seal ?? noticeSeal).open(read.payload);
  if (payload == null) return;
  final action = read.action;
  final isLocked = (locked ?? () => AppLock.lockedNow)();
  if (action != null && buttons != null && !isLocked) {
    buttons.onAction(payload, action, read.text);
  } else {
    onOpen(payload);
  }
}

/// While the app lock is turned on in Settings, locked or not, what the
/// one notice for new mail says ("New messages"): no sender, subject,
/// preview or buttons, on the screen, the lock screen or a paired watch.
/// Null while the lock is off. Android's background service does the same
/// from `app-lock.json`.
String? lockedNoticeTitle;

/// The id of [lockedNotice]; Android's background service uses the same
/// one, with the tag [lockedNoticeTag] (`LockedNotices.kt`).
const lockedNoticeId = 1;
const lockedNoticeTag = 'mail.piuma.locked';

/// The one notice for new mail while the lock is on: always the same,
/// however many senders wrote, and it only opens the app.
SystemNotice lockedNotice(String title, {required bool silent}) => SystemNotice(
  id: lockedNoticeId,
  title: title,
  subject: '',
  preview: '',
  payload: 'inbox',
  silent: silent,
  standIn: true,
);

/// [n] as the system may show it now ([lockedNoticeTitle]).
SystemNotice privateNotice(SystemNotice n) {
  final title = lockedNoticeTitle;
  if (title == null) return n;
  return lockedNotice(title, silent: n.silent);
}

/// Decides what [notice] may show ([privateNotice]), seals that one's
/// payload and hands it to [post]. Decided again after every wait for a
/// seal: the lock turned on meanwhile, the notice goes out as the stand-in
/// rather than with its sender and subject.
Future<void> postNotice(
  SystemNotice notice, {
  required NoticeSeal seal,
  required Future<void> Function(SystemNotice n, String sealed) post,
}) async {
  var sealedFor = privateNotice(notice).payload;
  var sealed = await seal.seal(sealedFor);
  while (true) {
    // Nothing may wait between this and [post]: the lock can turn on or
    // off during any seal.
    final shown = privateNotice(notice);
    if (shown.payload == sealedFor) return post(shown, sealed);
    sealedFor = shown.payload;
    sealed = await seal.seal(sealedFor);
  }
}

/// Shows notices through the operating system. Tests replace [notifier].
abstract class Notifier {
  /// [onOpen] gets the payload of a clicked notice. [openLabel] names the
  /// click and [channelLabel] the kind of notice, where the system shows
  /// them.
  Future<void> init(
    void Function(String payload) onOpen, {
    required String openLabel,
    required String channelLabel,
    NoticeButtons? buttons,
  });
  Future<void> show(SystemNotice notice);

  /// The lock was turned on: the notices already shown, which may name a
  /// sender and have buttons, go, once. On Android the activity does it
  /// for every mail notice (`LockPlatform.changed`, `LockedNotices.kt`).
  Future<void> hideShown();
}

Notifier notifier = SystemNotifier();

/// Whether this platform asks for notification permission after the first
/// account is added (rather than at launch before onboarding).
bool get needsDarwinNoticePrompt =>
    !kIsWeb && (Platform.isIOS || Platform.isMacOS);

/// Asks Android 13+, iOS and macOS to allow notices; elsewhere nothing to
/// ask. Tests replace it.
Future<void> Function() askNoticePermission = () async {
  if (kIsWeb) return;
  try {
    final plugin = FlutterLocalNotificationsPlugin();
    if (Platform.isAndroid) {
      await plugin
          .resolvePlatformSpecificImplementation<
            AndroidFlutterLocalNotificationsPlugin
          >()
          ?.requestNotificationsPermission();
    } else if (Platform.isIOS) {
      await plugin
          .resolvePlatformSpecificImplementation<
            IOSFlutterLocalNotificationsPlugin
          >()
          ?.requestPermissions(alert: true, badge: true, sound: true);
    } else if (Platform.isMacOS) {
      await plugin
          .resolvePlatformSpecificImplementation<
            MacOSFlutterLocalNotificationsPlugin
          >()
          ?.requestPermissions(alert: true, badge: true, sound: true);
    }
  } catch (_) {
    // Asked another time from the system's own settings.
  }
};

/// Darwin notification setup: never prompts before onboarding (permissions
/// are requested via [askNoticePermission] after the first account is
/// connected), and every mutating notification action requires unlocking
/// the device so mail cannot be altered from a locked Lock Screen.
@visibleForTesting
DarwinInitializationSettings darwinNotificationSettings(
  NoticeButtons? buttons,
) => DarwinInitializationSettings(
  requestAlertPermission: false,
  requestBadgePermission: false,
  requestSoundPermission: false,
  notificationCategories: [
    if (buttons != null)
      DarwinNotificationCategory(
        'mail',
        actions: [
          DarwinNotificationAction.text(
            'reply',
            buttons.reply,
            buttonTitle: buttons.send,
            placeholder: buttons.replyHint,
            options: {DarwinNotificationActionOption.authenticationRequired},
          ),
          DarwinNotificationAction.plain(
            'archive',
            buttons.archive,
            options: {DarwinNotificationActionOption.authenticationRequired},
          ),
          DarwinNotificationAction.plain(
            'snooze',
            buttons.snooze,
            options: {DarwinNotificationActionOption.authenticationRequired},
          ),
          DarwinNotificationAction.plain(
            'read',
            buttons.markRead,
            options: {DarwinNotificationActionOption.authenticationRequired},
          ),
          DarwinNotificationAction.plain(
            'delete',
            buttons.delete,
            options: {
              DarwinNotificationActionOption.destructive,
              DarwinNotificationActionOption.authenticationRequired,
            },
          ),
        ],
      ),
  ],
);

/// The app's icon, installed next to the program (`windows/CMakeLists.txt`).
String? _windowsIcon() {
  if (kIsWeb || !Platform.isWindows) return null;
  final dir = File(Platform.resolvedExecutable).parent.path;
  final icon = File('$dir\\data\\app_icon.ico');
  return icon.existsSync() ? icon.path : null;
}

class SystemNotifier implements Notifier {
  final _plugin = FlutterLocalNotificationsPlugin();
  bool _ready = false;

  /// The ids shown by this run, for [hideShown].
  final _shown = <int>{};
  String _channel = '';
  NoticeButtons? _buttons;

  @override
  Future<void> init(
    void Function(String payload) onOpen, {
    required String openLabel,
    required String channelLabel,
    NoticeButtons? buttons,
  }) async {
    _channel = channelLabel;
    _buttons = buttons;
    if (kIsWeb || _ready) return;
    void respond(NotificationResponse r) =>
        unawaited(handleNoticeResponse(r, onOpen: onOpen, buttons: buttons));

    final darwin = darwinNotificationSettings(buttons);
    try {
      _ready =
          await _plugin.initialize(
            settings: InitializationSettings(
              macOS: darwin,
              iOS: darwin,
              android: const AndroidInitializationSettings(
                '@drawable/ic_notification',
              ),
              linux: LinuxInitializationSettings(defaultActionName: openLabel),
              windows: WindowsInitializationSettings(
                // A dev copy's notices are its own (`dev_copy.dart`), as
                // is the Start menu shortcut the runner makes for them.
                appName: devCopy ? 'Piuma Mail (dev)' : 'Piuma Mail',
                appUserModelId: devCopy
                    ? 'Piuma.PiumaMail.Dev'
                    : 'Piuma.PiumaMail',
                guid: devCopy
                    ? 'c4e9a7b2-3d61-4f0e-8b5a-9e2d7f1c6a83'
                    : '6a3f0d6e-5b8f-4c55-9a3e-2f1b7c9d4e21',
                iconPath: _windowsIcon(),
              ),
            ),
            onDidReceiveNotificationResponse: respond,
          ) ??
          false;
      final launch = await _plugin.getNotificationAppLaunchDetails();
      final response = launch?.notificationResponse;
      if ((launch?.didNotificationLaunchApp ?? false) && response != null) {
        respond(response);
      }
    } catch (_) {
      // No notification service (a bare Linux session, say): mail still
      // arrives, just without notices.
      _ready = false;
    }
  }

  @override
  Future<void> hideShown() async {
    // Android cancels them natively, the plugin's among them.
    if (!_ready || Platform.isAndroid) return;
    final ids = {..._shown};
    _shown.clear();
    try {
      // Also what an earlier run left in the notification centre, where
      // the system can list it.
      for (final a in await _plugin.getActiveNotifications()) {
        if (a.id case final id?) ids.add(id);
      }
    } catch (_) {
      // Not listed here: this run's own go.
    }
    for (final id in ids) {
      try {
        await _plugin.cancel(id: id);
      } catch (_) {}
    }
  }

  @override
  Future<void> show(SystemNotice notice) async {
    if (!_ready) return;
    await postNotice(notice, seal: noticeSeal, post: _post);
  }

  /// Hands [n] to the system; nothing here waits before it goes.
  Future<void> _post(SystemNotice n, String sealed) async {
    _shown.add(n.id);
    // Where there is no subtitle line, the subject leads the body. Windows
    // puts its extra line under the body, so there the subject is the body
    // and the preview goes under it.
    final apple = Platform.isMacOS || Platform.isIOS;
    // The subject and the preview are the sender's: the system shows them
    // as they are, so their direction controls are made harmless here.
    // The title is the caller's to make safe (it may isolate a name).
    final subject = safeBidi(n.subject);
    final preview = safeBidi(n.preview);
    final windows = Platform.isWindows && subject.isNotEmpty;
    final body = apple || subject.isEmpty
        ? preview
        : windows
        ? subject
        : [subject, if (preview.isNotEmpty) preview].join('\n');
    final buttons = n.buttons ? _buttons : null;
    try {
      await _plugin.show(
        id: n.id,
        title: n.title,
        body: body,
        payload: sealed,
        notificationDetails: NotificationDetails(
          macOS: DarwinNotificationDetails(
            subtitle: subject,
            presentSound: !n.silent,
            threadIdentifier: 'mail',
            categoryIdentifier: buttons == null ? null : 'mail',
          ),
          iOS: DarwinNotificationDetails(
            subtitle: subject,
            presentSound: !n.silent,
            threadIdentifier: 'mail',
            categoryIdentifier: buttons == null ? null : 'mail',
          ),
          // The plugin makes the channel first when it isn't there yet.
          android: AndroidNotificationDetails(
            'mail',
            _channel,
            silent: n.silent,
            category: AndroidNotificationCategory.email,
            tag: n.standIn ? lockedNoticeTag : null,
            // Launchers that show a count on the icon read it here.
            number: UnreadBadge.count > 0 ? UnreadBadge.count : null,
          ),
          linux: LinuxNotificationDetails(
            suppressSound: n.silent,
            category: LinuxNotificationCategory.emailArrived,
            // No field here: Reply opens the reply in the app.
            actions: [
              if (buttons != null) ...[
                LinuxNotificationAction(key: 'reply', label: buttons.reply),
                LinuxNotificationAction(key: 'archive', label: buttons.archive),
                LinuxNotificationAction(key: 'snooze', label: buttons.snooze),
                LinuxNotificationAction(key: 'read', label: buttons.markRead),
                LinuxNotificationAction(key: 'delete', label: buttons.delete),
              ],
            ],
          ),
          windows: WindowsNotificationDetails(
            subtitle: windows && preview.isNotEmpty ? preview : null,
            audio: n.silent ? WindowsNotificationAudio.silent() : null,
            inputs: [
              if (buttons != null)
                WindowsTextInput(
                  id: 'reply',
                  placeHolderContent: buttons.replyHint,
                ),
            ],
            actions: buttons == null ? [] : windowsActions(buttons, sealed),
          ),
        ),
      );
    } catch (_) {
      // A notice that cannot be shown is not worth an error.
    }
  }
}
