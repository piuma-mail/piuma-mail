import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/compose/send_later.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/mail/phone_files.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/notify/ios_background.dart';
import 'package:piuma_mail/notify/notifier.dart';
import 'package:piuma_mail/settings/settings_screen.dart';
import 'package:piuma_mail/settings/signatures_page.dart';
import 'package:piuma_mail/settings/transfer_page.dart';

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
    tearDown(() {
      IosBackground.stop();
      IosBackground.debugIos = null;
      IosBackground.limit = const Duration(seconds: 20);
    });

    test('flushes outbox and syncs each account inbox on refresh', () async {
      IosBackground.debugIos = true;
      final source = DemoMailSource(now: _now);
      var flushed = 0;
      final synced = <(int, String)>[];
      IosBackground.start(
        source,
        sendOutbox: () async => flushed++,
        syncMailbox: (id, mailbox) async {
          synced.add((id, mailbox));
          return 0;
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
      expect(flushed, 1);
      expect(synced, [for (final a in source.accounts) (a.id, 'INBOX')]);
    });

    test('stops cleanly when iOS sends cancel expiration signal', () async {
      IosBackground.debugIos = true;
      final source = DemoMailSource(now: _now);
      final firstStarted = Completer<void>();
      final gate = Completer<void>();
      final synced = <int>[];
      IosBackground.start(
        source,
        sendOutbox: () async {},
        syncMailbox: (id, mailbox) async {
          synced.add(id);
          if (!firstStarted.isCompleted) firstStarted.complete();
          await gate.future;
          return 0;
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
      gate.complete();
      await refreshFuture;
      expect(codec.decodeEnvelope(reply!), isFalse);
      expect(synced, hasLength(1));
    });
  });
}
