import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/settings/organizing_page.dart';
import 'package:piuma_mail/settings/settings_screen.dart';

/// The grip that drags a folder.
Finder _grip(String name) => find.byWidgetPredicate(
  (w) => w is Semantics && w.properties.label == 'Drag to reorder $name',
);

/// A Thursday morning.
final _now = DateTime(2026, 10, 15, 10, 30);

Future<DemoMailSource> _pump(
  WidgetTester tester, {
  bool dark = false,
  bool phone = false,
  bool labels = false,
}) async {
  tester.view.physicalSize = phone
      ? const Size(390, 844)
      : const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = DemoMailSource(now: _now, labels: labels);
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) => SettingsScreen(
        source: source,
        onBack: () {},
        onAddAccount: () {},
        section: phone ? SettingsSection.accounts : SettingsSection.organizing,
        now: () => _now,
      ),
    ),
  );
  await tester.pumpAndSettle();
  if (phone) {
    await tester.ensureVisible(find.text('Organizing'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Organizing'));
    await tester.pumpAndSettle();
  }
  return source;
}

/// The phone's "Folders & labels" row, to its own page.
Future<void> _openFolders(WidgetTester tester) async {
  final row = find.bySemanticsLabel(RegExp(r'^Folders & labels, '));
  await tester.ensureVisible(row);
  await tester.pumpAndSettle();
  await tester.tap(row);
  await tester.pumpAndSettle();
}

Future<void> _softShadows(Future<void> Function() body) async {
  debugDisableShadows = false;
  try {
    await body();
  } finally {
    debugDisableShadows = true;
  }
}

void main() {
  setUpAll(() => initializeDateFormatting('en'));

  for (final phone in [false, true]) {
    final kind = phone ? 'phone' : 'desktop';
    testWidgets('$kind: zones, newsletters, folders & labels, and no rules', (
      tester,
    ) async {
      await _pump(tester, phone: phone, labels: true);
      expect(find.byType(OrganizingPage), findsOneWidget);
      expect(
        find.text('Zones, newsletters, folders and labels.'),
        findsOneWidget,
      );
      expect(find.byType(ZoneSwitches), findsOneWidget);
      expect(
        find.textContaining(RegExp('rule', caseSensitive: false)),
        findsNothing,
      );
      if (phone) await _openFolders(tester);
      // Every account's own folders, and the labels.
      expect(find.text('Folders & labels'), findsOneWidget);
      expect(find.text('Studio Nord'), findsOneWidget);
      expect(find.text('No folders of its own'), findsNWidgets(2));
      expect(find.text('shared across all accounts'), findsOneWidget);
    });

    testWidgets('$kind: read newsletters archive themselves, with a switch', (
      tester,
    ) async {
      final source = await _pump(tester, phone: phone);
      final toggle = find.bySemanticsLabel(
        'When a newsletter was read more than 7 days ago  →  archive. '
        'Built in · every account',
      );
      await tester.ensureVisible(toggle);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(source.archivesReadNewsletters, isFalse);
    });

    testWidgets('$kind: unopened newsletters archive nightly, with a switch', (
      tester,
    ) async {
      final source = await _pump(tester, phone: phone);
      final toggle = find.bySemanticsLabel(
        'Newsletters unopened for 30 days  →  archive. '
        'Nightly · 318 emails archived',
      );
      await tester.ensureVisible(toggle);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(source.archivesUnopenedNewsletters, isFalse);
    });
  }

  testWidgets('the phone list shows no value beside Organizing', (
    tester,
  ) async {
    await _pump(tester, phone: true);
    await tester.tap(find.bySemanticsLabel('Settings').first);
    await tester.pumpAndSettle();
    expect(find.bySemanticsLabel('Organizing'), findsOneWidget);
  });

  testWidgets('Folders & labels: the labels card renames a label', (
    tester,
  ) async {
    final source = await _pump(tester, labels: true);
    expect(find.text('Folders & labels'), findsOneWidget);
    final card = find.text('shared across all accounts');
    await tester.ensureVisible(card);
    await tester.pumpAndSettle();
    await tester.tap(find.text('To read'));
    await tester.pumpAndSettle();
    expect(find.text('Edit label'), findsOneWidget);
    await tester.enterText(find.byType(TextField).last, 'Later');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect((await source.labels()).map((x) => x.name), contains('Later'));
    expect(find.text('Later'), findsOneWidget);
  });

  testWidgets('folders show how many emails they hold', (tester) async {
    await _pump(tester);
    expect(find.text('Invoices'), findsOneWidget);
    expect(find.text('112'), findsOneWidget);
    expect(find.text('46'), findsOneWidget);
  });

  testWidgets('New folder makes one on the account and lists it', (
    tester,
  ) async {
    final source = await _pump(tester);
    source.refusedFolders.add('Trash');
    // Personal, Work, iCloud: Work is the second.
    await tester.ensureVisible(find.text('New folder').at(1));
    await tester.tap(find.text('New folder').at(1));
    await tester.pumpAndSettle();
    final name = find.bySemanticsLabel('New folder name');
    expect(name, findsOneWidget);
    await tester.enterText(find.byType(TextField).last, 'Trash');
    await tester.ensureVisible(find.text('Create'));
    await tester.tap(find.text('Create'));
    await tester.pumpAndSettle();
    expect(
      find.text("The server didn't make the folder. Try another name."),
      findsOneWidget,
    );
    await tester.enterText(find.byType(TextField).last, 'Quotes 2026');
    await tester.tap(find.text('Create'));
    await tester.pumpAndSettle();
    expect(find.text('Quotes 2026'), findsOneWidget);
    expect(find.text('Create'), findsNothing);
    expect((await source.folders(2)).last.name, 'Quotes 2026');
  });

  testWidgets('folders drag into a new order among their siblings', (
    tester,
  ) async {
    final source = await _pump(tester);
    Future<void> drag(String name, double dy) async {
      final grip = _grip(name);
      await tester.ensureVisible(grip);
      await tester.pumpAndSettle();
      final gesture = await tester.startGesture(
        tester.getCenter(grip),
        kind: PointerDeviceKind.mouse,
      );
      for (var i = 0; i < 8; i++) {
        await gesture.moveBy(Offset(0, dy / 8));
        await tester.pump();
      }
      await gesture.up();
      await tester.pumpAndSettle();
    }

    Future<List<String>> names() async => [
      for (final f in await source.folders(2)) f.name,
    ];

    // A subfolder only moves among its own siblings: past the last one
    // it stays last.
    await drag('Acme', 80);
    expect(await names(), [
      'Clients',
      'Studio Nord',
      'Acme',
      'Invoices',
      'Projects',
    ]);
    // A folder takes its subfolders along.
    await drag('Projects', -160);
    expect(await names(), [
      'Projects',
      'Clients',
      'Studio Nord',
      'Acme',
      'Invoices',
    ]);
    expect(
      tester.getTopLeft(_grip('Projects')).dy,
      lessThan(tester.getTopLeft(_grip('Clients')).dy),
    );
  });

  testWidgets('on the phone a finger holds the grip, then drags', (
    tester,
  ) async {
    final source = await _pump(tester, phone: true);
    await _openFolders(tester);
    final grip = _grip('Projects');
    await tester.ensureVisible(grip);
    await tester.pumpAndSettle();
    final gesture = await tester.startGesture(tester.getCenter(grip));
    await tester.pump(const Duration(milliseconds: 600));
    for (var i = 0; i < 8; i++) {
      await gesture.moveBy(const Offset(0, -5));
      await tester.pump();
    }
    await gesture.up();
    await tester.pumpAndSettle();
    expect(
      [for (final f in await source.folders(2)) f.name],
      ['Clients', 'Acme', 'Studio Nord', 'Projects', 'Invoices'],
    );
  });

  testWidgets('on the phone Folders & labels is a row to its own page', (
    tester,
  ) async {
    await _pump(tester, phone: true, labels: true);
    expect(find.byType(FoldersAndLabels), findsNothing);
    final folders = [
      for (final a in DemoMailSource(now: _now).accounts)
        ...await DemoMailSource(now: _now).folders(a.id),
    ].length;
    expect(
      find.bySemanticsLabel('Folders & labels, $folders folders · 5 labels'),
      findsOneWidget,
    );
    await _openFolders(tester);
    expect(find.byType(FoldersAndLabels), findsOneWidget);
    expect(find.text('shared across all accounts'), findsOneWidget);
    await tester.tap(find.bySemanticsLabel('Organizing'));
    await tester.pumpAndSettle();
    expect(find.byType(FoldersAndLabels), findsNothing);
    expect(find.byType(ZoneSwitches), findsOneWidget);
  });

  for (final dark in [false, true]) {
    final name = dark ? 'dark' : 'light';
    testWidgets('organizing labels golden $name', (tester) async {
      await _pump(tester, dark: dark, labels: true);
      await tester.ensureVisible(find.text('shared across all accounts'));
      await tester.pumpAndSettle();
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/organizing_labels_$name.png'),
      );
    }, tags: ['golden']);

    testWidgets('phone folders golden $name', (tester) async {
      await _pump(tester, dark: dark, phone: true, labels: true);
      await _openFolders(tester);
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/phone_folders_$name.png'),
      );
    }, tags: ['golden']);

    testWidgets('phone organizing golden $name', (tester) async {
      await _softShadows(() async {
        await _pump(tester, dark: dark, phone: true, labels: true);
        await expectLater(
          find.byType(MaterialApp),
          matchesGoldenFile('goldens/phone_organizing_$name.png'),
        );
      });
    }, tags: ['golden']);
  }
}
