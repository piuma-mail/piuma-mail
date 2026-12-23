import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/inbox/inbox_screen.dart';
import 'package:piuma_mail/engine/api/engine.dart' as engine;
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/engine_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/notify/android_background.dart';
import 'package:piuma_mail/notify/background_sheet.dart';
import 'package:piuma_mail/notify/notifier.dart';
import 'package:piuma_mail/settings/settings_screen.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// The phone inbox on Android, as in `AndroidBackground`.
Future<DemoMailSource> _pump(
  WidgetTester tester, {
  BackgroundDelivery? delivery,
}) async {
  tester.view.physicalSize = const Size(390, 844);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = DemoMailSource(now: _now)
    ..android = true
    ..delivery = delivery;
  await tester.pumpWidget(
    PiumaApp(
      home: (_, _) =>
          InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
    ),
  );
  await tester.pump(const Duration(seconds: 2));
  await tester.pumpAndSettle();
  return source;
}

void main() {
  late int asked;
  setUp(() {
    asked = 0;
    askNoticePermission = () async => asked++;
  });

  testWidgets('Continue asks for notices and picks As it arrives', (
    tester,
  ) async {
    final source = await _pump(tester);
    expect(find.byType(BackgroundSheet), findsOneWidget);
    expect(find.text('New mail as it arrives'), findsOneWidget);
    await tester.tap(find.text('Continue'));
    await tester.pumpAndSettle();
    expect(find.byType(BackgroundSheet), findsNothing);
    expect(asked, 1);
    expect(source.delivery, BackgroundDelivery.instant);
  });

  testWidgets('Not now picks Every 15 minutes', (tester) async {
    final source = await _pump(tester);
    await tester.tap(find.text('Not now'));
    await tester.pumpAndSettle();
    expect(asked, 0);
    expect(source.delivery, BackgroundDelivery.periodic);
  });

  testWidgets('once picked, the sheet does not come back', (tester) async {
    await _pump(tester, delivery: BackgroundDelivery.periodic);
    expect(find.byType(BackgroundSheet), findsNothing);
  });

  testWidgets('away from Android there is nothing to pick', (tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final source = DemoMailSource(now: _now);
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) =>
            InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
      ),
    );
    await tester.pump(const Duration(seconds: 2));
    await tester.pumpAndSettle();
    expect(find.byType(BackgroundSheet), findsNothing);
    expect(source.delivery, isNull);
  });

  testWidgets('Settings › This device changes it', (tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final source = DemoMailSource(now: _now)
      ..android = true
      ..delivery = BackgroundDelivery.instant;
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => SettingsScreen(
          source: source,
          onBack: () {},
          onAddAccount: () {},
          section: SettingsSection.device,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('New mail'), findsOneWidget);
    expect(find.text('As it arrives'), findsOneWidget);
    await tester.tap(find.text('Every 15 minutes'));
    await tester.pumpAndSettle();
    expect(source.delivery, BackgroundDelivery.periodic);
  });

  testWidgets('on the phone This device is a page of its own', (tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final source = DemoMailSource(now: _now)
      ..android = true
      ..delivery = BackgroundDelivery.instant;
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) =>
            SettingsScreen(source: source, onBack: () {}, onAddAccount: () {}),
      ),
    );
    await tester.pumpAndSettle();
    final row = find.text('This device');
    await tester.scrollUntilVisible(row, 200);
    await tester.pumpAndSettle();
    await tester.tap(row);
    await tester.pumpAndSettle();
    expect(find.byType(DevicePage), findsOneWidget);
    expect(find.text('As it arrives'), findsOneWidget);
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    expect(find.byType(DevicePage), findsNothing);
  });

  testWidgets('background sheet golden', (tester) async {
    debugDisableShadows = false;
    try {
      await _pump(tester);
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/android_background_sheet_light.png'),
      );
    } finally {
      debugDisableShadows = true;
    }
  }, tags: ['golden']);

  testWidgets('settings new mail golden', (tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final source = DemoMailSource(now: _now)
      ..android = true
      ..delivery = BackgroundDelivery.instant;
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => SettingsScreen(
          source: source,
          onBack: () {},
          onAddAccount: () {},
          section: SettingsSection.device,
        ),
      ),
    );
    await tester.pumpAndSettle();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/android_background_settings_light.png'),
    );
  }, tags: ['golden']);

  group('sign-in notices', () {
    const channel = MethodChannel('mail.piuma/background');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    engine.SyncEvent event(engine.SyncEventKind kind) => engine.SyncEvent(
      kind: kind,
      accountId: 1,
      done: 0,
      total: 0,
      added: 0,
      removed: 0,
      reason: '',
      notices: const [],
    );

    setUp(() => AndroidBackground.debugAndroid = true);
    tearDown(() {
      AndroidBackground.debugAndroid = null;
      messenger.setMockMethodCallHandler(channel, null);
    });

    testWidgets('in touch again, Android withdraws its notice', (tester) async {
      final calls = <String>[];
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call.method);
        return null;
      });
      refreshAndroidNotices(event(engine.SyncEventKind.offline));
      refreshAndroidNotices(event(engine.SyncEventKind.signInFailed));
      await tester.pump();
      expect(calls, isEmpty);
      refreshAndroidNotices(event(engine.SyncEventKind.synced));
      await tester.pump();
      expect(calls, ['refreshSignInNotices']);
    });

    testWidgets('with no Android side yet, nothing breaks', (tester) async {
      // As with no handler registered on Android's side.
      messenger.setMockMethodCallHandler(channel, (call) async {
        throw MissingPluginException();
      });
      await AndroidBackground.refreshSignInNotices();
      messenger.setMockMethodCallHandler(channel, (call) async {
        throw PlatformException(code: 'gone');
      });
      await AndroidBackground.refreshSignInNotices();
    });
  });

  test('a message waiting out its time is handed to Android to send', () async {
    final calls = <MethodCall>[];
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(
          const MethodChannel('mail.piuma/background'),
          (call) async {
            calls.add(call);
            return null;
          },
        );
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(
            const MethodChannel('mail.piuma/background'),
            null,
          );
      AndroidBackground.debugAndroid = null;
    });
    AndroidBackground.debugAndroid = true;
    await AndroidBackground.outboxAt(7, DateTime.utc(2026, 10, 15, 10, 30, 10));
    expect(calls.single.method, 'outboxAt');
    expect(calls.single.arguments, {'id': 7, 'at': 1792060210});
    // Taken back (Undo): its job is cancelled.
    await AndroidBackground.cancelOutbox(7);
    expect(calls.last.method, 'cancelOutbox');
    expect(calls.last.arguments, {'id': 7});
    calls.clear();
    // Not on Android: nothing to ask.
    AndroidBackground.debugAndroid = false;
    await AndroidBackground.outboxAt(8, DateTime.utc(2026));
    await AndroidBackground.cancelOutbox(8);
    expect(calls, isEmpty);
  });
}
