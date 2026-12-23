import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/home.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/onboarding/add_account_screen.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// Connects anything; the mailbox holds a space.
class _Joining extends DemoMailSource {
  _Joining() : super(now: _now, spaceToFind: true);

  /// Where a scanned code signs in; none told by default.
  InviteServer? server;
  List<OAuthProviderInfo>? oauthProvidersList;
  String? oauthUsed;

  @override
  List<OAuthProviderInfo> get oauthProviders =>
      oauthProvidersList ?? super.oauthProviders;

  @override
  Future<InviteServer?> inviteServer(ScannedPair code) async => server;

  @override
  Future<MailAccount> addOAuthAccount({
    required String provider,
    required String name,
    required String email,
    String senderName = '',
    required Color color,
    OAuthClientConfig? client,
  }) async {
    oauthUsed = provider;
    return MailAccount(id: 1, name: name, email: email, color: color);
  }

  @override
  Future<MailAccount> addImapAccount({
    required String name,
    required String email,
    String senderName = '',
    required Color color,
    required String host,
    required int port,
    required ServerSecurity security,
    required String username,
    required String password,
    MailServer? smtp,
    List<TrustedCertificate> trusted = const [],
  }) async => MailAccount(id: 1, name: name, email: email, color: color);
}

/// A space as the engine finds it now: its devices by kind, no names.
class _Nameless extends _Joining {
  @override
  Future<SpaceFound?> findSpace(int accountId) async {
    final f = (await super.findSpace(accountId))!;
    return SpaceFound(
      accounts: f.accounts,
      groups: f.groups,
      signatures: f.signatures,
      updatedAt: f.updatedAt,
      devices: [
        for (final d in f.devices)
          SyncDevice(id: d.id, name: '', kind: d.kind, lastSeen: d.lastSeen),
      ],
    );
  }
}

/// A space whose recovery phrase was replaced: the old one, the demo's,
/// is told apart from a wrong one.
class _Replaced extends _Joining {
  @override
  Future<void> recoverSpace(int accountId, String phrase) async {
    if (phrase.trim().split(RegExp(r'\s+')).join(' ') ==
        DemoMailSource.demoPhrase) {
      throw const SyncFailure(SyncProblem.oldPhrase);
    }
    await super.recoverSpace(accountId, phrase);
  }
}

/// A first run for real: no accounts until one is added, which says so.
class _FirstRun extends _Joining {
  _FirstRun() {
    accounts = const [];
  }

  final _added = StreamController<void>.broadcast();

  @override
  Stream<void> get changes => _added.stream;

  @override
  Future<MailAccount> addImapAccount({
    required String name,
    required String email,
    String senderName = '',
    required Color color,
    required String host,
    required int port,
    required ServerSecurity security,
    required String username,
    required String password,
    MailServer? smtp,
    List<TrustedCertificate> trusted = const [],
  }) async {
    final a = MailAccount(id: 1, name: name, email: email, color: color);
    accounts = [a];
    _added.add(null);
    return a;
  }
}

Finder _field(String label) => find.descendant(
  of: find.bySemanticsLabel(label),
  matching: find.byType(TextField),
);

Future<void> _settle(WidgetTester tester) async {
  await tester.pumpAndSettle();
  await tester.pump(const Duration(milliseconds: 300));
  await tester.pumpAndSettle();
}

/// Lets the code step enter while its arc turns (it never settles).
Future<void> _wait(WidgetTester tester) async {
  for (var i = 0; i < 4; i++) {
    await tester.pump(const Duration(milliseconds: 300));
  }
}

/// First run up to "We found your space".
Future<_Joining> _found(
  WidgetTester tester, {
  bool phone = true,
  bool dark = false,
  ValueChanged<MailAccount>? onDone,
  bool home = false,
  _Joining? joining,
}) async {
  tester.view.physicalSize = phone
      ? const Size(390, 844)
      : const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = joining ?? (home ? _FirstRun() : _Joining());
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) => home
          ? MailHome(source: source)
          : AddAccountScreen(
              source: source,
              onDone: onDone ?? (_) {},
              now: () => _now,
            ),
    ),
  );
  await tester.pumpAndSettle();
  if (phone) {
    await tester.tap(find.text('Add an account'));
    await tester.pumpAndSettle();
  }
  await tester.tap(find.text('I already use Piuma on another device'));
  await tester.pumpAndSettle();
  expect(
    find.textContaining('If it holds your space, you\'ll link this device'),
    findsOneWidget,
  );
  await tester.enterText(find.byType(TextField).first, 'matteo@studio.it');
  await tester.pump();
  await tester.tap(find.text('Continue'));
  await tester.pumpAndSettle();
  await tester.enterText(_field('Password'), 'carta-120-opaca');
  await tester.pump();
  await tester.tap(find.text('Connect'));
  await _settle(tester);
  return source;
}

void main() {
  _scanTests();

  testWidgets('a new phone shows its code and is approved', (tester) async {
    MailAccount? done;
    final source = await _found(tester, onDone: (a) => done = a);
    expect(find.text('We found your space'), findsOneWidget);
    expect(find.text('3'), findsOneWidget);
    expect(find.text('accounts'), findsOneWidget);
    expect(
      find.text('End-to-end encrypted · updated yesterday at 18:30'),
      findsOneWidget,
    );
    expect(
      find.text(
        'For security, confirm from a device that\'s already paired: '
        'Matteo’s MacBook, active 2 hours ago.',
      ),
      findsOneWidget,
    );

    await tester.tap(find.text('Show code'));
    await _wait(tester);
    expect(find.text('Confirm on your computer'), findsOneWidget);
    expect(find.text('482 615'), findsOneWidget);
    expect(find.text('Expires in 5:00'), findsOneWidget);
    expect(
      find.text('Matteo’s MacBook will show “New phone wants to connect”'),
      findsOneWidget,
    );

    source.answerJoin();
    await _settle(tester);
    expect(find.text('Phone paired'), findsOneWidget);
    expect(find.text('Work'), findsWidgets);
    await tester.tap(find.text('Go to inbox'));
    expect(done?.email, 'matteo@studio.it');
    expect(source.syncState().on, isTrue);
  });

  testWidgets('Not me on the Mac stops the request', (tester) async {
    final source = await _found(tester);
    await tester.tap(find.text('Show code'));
    await _wait(tester);
    source.answerJoin(SyncProblem.refused);
    await _wait(tester);
    expect(
      find.text('Matteo’s MacBook said this wasn\'t you.'),
      findsOneWidget,
    );
    expect(find.text('Show a new code'), findsOneWidget);
    // Back returns to the space.
    await tester.tap(find.text('Back'));
    await _settle(tester);
    expect(find.text('We found your space'), findsOneWidget);
  });

  testWidgets('the recovery phrase opens the space', (tester) async {
    final source = await _found(tester);
    await tester.tap(find.text('Use recovery phrase'));
    await _settle(tester);
    expect(find.text('0 of 24 words'), findsOneWidget);
    final wrong = DemoMailSource.demoPhrase.split(' ').reversed.join(' ');
    await tester.enterText(find.byType(TextField), wrong);
    await tester.pump();
    expect(find.text('24 of 24 words'), findsOneWidget);
    await tester.tap(find.text('Continue'));
    await _settle(tester);
    expect(
      find.text(
        'These words don\'t open your space. Check them and try again.',
      ),
      findsOneWidget,
    );
    await tester.enterText(find.byType(TextField), DemoMailSource.demoPhrase);
    await tester.pump();
    await tester.tap(find.text('Continue'));
    await _settle(tester);
    expect(find.text('Phone paired'), findsOneWidget);
    expect(source.syncState().on, isTrue);
  });

  for (final phone in [true, false]) {
    final on = phone ? 'on the phone' : 'on the desktop';
    testWidgets('$on, a replaced recovery phrase asks for the newest', (
      tester,
    ) async {
      await _found(tester, phone: phone, joining: _Replaced());
      await tester.tap(find.text('Use recovery phrase'));
      await _settle(tester);
      await tester.enterText(find.byType(TextField), DemoMailSource.demoPhrase);
      await tester.pump();
      await tester.tap(find.text('Continue'));
      await _settle(tester);
      expect(
        find.textContaining('This recovery phrase was replaced'),
        findsOneWidget,
      );
      expect(find.textContaining('don\'t open your space'), findsNothing);
    });
  }

  testWidgets('on first run, the new account doesn\'t cut pairing short', (
    tester,
  ) async {
    final source = await _found(tester, home: true);
    expect(source.accounts, hasLength(1));
    expect(find.text('We found your space'), findsOneWidget);
    await tester.tap(find.text('Show code'));
    await _wait(tester);
    expect(find.text('Confirm on your computer'), findsOneWidget);
    source.answerJoin();
    await _settle(tester);
    expect(find.text('Phone paired'), findsOneWidget);
    await tester.tap(find.text('Go to inbox'));
    await _settle(tester);
    expect(find.byType(AddAccountScreen), findsNothing);
  });

  testWidgets('Back from the space goes on alone', (tester) async {
    await _found(tester);
    await tester.tap(find.text('Back'));
    await _settle(tester);
    expect(find.text('Account connected'), findsOneWidget);
  });

  for (final dark in [false, true]) {
    final name = dark ? 'dark' : 'light';
    testWidgets('phone pair found golden $name', (tester) async {
      await _found(tester, dark: dark);
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/phone_pair_found_$name.png'),
      );
    });
  }

  testWidgets('phone pair code golden', (tester) async {
    await _found(tester);
    await tester.tap(find.text('Show code'));
    await _wait(tester);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_pair_code_light.png'),
    );
    await tester.tap(find.text('Back'));
    await _settle(tester);
  });

  testWidgets('phone pair phrase golden', (tester) async {
    await _found(tester);
    await tester.tap(find.text('Use recovery phrase'));
    await _settle(tester);
    await tester.enterText(
      find.byType(TextField),
      DemoMailSource.demoPhrase.split(' ').take(10).join(' '),
    );
    await tester.pump();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_pair_phrase_light.png'),
    );
  });

  testWidgets('phone pair done golden', (tester) async {
    final source = await _found(tester);
    await tester.tap(find.text('Show code'));
    await tester.pump();
    source.answerJoin();
    await _settle(tester);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_pair_done_light.png'),
    );
  });

  testWidgets('a space that names no device says which kind confirms', (
    tester,
  ) async {
    await _found(tester, joining: _Nameless());
    expect(
      find.text(
        'For security, confirm from a device that\'s already paired: '
        'your computer, active 2 hours ago.',
      ),
      findsOneWidget,
    );
    await tester.tap(find.text('Show code'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(
      find.text(
        'Open Settings › Devices & sync on your computer and enter the code.',
      ),
      findsOneWidget,
    );
    expect(find.text('Waiting for your computer to confirm…'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('on the desktop too, the device to confirm on goes by kind', (
    tester,
  ) async {
    await _found(tester, phone: false, joining: _Nameless());
    expect(
      find.text(
        'For security, confirm from a device that\'s already paired: '
        'your computer, active 2 hours ago.',
      ),
      findsOneWidget,
    );
    await tester.tap(find.text('Show code'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(
      find.text(
        'Open Settings › Devices & sync on your computer and enter the code.',
      ),
      findsOneWidget,
    );
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('desktop pair found golden', (tester) async {
    await _found(tester, phone: false);
    expect(find.text('We found your space'), findsOneWidget);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/pair_found_light.png'),
    );
  });

  testWidgets('first run golden with the pairing line', (tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => AddAccountScreen(source: _Joining(), onDone: (_) {}),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add an account'));
    await tester.pumpAndSettle();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_first_run_pair_light.png'),
    );
  });
}

/// First run on a phone with a camera, up to "Link this phone".
Future<_Joining> _scan(WidgetTester tester) async {
  tester.view.physicalSize = const Size(390, 844);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = _Joining()..scans = true;
  await tester.pumpWidget(
    PiumaApp(
      home: (_, _) => AddAccountScreen(
        source: source,
        onDone: (_) {},
        now: () => _now,
        // The camera reads the Mac's code as soon as it opens.
        scanner: (context, onCode) => _FakeCamera(onCode: onCode),
      ),
    ),
  );
  await tester.pumpAndSettle();
  await tester.tap(find.text('Add an account'));
  await tester.pumpAndSettle();
  await tester.tap(find.text('I already use Piuma on another device'));
  await _settle(tester);
  return source;
}

class _FakeCamera extends StatelessWidget {
  const _FakeCamera({required this.onCode});
  final ValueChanged<ScannedPair> onCode;

  @override
  Widget build(BuildContext context) => GestureDetector(
    onTap: () => onCode(DemoMailSource.demoScan),
    child: const ColoredBox(key: ValueKey('camera'), color: Color(0xFF2A2C31)),
  );
}

/// Codes from two mailboxes, one scan after the other.
class _TwoCodes extends _Joining {
  final joined = <(int, String)>[];
  final added = <(String, String)>[];
  SyncProblem? problem;

  @override
  Future<MailAccount> addInviteAccount(
    ScannedPair code,
    String password,
  ) async {
    added.add((code.email, password));
    return MailAccount(
      id: added.length,
      name: code.email,
      email: code.email,
      color: const Color(0xFF000000),
    );
  }

  @override
  Future<void> joinWithInvite(int accountId, ScannedPair code) async {
    joined.add((accountId, code.link));
    if (problem case final p?) throw SyncFailure(p);
  }
}

void _scanTests() {
  testWidgets('another mailbox’s code forgets the first one’s account', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final source = _TwoCodes()
      ..scans = true
      ..problem = SyncProblem.expired;
    var next = const ScannedPair(link: 'first', email: 'matteo@posta.it');
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => AddAccountScreen(
          source: source,
          onDone: (_) {},
          now: () => _now,
          scanner: (context, onCode) => GestureDetector(
            onTap: () => onCode(next),
            child: const ColoredBox(
              key: ValueKey('camera'),
              color: Color(0xFF2A2C31),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('I already use Piuma'));
    await _settle(tester);
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    Future<void> scan() async {
      await tester.tap(find.byKey(const ValueKey('camera')));
      await _settle(tester);
    }

    Future<void> link(String password) async {
      await tester.enterText(_field('Password'), password);
      await tester.pump();
      await tester.tap(find.text('Link'));
      await _settle(tester);
    }

    Future<void> back() async {
      await tester.tap(find.bySemanticsLabel('Back'));
      await _settle(tester);
    }

    await scan();
    await link('one');
    expect(find.text('The code expired.'), findsOneWidget);

    // A fresh code of the same mailbox: signed in already, not again.
    await back();
    next = const ScannedPair(link: 'fresh', email: 'Matteo@posta.it');
    await scan();
    expect(find.text('The code expired.'), findsNothing);
    await tester.tap(find.text('Link'));
    await _settle(tester);
    expect(source.added, [('matteo@posta.it', 'one')]);
    expect(source.joined, [(1, 'first'), (1, 'fresh')]);

    // Another mailbox: its own password, its own account.
    await back();
    next = const ScannedPair(link: 'other', email: 'sara@studio.it');
    await scan();
    expect(tester.widget<TextField>(_field('Password')).controller!.text, '');
    source.problem = null;
    await link('two');
    expect(source.added.last, ('sara@studio.it', 'two'));
    expect(source.joined.last, (2, 'other'));
    expect(find.text('Phone paired'), findsOneWidget);
  });

  testWidgets('a camera that is refused can be tried again', (tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    var asked = 0;
    const channel = MethodChannel('plugins.flutter.io/camera');
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      asked++;
      throw PlatformException(code: 'CameraAccessDenied');
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final source = _Joining()..scans = true;
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) =>
            AddAccountScreen(source: source, onDone: (_) {}, now: () => _now),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('I already use Piuma'));
    await _settle(tester);
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    expect(find.textContaining('Piuma can\'t use the camera'), findsOneWidget);
    expect(asked, 1);
    await tester.tap(find.text('Try again'));
    await _settle(tester);
    expect(asked, 2);
    expect(find.text('Try again'), findsOneWidget);

    // Back from the system's settings it asks on its own.
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.paused,
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    await _settle(tester);
    expect(asked, 3);
    // The system's own question only makes the app inactive.
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await _settle(tester);
    expect(asked, 3);
  });

  group('“I already use Piuma” on the welcome page', () {
    Future<_Joining> welcome(WidgetTester tester, {required bool scans}) async {
      tester.view.physicalSize = const Size(390, 844);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final source = _Joining()..scans = scans;
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => AddAccountScreen(
            source: source,
            onDone: (_) {},
            now: () => _now,
            scanner: (context, onCode) => _FakeCamera(onCode: onCode),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('I already use Piuma'));
      await _settle(tester);
      return source;
    }

    final explains = find.textContaining('If it holds your space');

    testWidgets('scans a code where there is a camera; Back returns to it', (
      tester,
    ) async {
      await welcome(tester, scans: true);
      expect(find.text('Link this phone'), findsOneWidget);
      await tester.tap(find.bySemanticsLabel('Back'));
      await _settle(tester);
      expect(find.text('Add an account'), findsOneWidget);
      await tester.tap(find.text('I already use Piuma'));
      await _settle(tester);
      await tester.tap(find.text('Sign in instead'));
      await _settle(tester);
      expect(explains, findsOneWidget);
    });

    testWidgets('signs in where there is none', (tester) async {
      await welcome(tester, scans: false);
      expect(find.text('What’s your email?'), findsOneWidget);
      expect(explains, findsOneWidget);
      // Back and in again by the first button: nothing about a space.
      await tester.tap(find.bySemanticsLabel('Back'));
      await _settle(tester);
      await tester.tap(find.text('Add an account'));
      await _settle(tester);
      expect(explains, findsNothing);
    });
  });

  testWidgets('a phone links itself by scanning the Mac\'s code', (
    tester,
  ) async {
    final source = await _scan(tester);
    expect(find.text('Link this phone'), findsOneWidget);
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    expect(find.text('Point at the code on your computer'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('camera')));
    await _settle(tester);
    expect(find.text('One last step'), findsOneWidget);
    expect(find.text('matteo@posta.it'), findsOneWidget);
    await tester.enterText(_field('Password'), 'carta-120-opaca');
    await tester.pump();
    await tester.tap(find.text('Link'));
    await tester.pump();
    expect(find.text('Linking…'), findsOneWidget);
    source.answerJoin();
    await _settle(tester);
    expect(find.text('Phone paired'), findsOneWidget);
    expect(source.syncState().on, isTrue);
  });

  testWidgets('Sign in instead goes back to the form, to pair with digits', (
    tester,
  ) async {
    await _scan(tester);
    await tester.tap(find.text('Sign in instead'));
    await _settle(tester);
    expect(
      find.textContaining('If it holds your space, you\'ll link this device'),
      findsOneWidget,
    );
  });

  testWidgets('the server a code signs in at shows before the password', (
    tester,
  ) async {
    final source = await _scan(tester);
    source.server = const InviteServer(
      host: 'imap.example-mail.net',
      fromCode: true,
    );
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    await tester.tap(find.byKey(const ValueKey('camera')));
    await _settle(tester);
    expect(find.text('Signs in at imap.example-mail.net'), findsOneWidget);
    expect(
      find.textContaining('This server comes from the code'),
      findsOneWidget,
    );
  });

  testWidgets('the provider\'s own server shows without a caution', (
    tester,
  ) async {
    final source = await _scan(tester);
    source.server = const InviteServer(host: 'imap.posta.it', fromCode: false);
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    await tester.tap(find.byKey(const ValueKey('camera')));
    await _settle(tester);
    expect(find.text('Signs in at imap.posta.it'), findsOneWidget);
    expect(
      find.textContaining('This server comes from the code'),
      findsNothing,
    );
  });

  testWidgets('phone link this phone golden', (tester) async {
    await _scan(tester);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_pair_scan_light.png'),
    );
  });

  testWidgets('phone scanning golden', (tester) async {
    await _scan(tester);
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_pair_camera_light.png'),
    );
  });

  testWidgets('phone one last step golden', (tester) async {
    await _scan(tester);
    await tester.tap(find.text('Scan code'));
    await _settle(tester);
    await tester.tap(find.byKey(const ValueKey('camera')));
    await _settle(tester);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_pair_last_step_light.png'),
    );
  });

  testWidgets(
    'S2: adding any account checks for an existing space and reports lookup failures',
    (tester) async {
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      // 1) Even without tapping "I already use Piuma", an existing space is found.
      final foundSource = _Joining();
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => AddAccountScreen(
            source: foundSource,
            onDone: (_) {},
            now: () => _now,
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).first, 'matteo@studio.it');
      await tester.pump();
      await tester.tap(find.text('Continue'));
      await tester.pumpAndSettle();
      await tester.enterText(_field('Password'), 'carta-120-opaca');
      await tester.pump();
      await tester.tap(find.text('Connect'));
      await _settle(tester);
      expect(find.text('We found your space'), findsOneWidget);

      // 2) Lookup error is visibly reported on Account connected with Try again.
      final failing = _LookupFailing();
      await tester.pumpWidget(
        PiumaApp(
          key: const ValueKey('failing'),
          home: (_, _) => AddAccountScreen(
            source: failing,
            onDone: (_) {},
            now: () => _now,
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).first, 'matteo@studio.it');
      await tester.pump();
      await tester.tap(find.text('Continue'));
      await tester.pumpAndSettle();
      await tester.enterText(_field('Password'), 'carta-120-opaca');
      await tester.pump();
      await tester.tap(find.text('Connect'));
      await _settle(tester);
      expect(
        find.text('Couldn’t check for an existing sync space'),
        findsOneWidget,
      );
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/onboarding_lookup_error_light.png'),
      );
      // Once reachable, Try again finds the space.
      failing.failLookup = false;
      await tester.tap(find.text('Try again'));
      await _settle(tester);
      expect(find.text('We found your space'), findsOneWidget);
    },
  );

  testWidgets(
    'S14: scanning a QR invite for an OAuth mailbox starts OAuth instead of password',
    (tester) async {
      final source = await _scan(tester);
      source.server = const InviteServer(
        host: 'outlook.office365.com',
        fromCode: false,
        oauth: 'microsoft',
      );
      source.oauthProvidersList = const [
        OAuthProviderInfo(
          id: 'microsoft',
          name: 'Microsoft',
          builtIn: true,
          appPasswords: false,
          hasTenant: true,
        ),
      ];
      await tester.tap(find.text('Scan code'));
      await _settle(tester);
      await tester.tap(find.byKey(const ValueKey('camera')));
      await _settle(tester);
      expect(find.text('Sign in with Microsoft'), findsOneWidget);
      expect(_field('Password'), findsNothing);
      await tester.tap(find.text('Sign in with Microsoft'));
      await tester.pump();
      source.answerJoin();
      await _settle(tester);
      expect(find.text('Phone paired'), findsOneWidget);
      expect(source.oauthUsed, 'microsoft');
    },
  );
}

class _LookupFailing extends _Joining {
  bool failLookup = true;

  @override
  Future<SpaceFound?> findSpace(int accountId) async {
    if (failLookup) throw const SyncFailure(SyncProblem.offline);
    return super.findSpace(accountId);
  }
}
