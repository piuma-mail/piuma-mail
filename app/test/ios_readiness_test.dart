import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/compose/send_later.dart';
import 'package:piuma_mail/lock/app_lock.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/mail/phone_files.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/notify/ios_background.dart';
import 'package:piuma_mail/notify/notifier.dart';
import 'package:piuma_mail/notify/unread_badge.dart';
import 'package:piuma_mail/settings/settings_screen.dart';
import 'package:piuma_mail/settings/signatures_page.dart';
import 'package:piuma_mail/settings/transfer_page.dart';

class _RecordingNotifier implements Notifier {
  final shown = <SystemNotice>[];

  @override
  Future<void> init(
    void Function(String payload) onOpen, {
    required String openLabel,
    required String channelLabel,
    NoticeButtons? buttons,
  }) async {}

  @override
  Future<void> show(SystemNotice notice) async {
    shown.add(notice);
  }

  @override
  Future<void> hideShown() async {}
}

class _MemoryLockStore implements LockStore {
  _MemoryLockStore({this.settings, this.secret});
  LockSettings? settings;
  String? secret;

  @override
  Future<LockSettings?> loadSettings() async => settings;

  @override
  Future<void> saveSettings(LockSettings? s) async => settings = s;

  @override
  Future<String?> loadSecret() async => secret;

  @override
  Future<void> saveSecret(String? s) async => secret = s;
}

class _FakePinHasher implements PinHasher {
  @override
  Future<String> hash(String pin) async => 'hash:$pin';

  @override
  Future<bool> verify(String pin, String hash) async => hash == 'hash:$pin';
}

class _NoDeviceUnlock implements DeviceUnlock {
  @override
  Future<bool> available() async => false;

  @override
  Future<bool> authenticate(String reason) async => false;
}

final _now = DateTime(2026, 10, 15, 10, 30);

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('iOS file_selector UTIs and extension validation', () {
    test('all file_selector type groups declare valid iOS UTIs', () {
      final mail = mailFilesTypeGroup('Mail');
      expect(mail.uniformTypeIdentifiers, isNotNull);
      expect(
        mail.uniformTypeIdentifiers,
        containsAll(['public.email-message', 'public.data', 'public.item']),
      );

      final settings = settingsFileTypeGroup('Settings');
      expect(settings.uniformTypeIdentifiers, contains('public.json'));

      final logo = logoTypeGroup('Images');
      expect(
        logo.uniformTypeIdentifiers,
        containsAll(['public.image', 'public.png', 'public.jpeg']),
      );
    });

    test('isSupportedMailFile validates extensions case-insensitively', () {
      expect(isSupportedMailFile('/tmp/a.eml'), isTrue);
      expect(isSupportedMailFile('/tmp/A.EML'), isTrue);
      expect(isSupportedMailFile('/tmp/Takeout.mbox'), isTrue);
      expect(isSupportedMailFile('/tmp/archive.mbx'), isTrue);
      expect(isSupportedMailFile('/tmp/photo.jpg'), isFalse);
      expect(isSupportedMailFile('/tmp/notes.txt'), isFalse);
      expect(isSupportedMailFile('/tmp/settings.json'), isFalse);
    });
  });

  group('iOS Share Sheet export flow', () {
    const channel = MethodChannel('mail.piuma/files');

    tearDown(() {
      PhoneFiles.debugIos = null;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, null);
    });

    test(
      'settle delivers via Share Sheet and cancels when dismissed',
      () async {
        PhoneFiles.debugIos = true;
        final calls = <MethodCall>[];
        var nextResult = true;
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(channel, (call) async {
              calls.add(call);
              return nextResult;
            });

        final source = DemoMailSource(now: _now);
        TransferExtras.demoStep = Duration.zero;
        addTearDown(
          () => TransferExtras.demoStep = const Duration(milliseconds: 400),
        );

        final delivered = Completer<TransferResult>();
        source.track(
          'Exporting',
          true,
          Stream.value(
            const TransferUpdate(
              fraction: 1,
              messages: 2,
              result: TransferResult(
                export: true,
                done: 2,
                path: '/tmp/a.mbox',
              ),
            ),
          ),
          onResult: delivered.complete,
        );
        final ok = await delivered.future;
        expect(calls.last.method, 'share');
        expect(calls.last.arguments, {'path': '/tmp/a.mbox'});
        expect(ok.done, 2);
        expect(ok.cancelled, isFalse);
        expect(ok.path, isNull);

        nextResult = false;
        final dismissed = Completer<TransferResult>();
        source.track(
          'Exporting',
          true,
          Stream.value(
            const TransferUpdate(
              fraction: 1,
              messages: 2,
              result: TransferResult(
                export: true,
                done: 2,
                path: '/tmp/b.mbox',
              ),
            ),
          ),
          onResult: dismissed.complete,
        );
        final cancelled = await dismissed.future;
        expect(cancelled.cancelled, isTrue);
        expect(cancelled.done, 0);
      },
    );

    test('skips presenting iOS Share Sheet while App Lock is active', () async {
      PhoneFiles.debugIos = true;
      final calls = <MethodCall>[];
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(channel, (call) async {
            calls.add(call);
            return true;
          });

      final lock = AppLock(
        store: _MemoryLockStore(
          settings: const LockSettings(),
          secret: const LockSecret(pin: 'hash:1234').encode(),
        ),
        hasher: _FakePinHasher(),
        device: _NoDeviceUnlock(),
      );
      await lock.load();
      addTearDown(lock.dispose);
      expect(AppLock.lockedNow, isTrue);

      expect(await TransferExtras.settle('/tmp/secret.mbox'), isNull);
      expect(await PhoneFiles.share('/tmp/secret.eml'), isFalse);
      expect(calls, isEmpty);
    });

    testWidgets(
      'settings export does not confirm saved when dismissed on iOS',
      (tester) async {
        PhoneFiles.debugIos = true;
        final tmp = Directory.systemTemp.createTempSync('piuma-ios-export-');
        final realRoot = phoneStagingRoot;
        final realPath = phoneStagingPath;
        final realSettle = TransferExtras.settle;
        phoneStagingRoot = () async => Directory('${tmp.path}/export');
        TransferExtras.settle = (_) async => null;
        addTearDown(() {
          PhoneFiles.debugIos = null;
          phoneStagingRoot = realRoot;
          phoneStagingPath = realPath;
          TransferExtras.settle = realSettle;
          if (tmp.existsSync()) tmp.deleteSync(recursive: true);
        });

        tester.view.physicalSize = const Size(1440, 900);
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);

        final source = DemoMailSource(now: _now);
        await tester.pumpWidget(
          PiumaApp(
            home: (_, _) => SettingsScreen(
              source: source,
              onBack: () {},
              onAddAccount: () {},
              now: () => _now,
            ),
          ),
        );
        await tester.pumpAndSettle();
        await tester.tap(find.text('Import and export'));
        await tester.pumpAndSettle();

        await tester.ensureVisible(find.text('Export…').last);
        await tester.tap(find.text('Export…').last);
        await tester.pumpAndSettle();

        expect(find.textContaining('Saved as'), findsNothing);
        expect(find.textContaining('Could not save'), findsNothing);
      },
    );
  });

  group('iOS notification hardening', () {
    test('defers Darwin permission prompts and requires unlock on mutating actions', () {
      final settings = darwinNotificationSettings(
        NoticeButtons(
          reply: 'Reply',
          archive: 'Archive',
          snooze: 'Snooze',
          delete: 'Delete',
          markRead: 'Mark read',
          send: 'Send',
          replyHint: 'Reply…',
          onAction: (_, _, _) {},
        ),
      );
      expect(settings.requestAlertPermission, isFalse);
      expect(settings.requestBadgePermission, isFalse);
      expect(settings.requestSoundPermission, isFalse);
      expect(settings.notificationCategories, hasLength(1));
      final actions = settings.notificationCategories.single.actions;
      expect(actions.map((a) => a.identifier), [
        'reply',
        'archive',
        'snooze',
        'read',
        'delete',
      ]);
      for (final action in actions) {
        expect(
          action.options,
          contains(DarwinNotificationActionOption.authenticationRequired),
          reason: '${action.identifier} must require authentication',
        );
      }
      final delete = actions.firstWhere((a) => a.identifier == 'delete');
      expect(
        delete.options,
        contains(DarwinNotificationActionOption.destructive),
      );
    });
  });

  group('iOS scheduled send note', () {
    tearDown(() => PhoneFiles.debugIos = null);

    testWidgets('shows calm iOS note when running on iOS', (tester) async {
      PhoneFiles.debugIos = true;
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => Scaffold(
            body: SendLaterPicker(now: _now, to: 'Luca Bianchi', phone: true),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Sent when Piuma is open'), findsOneWidget);
    });

    testWidgets('keeps default note off iOS', (tester) async {
      PhoneFiles.debugIos = false;
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => Scaffold(
            body: SendLaterPicker(now: _now, to: 'Luca Bianchi', phone: true),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Sent from this device at that time'),
        findsOneWidget,
      );
    });
  });

  group('iOS BGAppRefreshTask handler', () {
    late Notifier realNotifier;
    late String? realLockedTitle;

    setUp(() {
      realNotifier = notifier;
      realLockedTitle = lockedNoticeTitle;
      lockedNoticeTitle = null;
      UnreadBadge.reset();
    });

    tearDown(() {
      notifier = realNotifier;
      lockedNoticeTitle = realLockedTitle;
      IosBackground.stop();
      IosBackground.debugIos = null;
      IosBackground.limit = const Duration(seconds: 20);
      UnreadBadge.reset();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(UnreadBadge.channel, null);
    });

    test('checks accounts, delivers notices through quiet hours, and refreshes badge', () async {
      IosBackground.debugIos = true;
      final rec = _RecordingNotifier();
      notifier = rec;
      final badgeCalls = <MethodCall>[];
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(UnreadBadge.channel, (call) async {
            badgeCalls.add(call);
            return null;
          });

      final source = DemoMailSource(now: _now);
      // Quiet hours on (22:00-07:00), silent mode (hold: false).
      await source.setNotifySettings(
        const NotifySettings(
          quiet: true,
          quietFrom: 22 * 60,
          quietTo: 7 * 60,
          hold: false,
        ),
      );
      final checked = <int>[];
      IosBackground.start(
        source,
        // 23:00 on a Thursday -> inside quiet hours.
        now: () => DateTime(2026, 10, 15, 23, 0),
        checkAccount: (id) async {
          checked.add(id);
          if (id == source.accounts.first.id) {
            return [
              MailNotice(
                accountId: id,
                mailbox: 'INBOX',
                uid: 99,
                sender: 'Sara Conti',
                senderEmail: 'sara@studio.it',
                subject: 'Plans',
                preview: 'See you tomorrow',
              ),
            ];
          }
          return const [];
        },
      );

      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      final data = const StandardMethodCodec().encodeMethodCall(
        const MethodCall('refresh'),
      );
      ByteData? reply;
      await messenger.handlePlatformMessage(
        IosBackground.channel.name,
        data,
        (r) => reply = r,
      );
      expect(const StandardMethodCodec().decodeEnvelope(reply!), isTrue);
      expect(checked, [for (final a in source.accounts) a.id]);
      expect(rec.shown, hasLength(1));
      expect(rec.shown.single.title, 'Sara Conti');
      expect(rec.shown.single.subject, 'Plans');
      expect(
        rec.shown.single.payload,
        '${source.accounts.first.id}\nINBOX\n99',
      );
      expect(rec.shown.single.silent, isTrue);
      expect(badgeCalls, hasLength(1));
      expect(
        (badgeCalls.single.arguments as Map)['count'],
        await source.inboxUnread(),
      );
    });

    test('uses locked stand-in notice when App Lock is enabled', () async {
      IosBackground.debugIos = true;
      final rec = _RecordingNotifier();
      notifier = rec;
      lockedNoticeTitle = 'New message';

      final source = DemoMailSource(now: _now);
      IosBackground.start(
        source,
        now: () => _now,
        checkAccount: (id) async => [
          MailNotice(
            accountId: id,
            mailbox: 'INBOX',
            uid: 10 + id,
            sender: 'Sara Conti',
            senderEmail: 'sara@studio.it',
            subject: 'Private subject',
            preview: 'Private body',
          ),
        ],
      );

      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      ByteData? reply;
      await messenger.handlePlatformMessage(
        IosBackground.channel.name,
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('refresh'),
        ),
        (r) => reply = r,
      );
      expect(const StandardMethodCodec().decodeEnvelope(reply!), isTrue);
      expect(rec.shown, hasLength(source.accounts.length));
      for (final n in rec.shown) {
        expect(n.id, lockedNoticeId);
        expect(n.standIn, isTrue);
        expect(n.title, 'New message');
        expect(n.subject, isEmpty);
        expect(n.preview, isEmpty);
      }
    });

    test('returns promptly on iOS cancel without dropping notices from completed checks', () async {
      IosBackground.debugIos = true;
      final rec = _RecordingNotifier();
      notifier = rec;
      final source = DemoMailSource(now: _now);
      final firstStarted = Completer<void>();
      final gate = Completer<void>();
      IosBackground.start(
        source,
        now: () => _now,
        checkAccount: (id) async {
          if (!firstStarted.isCompleted) firstStarted.complete();
          await gate.future;
          if (id == source.accounts.first.id) {
            return [
              MailNotice(
                accountId: id,
                mailbox: 'INBOX',
                uid: 1,
                sender: 'Sara',
                senderEmail: 'sara@studio.it',
                subject: 'Synced before suspension',
                preview: '',
              ),
            ];
          }
          return const [];
        },
      );

      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      const codec = StandardMethodCodec();
      ByteData? reply;
      final refreshFuture = messenger.handlePlatformMessage(
        IosBackground.channel.name,
        codec.encodeMethodCall(const MethodCall('refresh')),
        (r) => reply = r,
      );
      await firstStarted.future;
      await messenger.handlePlatformMessage(
        IosBackground.channel.name,
        codec.encodeMethodCall(const MethodCall('cancel')),
        (_) {},
      );
      // Refresh returns false promptly even while checkAccount is still waiting.
      await refreshFuture;
      expect(codec.decodeEnvelope(reply!), isFalse);

      // If an already-started check finishes and persisted new mail, its
      // notice is still delivered instead of being silently lost.
      gate.complete();
      await Future<void>.delayed(const Duration(milliseconds: 20));
      expect(rec.shown, hasLength(1));
      expect(rec.shown.single.subject, 'Synced before suspension');
    });

    test('delivers healthy account notice promptly while another account hangs until timeout', () async {
      IosBackground.debugIos = true;
      IosBackground.limit = const Duration(milliseconds: 40);
      final rec = _RecordingNotifier();
      notifier = rec;
      final badgeCalls = <MethodCall>[];
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(UnreadBadge.channel, (call) async {
            badgeCalls.add(call);
            return null;
          });

      final source = DemoMailSource(now: _now);
      expect(source.accounts.length, greaterThanOrEqualTo(2));
      final healthyId = source.accounts[1].id;
      final hungId = source.accounts[0].id;
      final hungGate = Completer<void>();
      addTearDown(() {
        if (!hungGate.isCompleted) hungGate.complete();
      });

      var round = 0;
      final checked = <int>[];
      IosBackground.start(
        source,
        now: () => _now,
        checkAccount: (id) async {
          checked.add(id);
          if (round == 0 && id == hungId) {
            await hungGate.future;
            return const [];
          }
          if (round == 0 && id == healthyId) {
            return [
              MailNotice(
                accountId: id,
                mailbox: 'INBOX',
                uid: 77,
                sender: 'Luca Bianchi',
                senderEmail: 'luca@studio.it',
                subject: 'Healthy account arrived',
                preview: 'Should not be blocked by hung account',
              ),
            ];
          }
          return const [];
        },
      );

      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      const codec = StandardMethodCodec();
      ByteData? reply1;
      await messenger.handlePlatformMessage(
        IosBackground.channel.name,
        codec.encodeMethodCall(const MethodCall('refresh')),
        (r) => reply1 = r,
      );
      // Overall task timed out because hungId never answered, returning false.
      expect(codec.decodeEnvelope(reply1!), isFalse);
      // Healthy account was checked concurrently and delivered its notice + badge.
      expect(rec.shown, hasLength(1));
      expect(rec.shown.single.title, 'Luca Bianchi');
      expect(rec.shown.single.subject, 'Healthy account arrived');
      expect(rec.shown.single.payload, '$healthyId\nINBOX\n77');
      expect(badgeCalls, isNotEmpty);

      // A subsequent refresh gets a fresh token and completes normally.
      round = 1;
      IosBackground.limit = const Duration(seconds: 5);
      checked.clear();
      ByteData? reply2;
      await messenger.handlePlatformMessage(
        IosBackground.channel.name,
        codec.encodeMethodCall(const MethodCall('refresh')),
        (r) => reply2 = r,
      );
      expect(codec.decodeEnvelope(reply2!), isTrue);
      expect(checked, [for (final a in source.accounts) a.id]);
    });
  });

  group('UnreadBadge caching', () {
    tearDown(() {
      UnreadBadge.reset();
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(UnreadBadge.channel, null);
    });

    test('retries same count after a failed platform call', () async {
      var attempts = 0;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(UnreadBadge.channel, (call) async {
            attempts++;
            if (attempts == 1) {
              throw PlatformException(
                code: 'badge',
                message: 'Notifications are not allowed',
              );
            }
            return null;
          });

      await UnreadBadge.show(
        4,
        title: 'Piuma Mail (4)',
        label: '4 unread',
        color: const Color(0xFF3451D1),
      );
      expect(attempts, 1);

      // Permission granted later: the same count must not be skipped.
      await UnreadBadge.show(
        4,
        title: 'Piuma Mail (4)',
        label: '4 unread',
        color: const Color(0xFF3451D1),
      );
      expect(attempts, 2);

      // Once succeeded, repeating the same count is deduplicated.
      await UnreadBadge.show(
        4,
        title: 'Piuma Mail (4)',
        label: '4 unread',
        color: const Color(0xFF3451D1),
      );
      expect(attempts, 2);
    });

    test(
      'does not leave stale badge on 3 -> 5 -> 3 while 5 is in flight',
      () async {
        final sent = <int>[];
        final fiveGate = Completer<void>();
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(UnreadBadge.channel, (call) async {
              final count = (call.arguments as Map)['count'] as int;
              sent.add(count);
              if (count == 5) {
                await fiveGate.future;
              }
              return null;
            });

        await UnreadBadge.show(
          3,
          title: 'Piuma Mail (3)',
          label: '3 unread',
          color: const Color(0xFF3451D1),
        );
        final five = UnreadBadge.show(
          5,
          title: 'Piuma Mail (5)',
          label: '5 unread',
          color: const Color(0xFF3451D1),
        );
        // While 5 is still in flight, count returns to 3: must still send 3.
        final backToThree = UnreadBadge.show(
          3,
          title: 'Piuma Mail (3)',
          label: '3 unread',
          color: const Color(0xFF3451D1),
        );
        fiveGate.complete();
        await Future.wait([five, backToThree]);
        expect(sent, [3, 5, 3]);
      },
    );

    test(
      'failed earlier call does not clear a newer requested count',
      () async {
        final sent = <int>[];
        final firstGate = Completer<void>();
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(UnreadBadge.channel, (call) async {
              final count = (call.arguments as Map)['count'] as int;
              sent.add(count);
              if (count == 4) {
                await firstGate.future;
                throw PlatformException(
                  code: 'badge',
                  message: 'stale failure',
                );
              }
              return null;
            });

        final first = UnreadBadge.show(
          4,
          title: 'Piuma Mail (4)',
          label: '4 unread',
          color: const Color(0xFF3451D1),
        );
        await UnreadBadge.show(
          6,
          title: 'Piuma Mail (6)',
          label: '6 unread',
          color: const Color(0xFF3451D1),
        );
        firstGate.complete();
        await first;

        // 6 succeeded and is still the latest requested count, so repeating 6 is deduplicated.
        await UnreadBadge.show(
          6,
          title: 'Piuma Mail (6)',
          label: '6 unread',
          color: const Color(0xFF3451D1),
        );
        expect(sent, [4, 6]);
      },
    );
  });
}
