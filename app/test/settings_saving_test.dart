import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/mail/translator.dart';
import 'package:piuma_mail/l10n/app_localizations.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/settings/saving.dart';
import 'package:piuma_mail/settings/settings_screen.dart';
import 'package:piuma_mail/settings/account_page.dart';
import 'package:piuma_mail/settings/away_page.dart';
import 'package:piuma_mail/widgets/text_field.dart';
import 'package:piuma_mail/settings/signatures_page.dart';
import 'package:piuma_mail/settings/templates_page.dart';
import 'package:piuma_mail/widgets/switch.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

const _notSaved =
    'That change wasn’t saved, so it’s back as it was. Try again.';

/// A store that can't be written to while [broken].
class _Broken extends DemoMailSource {
  _Broken() : super(now: _now);
  bool broken = true;

  Future<void> _write(Future<void> Function() save) async {
    if (broken) throw StateError('disk full');
    await save();
  }

  @override
  Future<void> setPrivacySettings(PrivacySettings settings) =>
      _write(() => super.setPrivacySettings(settings));
  @override
  Future<void> setTrusted(String email, bool trusted) =>
      _write(() => super.setTrusted(email, trusted));
  @override
  Future<void> setNotifySettings(NotifySettings settings) =>
      _write(() => super.setNotifySettings(settings));
  @override
  Future<void> setFeatureSettings(FeatureSettings settings) =>
      _write(() => super.setFeatureSettings(settings));
  @override
  Future<void> setArchiveReadNewsletters(bool on) =>
      _write(() => super.setArchiveReadNewsletters(on));
  @override
  Future<void> setUnopenedNewsletters(bool on) =>
      _write(() => super.setUnopenedNewsletters(on));
  @override
  Future<void> setCheckConflicts(bool on) =>
      _write(() => super.setCheckConflicts(on));
  @override
  Future<void> setFindDates(bool on) => _write(() => super.setFindDates(on));

  /// Holds the calendars' saves until the test ends them, when set.
  List<Completer<void>>? saves;

  @override
  Future<void> setCalendarAvailability(int id, bool on) async {
    if (saves case final saves?) {
      final save = Completer<void>();
      saves.add(save);
      await save.future;
      return super.setCalendarAvailability(id, on);
    }
    return _write(() => super.setCalendarAvailability(id, on));
  }

  @override
  Future<void> setReplyAsWritten(bool on) =>
      _write(() => super.setReplyAsWritten(on));

  /// Holds the saves of accounts, signatures and the contacts' switch until
  /// the test ends them, when set.
  List<Completer<void>>? holds;

  Future<void> _hold() async {
    if (holds case final holds?) {
      final save = Completer<void>();
      holds.add(save);
      await save.future;
    }
  }

  @override
  Future<MailAccount> updateAccount(MailAccount account) async {
    await _hold();
    if (broken) throw StateError('disk full');
    return super.updateAccount(account);
  }

  @override
  Future<void> setSignInAlert(int accountId, bool on) =>
      _write(() => super.setSignInAlert(accountId, on));
  @override
  Future<int> saveSignature(MailSignature signature) async {
    await _hold();
    if (broken) throw StateError('disk full');
    return super.saveSignature(signature);
  }

  @override
  Future<void> deleteSignature(int id) =>
      _write(() => super.deleteSignature(id));

  /// The contacts' status can't be read either.
  bool mute = false;

  @override
  Future<ContactsStatus> contactsStatus(int accountId) async {
    if (mute) throw StateError('can’t be read');
    return super.contactsStatus(accountId);
  }

  @override
  Future<ContactsStatus> setContactsOn(int accountId, bool on) async {
    await _hold();
    if (broken) throw StateError('disk full');
    return super.setContactsOn(accountId, on);
  }

  @override
  Future<AwaySaved> setAwayMessage(int accountId, AwayMessage message) async {
    if (broken) throw StateError('offline');
    return super.setAwayMessage(accountId, message);
  }

  @override
  Future<void> saveDesktopSettings(DesktopSettings settings) =>
      _write(() => super.saveDesktopSettings(settings));
}

/// Pairs that can't be read, or removed.
class _Pairs extends TranslateEngine {
  bool unreadable = false, stuck = false;
  final pairs = [const DownloadedPair('de', 'en', 24 << 20)];

  @override
  Future<PairStatus> status(String from, String to) async => PairStatus.ready;
  @override
  Future<List<DownloadedPair>> downloaded() async =>
      unreadable ? throw StateError('unreadable') : List.of(pairs);
  @override
  Future<void> remove(DownloadedPair pair) async =>
      stuck ? throw StateError('in use') : pairs.remove(pair);
  @override
  Future<List<String>> translate(
    List<String> texts, {
    required String from,
    required String to,
    ValueChanged<double>? progress,
  }) async => texts;
}

Future<_Broken> _show(
  WidgetTester tester,
  SettingsSection section, {
  Size size = const Size(1440, 900),
  VoidCallback? onBack,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = _Broken();
  await tester.pumpWidget(
    PiumaApp(
      home: (_, _) => SettingsScreen(
        source: source,
        onBack: onBack ?? () {},
        onAddAccount: () {},
        section: section,
        now: () => _now,
      ),
    ),
  );
  await tester.pumpAndSettle();
  return source;
}

Finder _switch(String label) =>
    find.byWidgetPredicate((w) => w is PiumaSwitch && w.label == label);

bool _on(WidgetTester tester, String label) =>
    tester.widget<PiumaSwitch>(_switch(label)).value;

Future<void> _turn(WidgetTester tester, String label) async {
  await tester.ensureVisible(_switch(label));
  await tester.pumpAndSettle();
  await tester.tap(_switch(label));
  await tester.pump();
}

/// The notice at the foot goes, for the next one.
Future<void> _forget(WidgetTester tester) async {
  await tester.pumpAndSettle();
  await tester.pump(const Duration(seconds: 5));
  await tester.pumpAndSettle();
  expect(find.byType(SnackBar), findsNothing);
}

void main() {
  setUpAll(() => initializeDateFormatting('en'));

  for (final (name, size) in [
    ('desktop', const Size(1440, 900)),
    ('phone', const Size(390, 844)),
  ]) {
    group('a change that isn’t saved, on the $name,', () {
      final cases = {
        SettingsSection.privacy: ['Block remote images', 'Website icons'],
        SettingsSection.notifications: ['Weekends, all day'],
        SettingsSection.reading: ['In short'],
        SettingsSection.groups: ['Always reply from the address they wrote to'],
      };
      for (final MapEntry(key: section, value: labels) in cases.entries) {
        testWidgets('goes back and says so: ${section.name}', (tester) async {
          final source = await _show(tester, section, size: size);
          for (final label in labels) {
            final before = _on(tester, label);
            await _turn(tester, label);
            await tester.pumpAndSettle();
            expect(_on(tester, label), before, reason: label);
            expect(find.text(_notSaved), findsOneWidget, reason: label);
            await _forget(tester);

            source.broken = false;
            await _turn(tester, label);
            await tester.pumpAndSettle();
            expect(_on(tester, label), !before, reason: label);
            expect(find.byType(SnackBar), findsNothing);
            source.broken = true;
          }
        });
      }
    });
  }

  testWidgets('organizing and calendars go back too', (tester) async {
    for (final section in [
      SettingsSection.organizing,
      SettingsSection.calendars,
    ]) {
      await tester.pumpWidget(const SizedBox());
      await _show(tester, section);
      final labels = {
        for (final s in tester.widgetList<PiumaSwitch>(
          find.byType(PiumaSwitch),
        ))
          s.label: s.value,
      };
      expect(labels.length, greaterThan(3));
      for (final MapEntry(key: label, value: before) in labels.entries) {
        if (_switch(label).evaluate().length != 1) continue;
        await _turn(tester, label);
        await tester.pumpAndSettle();
        expect(_on(tester, label), before, reason: label);
        expect(find.text(_notSaved), findsOneWidget, reason: label);
        await _forget(tester);
      }
    }
  });

  testWidgets('two quick changes end as they were kept', (tester) async {
    final source = await _show(tester, SettingsSection.privacy);
    final images = _on(tester, 'Block remote images');
    final icons = _on(tester, 'Website icons');
    // The first fails while the second, which holds both, is kept.
    await tester.ensureVisible(_switch('Website icons'));
    await tester.pumpAndSettle();
    tester.widget<PiumaSwitch>(_switch('Block remote images')).onChanged!(
      !images,
    );
    source.broken = false;
    await tester.pump();
    tester.widget<PiumaSwitch>(_switch('Website icons')).onChanged!(!icons);
    await tester.pumpAndSettle();
    final kept = await source.privacySettings();
    expect(kept.websiteIcons, !icons);
    expect(_on(tester, 'Website icons'), kept.websiteIcons);
    expect(_on(tester, 'Block remote images'), kept.blockImages);
    await _forget(tester);
  });

  testWidgets('a calendar’s crossed changes end as they were kept', (
    tester,
  ) async {
    final source = await _show(tester, SettingsSection.calendars);
    final calendar = (await source.calendarSources()).first.calendars.first;
    final before = calendar.availability;
    final label = tester
        .widgetList<PiumaSwitch>(find.byType(PiumaSwitch))
        .map((s) => s.label)
        .firstWhere((label) => label.contains(calendar.name));
    void turn(bool on) =>
        tester.widget<PiumaSwitch>(_switch(label)).onChanged!(on);
    Future<List<Completer<void>>> twice() async {
      final saves = source.saves = [];
      turn(!before);
      await tester.pump();
      turn(before);
      await tester.pump();
      return saves;
    }

    // The first fails after the second was kept.
    var saves = await twice();
    saves[1].complete();
    await tester.pump();
    saves[0].completeError(StateError('disk full'));
    await tester.pumpAndSettle();
    expect(_on(tester, label), before);
    await _forget(tester);

    // Both fail.
    saves = await twice();
    saves[0].completeError(StateError('disk full'));
    await tester.pump();
    saves[1].completeError(StateError('disk full'));
    await tester.pumpAndSettle();
    expect(_on(tester, label), before);
    await _forget(tester);
  });

  group('downloaded languages', () {
    late _Pairs engine;
    setUp(() => Translator.engine = engine = _Pairs());
    tearDown(() => Translator.engine = const NoTranslation());

    testWidgets('that can’t be read say so, and are asked for again', (
      tester,
    ) async {
      engine.unreadable = true;
      await _show(tester, SettingsSection.reading);
      final failed = find.text(
        'Couldn’t read the languages downloaded for translation.',
      );
      await tester.scrollUntilVisible(
        failed,
        300,
        scrollable: find.byType(Scrollable).last,
      );
      engine.unreadable = false;
      await tester.ensureVisible(find.text('Try again'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Try again'));
      await tester.pumpAndSettle();
      expect(failed, findsNothing);
      expect(find.text('German → English'), findsOneWidget);
    });

    testWidgets('one that can’t be removed comes back', (tester) async {
      engine.stuck = true;
      await _show(tester, SettingsSection.reading);
      final remove = find.text('Remove');
      await tester.scrollUntilVisible(
        remove,
        300,
        scrollable: find.byType(Scrollable).last,
      );
      await tester.pumpAndSettle();
      await tester.tap(remove);
      await tester.pumpAndSettle();
      expect(find.text('German → English'), findsOneWidget);
      expect(
        find.text('Couldn’t remove German → English. Try again.'),
        findsOneWidget,
      );
      await _forget(tester);
      engine.stuck = false;
      await tester.tap(remove);
      await tester.pumpAndSettle();
      expect(find.text('German → English'), findsNothing);
    });
  });

  testWidgets('a save that ends after a later one failed is what shows', (
    tester,
  ) async {
    await tester.pumpWidget(
      const MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        home: Scaffold(),
      ),
    );
    final context = tester.element(find.byType(Scaffold));
    final setting = SavedSetting(0);
    final saves = <int, Completer<void>>{};
    Future<void> change(int to) => setting.change(
      context,
      to,
      setState: (f) => f(),
      save: (v) => (saves[v] = Completer<void>()).future,
    );
    final one = change(1), two = change(2);
    expect(setting.value, 2);
    saves[2]!.completeError(StateError('disk full'));
    await two;
    expect(setting.value, 0);
    saves[1]!.complete();
    await one;
    expect(setting.value, 1);
    await tester.pumpAndSettle(const Duration(seconds: 5));
  });

  testWidgets('a save that fails under a later change is not said', (
    tester,
  ) async {
    await tester.pumpWidget(
      const MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        home: Scaffold(),
      ),
    );
    final context = tester.element(find.byType(Scaffold));
    final setting = SavedSetting(0);
    final saves = <int, Completer<void>>{};
    Future<void> change(int to) => setting.change(
      context,
      to,
      setState: (f) => f(),
      save: (v) => (saves[v] = Completer<void>()).future,
    );
    final one = change(1), two = change(2);
    saves[1]!.completeError(StateError('disk full'));
    await one;
    await tester.pump();
    expect(find.byType(SnackBar), findsNothing);
    saves[2]!.complete();
    await two;
    await tester.pump();
    expect(setting.value, 2);
    expect(find.byType(SnackBar), findsNothing);

    // The last one is what the page shows: said.
    final three = change(3);
    saves[3]!.completeError(StateError('disk full'));
    await three;
    await tester.pump();
    expect(setting.value, 2);
    expect(find.text(_notSaved), findsOneWidget);
    await _forget(tester);
  });

  group('Esc in Settings on the desktop', () {
    // The first page: the accounts.
    final first = find.textContaining('Color shows where each email');

    Future<void> esc(WidgetTester tester) async {
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
    }

    testWidgets('goes to the first page, then closes', (tester) async {
      var closed = 0;
      await _show(tester, SettingsSection.accounts, onBack: () => closed++);
      await tester.tap(find.text('Privacy & security'));
      await tester.pumpAndSettle();
      expect(find.byType(PrivacyPage), findsOneWidget);
      await esc(tester);
      expect(closed, 0);
      expect(find.byType(PrivacyPage), findsNothing);
      expect(first, findsOneWidget);
      await esc(tester);
      expect(closed, 1);
    });

    testWidgets('goes from the templates to Writing first', (tester) async {
      var closed = 0;
      await _show(tester, SettingsSection.templates, onBack: () => closed++);
      expect(find.byType(TemplatesPage), findsOneWidget);
      await esc(tester);
      expect(find.byType(TemplatesPage), findsNothing);
      expect(find.byType(SignaturesPage), findsOneWidget);
      await esc(tester);
      expect(find.byType(SignaturesPage), findsNothing);
      expect((closed, first.evaluate().length), (0, 1));
      await esc(tester);
      expect(closed, 1);
    });

    testWidgets('leaves an account’s details one page at a time', (
      tester,
    ) async {
      var closed = 0;
      await _show(tester, SettingsSection.accounts, onBack: () => closed++);
      await tester.tap(find.bySemanticsLabel(RegExp('matteo@studio.it')).first);
      await tester.pumpAndSettle();
      expect(first, findsNothing);
      await esc(tester);
      expect((closed, first.evaluate().length), (0, 1));
      await esc(tester);
      expect(closed, 1);
    });
  });

  for (final (name, size) in [
    ('desktop', const Size(1440, 900)),
    ('phone', const Size(390, 844)),
  ]) {
    Future<_Broken> account(WidgetTester tester) async {
      final source = await _show(tester, SettingsSection.accounts, size: size);
      await tester.tap(find.text('Work').first);
      await tester.pumpAndSettle();
      expect(find.byType(AccountPage), findsOneWidget);
      return source;
    }

    Finder field(int i) => find
        .descendant(
          of: find.byType(AccountPage),
          matching: find.byType(TextField),
        )
        .at(i);
    String text(WidgetTester tester, Finder f) =>
        tester.widget<TextField>(f).controller!.text;

    testWidgets('an account’s details go back, on the $name', (tester) async {
      final source = await account(tester);
      final sender = text(tester, field(1));
      await tester.enterText(field(0), 'Studio');
      await tester.pump(const Duration(seconds: 1));
      await tester.pumpAndSettle();
      expect(text(tester, field(0)), 'Work');
      expect(text(tester, field(1)), sender);
      expect(find.text(_notSaved), findsOneWidget);
      await _forget(tester);

      await _turn(tester, "Tell me when it can't sign in");
      await tester.pumpAndSettle();
      expect(_on(tester, "Tell me when it can't sign in"), isTrue);
      expect(find.text(_notSaved), findsOneWidget);
      await _forget(tester);

      source.broken = false;
      await tester.ensureVisible(field(0));
      await tester.pumpAndSettle();
      await tester.enterText(field(0), 'Studio');
      await tester.pump(const Duration(seconds: 1));
      await tester.pumpAndSettle();
      expect(text(tester, field(0)), 'Studio');
      expect(source.accounts.any((a) => a.name == 'Studio'), isTrue);
      expect(find.byType(SnackBar), findsNothing);
    });

    testWidgets('a name typed as the page goes is saved, or said, on the '
        '$name', (tester) async {
      final source = await account(tester);
      await tester.enterText(field(0), 'Studio');
      await tester.pump();
      tester.widget<AccountPage>(find.byType(AccountPage)).onBack();
      await tester.pumpAndSettle();
      expect(find.byType(AccountPage), findsNothing);
      expect(find.text(_notSaved), findsOneWidget);
      expect(source.accounts.any((a) => a.name == 'Studio'), isFalse);
      await _forget(tester);
    });

    testWidgets('an account’s fields say what came to be kept, on the '
        '$name', (tester) async {
      final source = await account(tester);
      final sender = text(tester, field(1));
      source.broken = false;
      final saves = source.holds = [];
      Future<void> type(int i, String to) async {
        await tester.enterText(field(i), to);
        await tester.pump(const Duration(seconds: 1));
      }

      await type(0, 'Studio');
      await type(0, 'Atelier');
      saves[1].completeError(StateError('disk full'));
      await tester.pump();
      await tester.pump();
      expect(text(tester, field(0)), 'Work');
      // Typed since, and not saved yet: it stays through what comes.
      await tester.enterText(field(1), 'Matteo at work');
      saves[0].complete();
      await tester.pump();
      await tester.pump();
      expect(text(tester, field(0)), 'Studio');
      expect(text(tester, field(1)), 'Matteo at work');
      await tester.pump(const Duration(seconds: 1));
      saves[2].completeError(StateError('disk full'));
      await tester.pump();
      await tester.pump();
      expect(text(tester, field(0)), 'Studio');
      expect(text(tester, field(1)), sender);
      source.holds = null;
      await _forget(tester);
    });

    testWidgets('contacts turned off and on end as last asked, on the '
        '$name', (tester) async {
      final source = await account(tester);
      final label = tester
          .widgetList<PiumaSwitch>(find.byType(PiumaSwitch))
          .map((s) => s.label)
          .firstWhere((l) => l.startsWith('Contacts'));
      source.broken = false;
      // While it looks for the address book the card has no switch.
      bool looking() => _switch(label).evaluate().isEmpty;
      Future<List<Completer<void>>> twice() async {
        final saves = source.holds = [];
        await _turn(tester, label);
        await _turn(tester, label);
        expect(saves, hasLength(2));
        expect(looking(), isTrue);
        return saves;
      }

      // Turning it off answers first, while it is being turned on.
      var saves = await twice();
      saves[0].complete();
      await tester.pump();
      await tester.pump();
      expect(looking(), isTrue);
      saves[1].complete();
      await tester.pump(const Duration(seconds: 5));
      await tester.pumpAndSettle();
      expect(_on(tester, label), isTrue);

      // It answers last, or fails: nothing that shows went back.
      for (final fails in [false, true]) {
        saves = await twice();
        saves[1].complete();
        await tester.pump(const Duration(seconds: 5));
        await tester.pumpAndSettle();
        if (fails) {
          saves[0].completeError(StateError('disk full'));
        } else {
          saves[0].complete();
        }
        await tester.pump();
        await tester.pump();
        expect(_on(tester, label), isTrue, reason: 'fails: $fails');
        expect(find.byType(SnackBar), findsNothing, reason: 'fails: $fails');
      }

      // Both fail, and the engine can't say how things are.
      source.mute = true;
      saves = await twice();
      saves[0].completeError(StateError('disk full'));
      await tester.pump();
      expect(find.byType(SnackBar), findsNothing);
      saves[1].completeError(StateError('disk full'));
      await tester.pump();
      await tester.pump();
      expect(_on(tester, label), isTrue);
      source.holds = null;
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 5));
    });

    testWidgets('contacts go back, on the $name', (tester) async {
      final source = await account(tester);
      final label = tester
          .widgetList<PiumaSwitch>(find.byType(PiumaSwitch))
          .map((s) => s.label)
          .firstWhere((l) => l.startsWith('Contacts'));
      for (final mute in [false, true]) {
        // The engine still says how things are, or can't.
        source.mute = mute;
        await _turn(tester, label);
        await tester.pumpAndSettle();
        expect(_on(tester, label), isTrue, reason: 'mute: $mute');
        expect(find.text(_notSaved), findsOneWidget, reason: 'mute: $mute');
        await _forget(tester);
      }
      source.mute = source.broken = false;
      await _turn(tester, label);
      await tester.pumpAndSettle();
      expect(_on(tester, label), isFalse);
      expect(find.byType(SnackBar), findsNothing);

      // Off, and it can't be turned on.
      source.broken = source.mute = true;
      await _turn(tester, label);
      await tester.pumpAndSettle();
      expect(_on(tester, label), isFalse);
      expect(find.text(_notSaved), findsOneWidget);
      await _forget(tester);
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 1));
    });

    testWidgets('the away message goes back to what the server has, on the '
        '$name', (tester) async {
      final source = await account(tester);
      await tester.ensureVisible(find.text('Away message'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Away message'));
      await tester.pumpAndSettle();
      expect(find.byType(AwayPage), findsOneWidget);
      bool on() => tester.widget<PiumaSwitch>(find.byType(PiumaSwitch)).value;
      Future<void> tap() async {
        await tester.tap(find.byType(PiumaSwitch));
        await tester.pumpAndSettle();
      }

      const offline = "Couldn't reach the server. Try again in a moment.";
      await tap();
      expect(on(), isFalse);
      expect(find.text(offline), findsOneWidget);

      source.broken = false;
      await tap();
      expect(on(), isTrue);
      expect(find.text(offline), findsNothing);

      // On the server it still answers: it must not read as off.
      source.broken = true;
      await tap();
      expect(on(), isTrue);
      expect(find.text(offline), findsOneWidget);

      // What was typed stays, and it is still on; the day goes back.
      final subject = find
          .descendant(
            of: find.byType(AwayPage),
            matching: find.byType(TextField),
          )
          .first;
      await tester.enterText(subject, 'Out of the studio');
      await tester.pump(const Duration(seconds: 1));
      await tester.pumpAndSettle();
      expect(on(), isTrue);
      expect(text(tester, subject), 'Out of the studio');
      await tester.tap(find.text('No end'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('30').last);
      await tester.pumpAndSettle();
      expect(find.text('No end'), findsOneWidget);
      expect(find.textContaining('30'), findsNothing);

      // And goes with the next change.
      source.broken = false;
      await tap();
      expect(on(), isFalse);
      expect(source.awaySets.last.$2.subject, 'Out of the studio');
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 5));
    });

    group('signatures, on the $name,', () {
      Finder role() => find.descendant(
        of: find.byWidgetPredicate(
          (w) => w is PiumaTextField && w.label == 'Role',
        ),
        matching: find.byType(TextField),
      );

      Future<void> open(WidgetTester tester, MailSignature s) async {
        if (name == 'phone' && role().evaluate().isNotEmpty) {
          tester.state<SignaturesPageState>(find.byType(SignaturesPage)).back();
          await tester.pumpAndSettle();
        }
        await tester.tap(find.text(s.label).first);
        await tester.pumpAndSettle();
      }

      testWidgets('the fields say what came to be kept', (tester) async {
        final source = await _show(tester, SettingsSection.writing, size: size);
        final first = (await source.signatures()).first;
        await open(tester, first);
        source.broken = false;
        final saves = source.holds = [];
        await tester.enterText(role(), 'Diver');
        await tester.enterText(role(), 'Baker');
        saves[1].completeError(StateError('disk full'));
        await tester.pump();
        await tester.pump();
        expect(text(tester, role()), first.role);
        saves[0].complete();
        await tester.pump();
        await tester.pump();
        expect(text(tester, role()), 'Diver');
        source.holds = null;
        await _forget(tester);
      });

      for (final fails in [false, true]) {
        testWidgets('one being saved stays as it is while another is read '
            'again${fails ? ', and goes back if it fails' : ''}', (
          tester,
        ) async {
          final source = await _show(
            tester,
            SettingsSection.writing,
            size: size,
          );
          final all = await source.signatures();
          final a = all.firstWhere((s) => s.forNew);
          final b = all.firstWhere((s) => s.id != a.id);
          source.broken = false;
          final saves = source.holds = [];
          await open(tester, b);
          await tester.enterText(role(), 'Diver');
          await open(tester, a);
          await tester.enterText(role(), 'Baker');
          expect(saves, hasLength(2));
          // The one with a job: the others are read again.
          saves[1].complete();
          await tester.pumpAndSettle();
          await open(tester, b);
          expect(text(tester, role()), 'Diver');

          if (fails) {
            saves[0].completeError(StateError('disk full'));
          } else {
            saves[0].complete();
          }
          await tester.pump();
          await tester.pumpAndSettle();
          expect(text(tester, role()), fails ? b.role : 'Diver');
          expect(find.text(_notSaved), fails ? findsOneWidget : findsNothing);
          await open(tester, a);
          expect(text(tester, role()), 'Baker');
          source.holds = null;
          await _forget(tester);
        });
      }
    });

    testWidgets('a signature goes back, its text too, on the $name', (
      tester,
    ) async {
      final source = await _show(tester, SettingsSection.writing, size: size);
      final first = (await source.signatures()).first;
      if (name == 'phone') {
        await tester.tap(find.text(first.label).first);
        await tester.pumpAndSettle();
      }
      Finder labelled(String label) => find.descendant(
        of: find.byWidgetPredicate(
          (w) => w is PiumaTextField && w.label == label,
        ),
        matching: find.byType(TextField),
      );
      await tester.enterText(labelled('Role'), 'Diver');
      await tester.pumpAndSettle();
      expect(text(tester, labelled('Role')), first.role);
      expect(find.text(_notSaved), findsOneWidget);
      await _forget(tester);

      await tester.ensureVisible(find.text('Delete signature'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Delete signature'));
      await tester.pumpAndSettle();
      expect(find.text(_notSaved), findsOneWidget);
      expect(find.text('Delete signature'), findsOneWidget);
      expect((await source.signatures()).first.id, first.id);
      await _forget(tester);

      source.broken = false;
      await tester.ensureVisible(labelled('Role'));
      await tester.pumpAndSettle();
      await tester.enterText(labelled('Role'), 'Diver');
      await tester.pumpAndSettle();
      expect(text(tester, labelled('Role')), 'Diver');
      expect((await source.signatures()).first.role, 'Diver');
      expect(find.byType(SnackBar), findsNothing);
    });
  }
}
