import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';
import 'package:piuma_mail/inbox/attachments.dart';
import 'package:piuma_mail/inbox/newsletters.dart';
import 'package:piuma_mail/inbox/vault.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/widgets/button.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// A store that can't be read while [broken], or that holds nothing while
/// [empty].
class _Broken extends DemoMailSource {
  _Broken() : super(now: _now);
  bool broken = true, empty = false;
  int reads = 0;

  /// Holds the reads until the test ends them, when set.
  List<Completer<void>>? holds;

  Future<List<T>> _read<T>(Future<List<T>> Function() read) async {
    reads++;
    if (holds case final holds?) {
      final answer = Completer<void>();
      holds.add(answer);
      await answer.future;
    }
    if (broken) throw StateError('can’t be read');
    return empty ? <T>[] : read();
  }

  @override
  Future<List<VaultCard>> vaultCards({int? account}) =>
      _read(() => super.vaultCards(account: account));
  @override
  Future<List<AttachedFile>> attachedFiles({int? account}) =>
      _read(() => super.attachedFiles(account: account));
  @override
  Future<List<Newsletter>> newsletters(int from, int count, {int? account}) =>
      _read(() => super.newsletters(from, count, account: account));

  /// The mail changed: open pages read again.
  Future<void> changed() => super.setSeen(const [], true);
}

typedef _Page = ({
  String failed,

  /// What the page says when there is nothing.
  String empty,

  /// Something it shows once it loads.
  Finder Function() shown,
  Widget Function(MailSource source) desktop,
  Widget Function(MailSource source) phone,
});

final _pages = <String, _Page>{
  'Vault': (
    failed: 'Couldn’t show your Vault.',
    empty: 'Parcels, spending, trips and more show up here',
    shown: () => find.text('Needs you'),
    desktop: (s) =>
        VaultBoard(source: s, now: () => _now, onOpen: (_) {}, onToast: (_) {}),
    phone: (s) => PhoneVault(
      source: s,
      now: () => _now,
      onBack: () {},
      onOpen: (_) {},
      onToast: (_) {},
      onCategory: (_) {},
    ),
  ),
  'Attachments': (
    failed: 'Couldn’t show your files.',
    empty: 'Files you receive show up here',
    shown: () => find.text('This week'),
    desktop: (s) => AttachmentBoard(
      source: s,
      now: () => _now,
      onOpen: (_) {},
      onToast: (_) {},
    ),
    phone: (s) => PhoneAttachments(
      source: s,
      now: () => _now,
      onBack: () {},
      onOpen: (_) {},
      onToast: (_) {},
    ),
  ),
  'Newsletters': (
    failed: 'Couldn’t show your newsletters.',
    empty: 'No newsletters',
    shown: () => find.text('Why the calmest interfaces are also the fastest'),
    desktop: (s) =>
        NewsletterList(source: s, now: () => _now, onSelect: (_) {}),
    phone: (s) => PhoneNewsletters(
      source: s,
      now: () => _now,
      onBack: () {},
      onOpen: (_) {},
    ),
  ),
};

Future<void> _show(WidgetTester tester, Widget page, {required bool phone}) {
  tester.view.physicalSize = phone
      ? const Size(390, 844)
      : const Size(1180, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  return tester.pumpWidget(PiumaApp(home: (_, _) => Scaffold(body: page)));
}

Future<void> _settle(WidgetTester tester) async {
  await tester.pumpAndSettle();
  await tester.pump(const Duration(seconds: 1));
  await tester.pumpAndSettle();
}

void main() {
  setUpAll(() => initializeDateFormatting('en'));

  for (final MapEntry(key: name, value: page) in _pages.entries) {
    for (final phone in [false, true]) {
      final where = '$name on the ${phone ? 'phone' : 'desktop'}';
      final build = phone ? page.phone : page.desktop;

      testWidgets('$where: a failed load says so, and tries again', (
        tester,
      ) async {
        final source = _Broken();
        await _show(tester, build(source), phone: phone);
        await _settle(tester);
        expect(find.text(page.failed), findsOneWidget);
        expect(find.textContaining(page.empty), findsNothing);
        final button = find.widgetWithText(PiumaButton, 'Try again');
        expect(button, findsOneWidget);
        // Announced when it comes.
        expect(
          tester
              .getSemantics(find.text(page.failed))
              .flagsCollection
              .isLiveRegion,
          isTrue,
        );

        // Still failing: still said, on every frame of the way. Asked twice,
        // it is read once.
        final before = source.reads;
        final holds = source.holds = [];
        await tester.tap(button);
        await tester.pump();
        await tester.tap(button);
        await tester.pump();
        expect(find.text(page.failed), findsOneWidget);
        expect(source.reads, before + 1);
        source.holds = null;
        holds.single.complete();
        await _settle(tester);
        expect(find.text(page.failed), findsOneWidget);
        expect(find.textContaining(page.empty), findsNothing);

        source.broken = false;
        await tester.tap(button);
        await _settle(tester);
        expect(find.text(page.failed), findsNothing);
        expect(button, findsNothing);
        expect(page.shown(), findsWidgets);
      });

      testWidgets('$where: a failed reload keeps what was shown', (
        tester,
      ) async {
        final source = _Broken()..broken = false;
        await _show(tester, build(source), phone: phone);
        await _settle(tester);
        expect(page.shown(), findsWidgets);

        source.broken = true;
        final before = source.reads;
        await source.changed();
        await _settle(tester);
        expect(source.reads, greaterThan(before));
        expect(page.shown(), findsWidgets);
        expect(find.text(page.failed), findsNothing);

        // Opened again while it fails: what was last read.
        await tester.pumpWidget(const SizedBox());
        await _show(tester, build(source), phone: phone);
        await _settle(tester);
        expect(page.shown(), findsWidgets);
        expect(find.text(page.failed), findsNothing);
      });

      for (final empty in [false, true]) {
        testWidgets('$where: a read that answers after a later one failed '
            '${empty ? 'and found nothing doesn’t say so' : 'shows'}', (
          tester,
        ) async {
          final source = _Broken()
            ..broken = false
            ..empty = empty;
          final holds = source.holds = [];
          await _show(tester, build(source), phone: phone);
          await source.changed();
          await tester.pump();
          expect(holds, hasLength(2));
          holds[1].completeError(StateError('can’t be read'));
          await _settle(tester);
          expect(find.text(page.failed), findsOneWidget);
          holds[0].complete();
          await _settle(tester);
          expect(find.textContaining(page.empty), findsNothing);
          expect(find.text(page.failed), empty ? findsOneWidget : findsNothing);
          if (!empty) expect(page.shown(), findsWidgets);
        });
      }

      testWidgets('$where: nothing there is said only once it was read', (
        tester,
      ) async {
        final source = _Broken()
          ..broken = false
          ..empty = true;
        await _show(tester, build(source), phone: phone);
        await _settle(tester);
        expect(find.textContaining(page.empty), findsOneWidget);
        expect(find.text(page.failed), findsNothing);

        source.broken = true;
        await source.changed();
        await _settle(tester);
        expect(find.textContaining(page.empty), findsNothing);
        expect(find.text(page.failed), findsOneWidget);
      });
    }
  }

  testWidgets('a Vault category on the phone says it too', (tester) async {
    final source = _Broken();
    await _show(
      tester,
      PhoneVaultPage(
        source: source,
        now: () => _now,
        category: VaultCategory.parcels,
        onBack: () {},
        onOpen: (_) {},
        onToast: (_) {},
        onCategory: (_) {},
      ),
      phone: true,
    );
    await _settle(tester);
    expect(find.text('Couldn’t show your Vault.'), findsOneWidget);
    source.broken = false;
    await tester.tap(find.text('Try again'));
    await _settle(tester);
    expect(find.text('Couldn’t show your Vault.'), findsNothing);
  });
}
