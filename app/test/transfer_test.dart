import 'dart:async';
import 'dart:convert' show Utf8Encoder;
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/design/icons.dart';
import 'package:piuma_mail/design/look.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/onboarding/add_account_screen.dart';
import 'package:piuma_mail/settings/settings_screen.dart';
import 'package:piuma_mail/settings/transfer_page.dart';
import 'package:piuma_mail/widgets/button.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// Opens Settings › Import and export, with the file windows replaced.
Future<DemoMailSource> openTransfer(
  WidgetTester tester, {
  bool phone = false,
  bool dark = false,
  List<String>? saved,
  DemoMailSource? using,
}) async {
  tester.view.physicalSize = phone
      ? const Size(390, 844)
      : const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  pickTransferSaveLocation = (name, label, extensions) async {
    saved?.add(name);
    return '/tmp/piuma-test/$name';
  };
  phoneStagingPath = (name) async => '/tmp/piuma-test/$name';
  pickMailFiles = (label) async => ['/tmp/Takeout.mbox', '/tmp/loose.eml'];
  pickSettingsFile = (label) async => '/tmp/Piuma settings.json';
  final source = using ?? DemoMailSource(now: _now);
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) => SettingsScreen(
        source: source,
        onBack: () {},
        onAddAccount: () {},
        now: () => _now,
      ),
    ),
  );
  await tester.pumpAndSettle();
  if (phone) {
    await tester.scrollUntilVisible(
      find.text('Import and export'),
      200,
      scrollable: find.byType(Scrollable).first,
    );
    await tester.pumpAndSettle();
  }
  await tester.tap(find.text('Import and export'));
  await tester.pumpAndSettle();
  return source;
}

void main() {
  // The real ones, before a test replaces them.
  final realStagingPath = phoneStagingPath;
  final realStagingRoot = phoneStagingRoot;

  /// A staging root of the test's own, taken away when it ends.
  Directory stagingRoot() {
    final tmp = Directory.systemTemp.createTempSync('piuma-staging-');
    final root = Directory('${tmp.path}/export');
    phoneStagingRoot = () async => root;
    phoneStagingPath = realStagingPath;
    addTearDown(() {
      phoneStagingRoot = realStagingRoot;
      tmp.deleteSync(recursive: true);
    });
    return root;
  }

  testWidgets('Exporting a folder shows its progress, then a summary', (
    tester,
  ) async {
    final names = <String>[];
    final source = await openTransfer(tester, saved: names);
    expect(find.byType(TransferPage), findsOneWidget);
    final work = source.accounts.first;
    // The first account's inbox is picked from the start.
    expect(find.text('${work.name} › Inbox'), findsNWidgets(2));
    await tester.tap(find.text('ZIP of .eml'));
    await tester.pump();
    await tester.tap(find.text('Export…').first);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 900));
    expect(find.text('Exporting ${work.name} › Inbox'), findsOneWidget);
    expect(find.textContaining('496 messages'), findsOneWidget);
    expect(find.text('Cancel'), findsOneWidget);
    await tester.pumpAndSettle();
    expect(names.single, '${work.name} Inbox.zip');
    expect(find.text('Exported 1,238 messages'), findsOneWidget);
    expect(find.textContaining('only mail downloaded'), findsOneWidget);
    expect(
      find.textContaining('Quarterly report — never downloaded'),
      findsOneWidget,
    );
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsNothing);
  });

  testWidgets('Importing lists what was already there and what was skipped', (
    tester,
  ) async {
    await openTransfer(tester);
    await tester.tap(find.text('Choose files…'));
    await tester.pumpAndSettle();
    expect(find.text('Imported 1,180 messages'), findsOneWidget);
    expect(find.text('57 were already in the folder.'), findsOneWidget);
    expect(find.text('3 skipped:'), findsOneWidget);
    expect(
      find.textContaining('Takeout.mbox #214 — not an email'),
      findsOneWidget,
    );
    expect(
      find.textContaining('scan.eml — refused by the server'),
      findsOneWidget,
    );
  });

  testWidgets('Cancel stops an import and says it can carry on', (
    tester,
  ) async {
    await openTransfer(tester);
    await tester.tap(find.text('Choose files…'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Import stopped.'), findsOneWidget);
  });

  testWidgets('The folder to import into is picked from the account', (
    tester,
  ) async {
    final source = await openTransfer(tester);
    final first = source.accounts.first;
    // An account with folders of its own.
    late MailAccount work;
    late AccountFolder target;
    for (final a in source.accounts) {
      final own = (await source.folders(a.id))
          .where((f) => f.mailbox != 'INBOX' && f.selectable);
      if (own.isNotEmpty) {
        work = a;
        target = own.first;
        break;
      }
    }
    await tester.tap(find.text('${first.name} › Inbox').last);
    await tester.pumpAndSettle();
    // More than one account: the account first, then its folder.
    await tester.tap(find.text(work.name).last);
    await tester.pumpAndSettle();
    await tester.tap(find.text(target.name).last);
    await tester.pumpAndSettle();
    expect(find.text('${work.name} › ${target.name}'), findsOneWidget);
  });

  testWidgets('A settings file fills in accounts and brings signatures', (
    tester,
  ) async {
    await openTransfer(tester);
    await tester.ensureVisible(find.text('Import…'));
    await tester.tap(find.text('Import…'));
    await tester.pumpAndSettle();
    expect(find.text('In this file'), findsOneWidget);
    expect(find.text('Added'), findsOneWidget);
    expect(find.text('2 signatures'), findsOneWidget);
    await tester.ensureVisible(find.text('Apply signatures and appearance'));
    await tester.tap(find.text('Apply signatures and appearance'));
    await tester.pumpAndSettle();
    expect(find.text('1 signature added.'), findsOneWidget);
    expect(find.textContaining('waits for its account'), findsOneWidget);
    // Add opens the form filled in, waiting for the password.
    await tester.ensureVisible(find.text('Add'));
    await tester.tap(find.text('Add'));
    await tester.pumpAndSettle();
    expect(find.byType(AddAccountScreen), findsOneWidget);
    expect(
      find.text('https://api.fastmail.example/jmap/session'),
      findsOneWidget,
    );
  });

  testWidgets(
    'Applying a settings file shows groups, templates, labels, and waiting groups',
    (tester) async {
      final source = _Recording(now: _now)
        ..appliedOverride = const SettingsApplied(
          signaturesAdded: 1,
          groupsAdded: 2,
          groupsWaiting: 1,
          templatesAdded: 3,
          labelsAdded: 4,
        );
      await openTransfer(tester, using: source);
      await tester.ensureVisible(find.text('Import…'));
      await tester.tap(find.text('Import…'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.text('Apply signatures and appearance'));
      await tester.tap(find.text('Apply signatures and appearance'));
      await tester.pumpAndSettle();
      expect(find.text('1 signature added.'), findsOneWidget);
      expect(
        find.text('2 groups added · 3 templates added · 4 labels added'),
        findsOneWidget,
      );
      expect(
        find.text(
          '1 group waits for its accounts: apply again once they are added.',
        ),
        findsOneWidget,
      );
    },
  );

  testWidgets('A folder is exported from its More menu', (tester) async {
    final source = DemoMailSource(now: _now);
    pickTransferSaveLocation = (name, label, extensions) async => '/tmp/$name';
    final account = source.accounts.first;
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () => showExportFolder(
                context,
                source: source,
                account: account,
                folder: const AccountFolderForTest(),
              ),
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    expect(find.text('Export “Receipts”'), findsOneWidget);
    expect(find.text('1,240 emails, fetched whole from the server.'), findsOne);
    await tester.tap(find.text('Export…'));
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsOneWidget);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsNothing);
  });

  testWidgets('On the phone the page opens from the list', (tester) async {
    await openTransfer(tester, phone: true);
    expect(find.byType(TransferPage), findsOneWidget);
    await tester.tap(find.text('Export…').first);
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsOneWidget);
  });

  for (final phone in [false, true]) {
    for (final dark in [false, true]) {
      final name =
          'transfer_${phone ? 'phone' : 'desktop'}_${dark ? 'dark' : 'light'}';
      testWidgets('$name golden', (tester) async {
        await openTransfer(tester, phone: phone, dark: dark);
        await expectLater(
          find.byType(MaterialApp),
          matchesGoldenFile('goldens/$name.png'),
        );
      });
    }
  }

  test('File names never carry a path', () {
    expect(transferFileName('Work ../../etc', 'mbox'), 'Work etc.mbox');
    expect(transferFileName('A/B\\C', 'zip'), 'A B C.zip');
    expect(transferFileName('', 'mbox'), 'Mail.mbox');
    expect(transferFileName('Caffè', 'mbox'), 'Caffè.mbox');
  });

  test('File names stay short and never name a Windows device', () {
    final long = transferFileName('a' * 500, 'mbox');
    expect(long, '${'a' * 80}.mbox');
    // Three bytes a letter: 80 letters are still too many bytes.
    final wide = transferFileName('日' * 100, 'zip');
    expect(utf8Length(wide.substring(0, wide.length - 4)), 180);
    expect(wide, '${'日' * 60}.zip');
    expect(transferFileName('CON', 'mbox'), 'CON_.mbox');
    expect(transferFileName('nul', 'zip'), 'nul_.zip');
    expect(transferFileName('Com1', 'mbox'), 'Com1_.mbox');
    expect(transferFileName('Console', 'mbox'), 'Console.mbox');
  });

  testWidgets('An export goes on when the page is left, and its file settles', (
    tester,
  ) async {
    final settled = <String>[];
    final settle = TransferExtras.settle;
    TransferExtras.settle = (path) async {
      settled.add(path);
      return 'content://downloads/1';
    };
    addTearDown(() => TransferExtras.settle = settle);
    final source = await openTransfer(tester);
    await tester.tap(find.text('Export…').first);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.text('Cancel'), findsOneWidget);
    // Away to another page while it runs.
    await tester.tap(find.text('Storage'));
    await tester.pump();
    expect(find.byType(TransferPage), findsNothing);
    await tester.pump(const Duration(seconds: 3));
    await tester.pumpAndSettle();
    // It ended without the page, and its file moved all the same.
    expect(settled.single, endsWith('.mbox'));
    final job = source.currentTransfer!;
    expect(job.running, isFalse);
    expect(job.result!.path, 'content://downloads/1');
    // Back: the summary is there and the buttons work again.
    await tester.tap(find.text('Import and export'));
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsOneWidget);
    final export = tester.widget<PiumaButton>(
      find.widgetWithText(PiumaButton, 'Export…').first,
    );
    expect(export.onPressed, isNotNull);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    expect(source.currentTransfer, isNull);
  });

  test('No new job starts while an export still settles its file', () async {
    final settling = Completer<String>();
    final settle = TransferExtras.settle;
    TransferExtras.settle = (path) => settling.future;
    addTearDown(() => TransferExtras.settle = settle);
    final source = _Recording(now: _now);
    final first = source.track(
      'Exporting',
      true,
      Stream.value(
        const TransferUpdate(
          fraction: 1,
          result: TransferResult(export: true, done: 3, path: '/staged/a'),
        ),
      ),
    );
    await pumpEventQueue();
    // The engine is done, the file still moves into Downloads.
    expect(first.running, isTrue);
    var listened = false;
    final second = StreamController<TransferUpdate>(
      onListen: () => listened = true,
    );
    final heard = <TransferResult>[];
    final next = source.track(
      'Exporting again',
      true,
      second.stream,
      onResult: heard.add,
    );
    await pumpEventQueue();
    expect(listened, isFalse);
    expect(next.result!.busy, isTrue);
    expect(heard.single.busy, isTrue);
    expect(source.currentTransfer, same(first));
    // Stopping the one that never started stops nothing.
    source.stopTransfer(next);
    expect(source.cancels, 0);
    settling.complete('content://downloads/1');
    await pumpEventQueue();
    expect(first.result!.path, 'content://downloads/1');
    source.stopTransfer(first);
    expect(source.cancels, 0);
    // Never listened to: its close never completes.
    unawaited(second.close());
  });

  testWidgets('Two quick taps on Export start one export', (tester) async {
    final source = _Recording(now: _now);
    await openTransfer(tester, using: source);
    final windows = <Completer<String?>>[];
    pickTransferSaveLocation = (name, label, extensions) {
      final c = Completer<String?>();
      windows.add(c);
      return c.future;
    };
    await tester.tap(find.text('Export…').first);
    await tester.pump();
    await tester.tap(find.text('Export…').first);
    await tester.pump();
    expect(windows, hasLength(2));
    windows[0].complete('/tmp/piuma-test/one.mbox');
    await tester.pump();
    windows[1].complete('/tmp/piuma-test/two.mbox');
    await tester.pump();
    expect(source.exports, ['/tmp/piuma-test/one.mbox']);
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsOneWidget);
  });

  test('A new staging folder never takes one another export holds', () async {
    final root = stagingRoot();
    final grace = stagingGrace;
    addTearDown(() => stagingGrace = grace);
    // Left by a run that crashed: an old file, and a fresh empty folder
    // (maybe another export just starting).
    root.createSync(recursive: true);
    final crashed = Directory('${root.path}/jobold')..createSync();
    File('${crashed.path}/a.mbox.part')
      ..writeAsStringSync('x')
      ..setLastModifiedSync(DateTime.now().subtract(const Duration(days: 2)));
    final fresh = Directory('${root.path}/jobnew')..createSync();
    final first = await phoneStagingPath('one.mbox');
    final firstDir = File(first).parent;
    expect(crashed.existsSync(), isFalse);
    expect(fresh.existsSync(), isTrue);
    // Empty, as before the engine makes its file: a second export keeps
    // it, even with no grace at all.
    stagingGrace = Duration.zero;
    final second = await phoneStagingPath('two.json');
    expect(firstDir.existsSync(), isTrue);
    expect(File(second).parent.path, isNot(firstDir.path));
    // Released once over; a file that could not move stays.
    File(second).writeAsStringSync('{}');
    releaseStaging(second, kept: second);
    expect(File(second).existsSync(), isTrue);
    releaseStaging(first, kept: 'content://downloads/1');
    expect(firstDir.existsSync(), isFalse);
    // Cancelled or empty: the summary still names the staged path, but
    // nothing was written there, so the folder goes at once.
    final third = await phoneStagingPath('three.mbox');
    releaseStaging(third, kept: third);
    expect(File(third).parent.existsSync(), isFalse);
    // Not a staging folder: never touched.
    final elsewhere = Directory('${root.parent.path}/mine')..createSync();
    releaseStaging('${elsewhere.path}/x.mbox');
    expect(elsewhere.existsSync(), isTrue);
  });

  testWidgets('A settings export beside a mail export keeps its folder', (
    tester,
  ) async {
    final settle = TransferExtras.settle;
    var moved = 0;
    TransferExtras.settle = (path) async => 'content://downloads/${++moved}';
    addTearDown(() => TransferExtras.settle = settle);
    final source = _Recording(now: _now);
    await openTransfer(tester, phone: true, using: source);
    final root = stagingRoot();
    final exports = find.widgetWithText(PiumaButton, 'Export…');
    await tester.ensureVisible(exports.first);
    await tester.tap(exports.first);
    await tester.pump();
    final mail = File(source.exports.single).parent;
    expect(mail.existsSync(), isTrue);
    // The mail export runs; its folder is still empty (the engine has
    // not made its file yet) when the settings file is saved.
    await tester.ensureVisible(exports.last);
    await tester.tap(exports.last);
    await tester.pump();
    await tester.pump();
    expect(source.settings, hasLength(1));
    expect(source.mailFolderThere, [isTrue]);
    expect(mail.existsSync(), isTrue);
    expect(find.textContaining('Settings saved as'), findsOneWidget);
    // The settings folder went once its file moved; the mail one once
    // its export ended.
    expect(File(source.settings.single).parent.existsSync(), isFalse);
    await tester.pump(const Duration(seconds: 3));
    await tester.pumpAndSettle();
    expect(source.currentTransfer!.result!.done, 1238);
    expect(mail.existsSync(), isFalse);
    expect(root.listSync(), isEmpty);
  });

  testWidgets('Two quick taps on a folder’s Export start one export', (
    tester,
  ) async {
    final source = _Recording(now: _now);
    final windows = <Completer<String?>>[];
    pickTransferSaveLocation = (name, label, extensions) {
      final c = Completer<String?>();
      windows.add(c);
      return c.future;
    };
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () => showExportFolder(
                context,
                source: source,
                account: source.accounts.first,
                folder: const AccountFolderForTest(),
              ),
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Export…'));
    await tester.pump();
    await tester.tap(find.text('Export…'), warnIfMissed: false);
    await tester.pump();
    expect(windows, hasLength(1));
    windows.single.complete('/tmp/piuma-test/one.mbox');
    await tester.pump();
    expect(source.exports, ['/tmp/piuma-test/one.mbox']);
    // Its progress, not a busy summary.
    expect(find.text('Cancel'), findsOneWidget);
    await tester.pump(const Duration(seconds: 3));
    await tester.pumpAndSettle();
    expect(find.text('Exported 1,238 messages'), findsOneWidget);
  });

  testWidgets('A finished import refreshes its folder', (tester) async {
    final source = _Recording(now: _now);
    await openTransfer(tester, using: source);
    await tester.tap(find.text('Choose files…'));
    await tester.pumpAndSettle();
    expect(find.text('Imported 1,180 messages'), findsOneWidget);
    expect(source.refreshed, [(source.accounts.first.id, 'INBOX')]);
  });

  testWidgets('An import stopped partway shows a warning, not a check', (
    tester,
  ) async {
    final source = _Recording(now: _now, partial: true);
    await openTransfer(tester, using: source);
    await tester.tap(find.text('Choose files…'));
    await tester.pumpAndSettle();
    expect(find.text('Imported 40 messages'), findsOneWidget);
    final icons = tester
        .widgetList<PiumaIconView>(find.byType(PiumaIconView))
        .map((i) => i.icon);
    expect(icons, contains(PiumaIcon.warning));
    expect(icons, isNot(contains(PiumaIcon.check)));
  });

  testWidgets('Applied settings change the look at once', (tester) async {
    final source = _Recording(now: _now);
    await openTransfer(tester, using: source);
    expect(
      Theme.of(tester.element(find.byType(TransferPage))).brightness,
      Brightness.light,
    );
    await tester.ensureVisible(find.text('Import…'));
    await tester.tap(find.text('Import…'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Apply signatures and appearance'));
    await tester.tap(find.text('Apply signatures and appearance'));
    await tester.pumpAndSettle();
    expect(find.text('1 signature added.'), findsOneWidget);
    final page = tester.element(find.byType(TransferPage));
    expect(PiumaLook.of(page).theme, ThemeChoice.dark);
    expect(Theme.of(page).brightness, Brightness.dark);
  });

  testWidgets('Settings that fail to apply say so', (tester) async {
    final source = _Recording(now: _now, applyFails: true);
    await openTransfer(tester, using: source);
    await tester.ensureVisible(find.text('Import…'));
    await tester.tap(find.text('Import…'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Apply signatures and appearance'));
    await tester.tap(find.text('Apply signatures and appearance'));
    await tester.pumpAndSettle();
    expect(find.text('Couldn’t apply the settings.'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}

int utf8Length(String s) => const Utf8Encoder().convert(s).length;

/// The demo, remembering what an import refreshed, and answering as told.
class _Recording extends DemoMailSource {
  _Recording({super.now, this.partial = false, this.applyFails = false});

  final bool partial;
  final bool applyFails;
  final refreshed = <(int, String)>[];
  final exports = <String>[];
  final settings = <String>[];

  /// For each settings file saved: whether the mail export's staging
  /// folder was still there.
  final mailFolderThere = <bool>[];
  int cancels = 0;

  @override
  Future<void> exportSettings(String path) async {
    settings.add(path);
    if (exports.isNotEmpty) {
      mailFolderThere.add(File(exports.last).parent.existsSync());
    }
    File(path).writeAsStringSync('{}');
  }

  @override
  Stream<TransferUpdate> exportFolder(
    int accountId,
    String mailbox,
    MailFileFormat format,
    String path,
  ) {
    exports.add(path);
    return super.exportFolder(accountId, mailbox, format, path);
  }

  @override
  void cancelTransfer() {
    cancels++;
    super.cancelTransfer();
  }

  @override
  Future<void> refreshFolder(int accountId, String mailbox) async {
    refreshed.add((accountId, mailbox));
  }

  @override
  Stream<TransferUpdate> importMail(
    int accountId,
    String mailbox,
    List<String> paths,
  ) {
    if (!partial) return super.importMail(accountId, mailbox, paths);
    return Stream.value(
      const TransferUpdate(
        fraction: 0.3,
        messages: 40,
        result: TransferResult(
          export: false,
          done: 40,
          error: 'the server went away',
        ),
      ),
    );
  }

  @override
  Future<SettingsApplied> applySettingsFile(
    String path, {
    required bool appearance,
  }) async {
    if (applyFails) throw StateError('disk full');
    return appliedOverride ??
        const SettingsApplied(
          signaturesAdded: 1,
          appearance: Appearance(theme: ThemeChoice.dark),
        );
  }

  SettingsApplied? appliedOverride;
}

/// A folder of the demo's first account.
class AccountFolderForTest extends AccountFolder {
  const AccountFolderForTest() : super(mailbox: 'Receipts', name: 'Receipts');
}
