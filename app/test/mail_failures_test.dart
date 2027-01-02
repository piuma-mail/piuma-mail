import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/design/look.dart';
import 'package:piuma_mail/inbox/inbox_screen.dart';
import 'package:piuma_mail/inbox/labels.dart';
import 'package:piuma_mail/inbox/message_list.dart';
import 'package:piuma_mail/inbox/original_view.dart';
import 'package:piuma_mail/inbox/reader.dart';
import 'package:piuma_mail/inbox/sender_card.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

const _putBack = 'That change wasn’t saved, so it’s back as it was. Try again.';
const _notLoaded =
    'This message could not be downloaded. Check the connection and try again.';

/// Nothing can be read from the server, or written, while [broken].
class _Broken extends DemoMailSource {
  _Broken({super.newsletter}) : super(now: _now, labels: true);
  bool broken = false;

  void _check() {
    if (broken) throw StateError('disk full');
  }

  @override
  Future<Readable> readable(MailRow row) async {
    _check();
    return super.readable(row);
  }

  @override
  Future<OriginalDoc> original(MailRow row, {required bool loadImages}) async {
    _check();
    return super.original(row, loadImages: loadImages);
  }

  @override
  Future<void> setLabel(List<MailRow> rows, String keyword, bool add) async {
    _check();
    return super.setLabel(rows, keyword, add);
  }

  @override
  Future<MailLabel> addLabel(String name, {String color = ''}) async {
    _check();
    return super.addLabel(name, color: color);
  }

  @override
  Future<void> setSenderSide(String email, bool? people) async {
    _check();
    return super.setSenderSide(email, people);
  }

  @override
  Future<void> setSenderZone(String email, MailFolder folder) async {
    _check();
    return super.setSenderZone(email, folder);
  }

  @override
  Future<void> setMuted(String email, bool mute) async {
    _check();
    return super.setMuted(email, mute);
  }

  @override
  Future<void> setBlocked(String email, bool block) async {
    _check();
    return super.setBlocked(email, block);
  }
}

Future<void> _settle(WidgetTester tester) async {
  await tester.pumpAndSettle();
  await tester.pump(const Duration(seconds: 1));
  await tester.pumpAndSettle();
}

Future<void> _pump(
  WidgetTester tester,
  _Broken source, {
  bool phone = false,
  Appearance appearance = const Appearance(),
}) async {
  tester.view.physicalSize = phone
      ? const Size(390, 844)
      : const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    PiumaApp(
      appearance: appearance,
      home: (_, _) =>
          InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
    ),
  );
  await tester.pump(const Duration(seconds: 2));
  await _settle(tester);
}

Future<void> _open(WidgetTester tester, String subject) async {
  await tester.tap(
    find.descendant(
      of: find.byType(InboxRowTile),
      matching: find.text(subject),
    ),
  );
  await _settle(tester);
}

Finder _inReader(Finder f) =>
    find.descendant(of: find.byType(Reader), matching: f);
Finder _inCard(Finder f) =>
    find.descendant(of: find.byType(SenderCard), matching: f);
Finder _inPicker(Finder f) =>
    find.descendant(of: find.byType(LabelPicker), matching: f);

void main() {
  for (final phone in [false, true]) {
    final where = phone ? 'phone' : 'desktop';

    testWidgets('$where: a message that can’t be read offers Try again', (
      tester,
    ) async {
      final source = _Broken();
      await _pump(tester, source, phone: phone);
      source.broken = true;
      await _open(tester, 'Dinner on Friday?');
      expect(find.text(_notLoaded), findsOneWidget);
      // Still broken: it says so again.
      await tester.tap(_inReader(find.text('Try again')));
      await _settle(tester);
      expect(find.text(_notLoaded), findsOneWidget);
      source.broken = false;
      await tester.tap(_inReader(find.text('Try again')));
      await _settle(tester);
      expect(find.text(_notLoaded), findsNothing);
      expect(find.textContaining('bring the new board game'), findsOneWidget);
    });

    testWidgets('$where: Mute that fails goes back', (tester) async {
      final source = _Broken();
      await _pump(tester, source, phone: phone);
      await _open(tester, 'Dinner on Friday?');
      await tester.tap(find.bySemanticsLabel('Giulia Romano’s card'));
      await _settle(tester);
      source.broken = true;
      for (final (name, done) in [
        ('Mute', 'Muted'),
        if (phone) ('Block', 'Blocked'),
      ]) {
        await tester.tap(_inCard(find.text(name)));
        await tester.pumpAndSettle();
        expect(_inCard(find.text(done)), findsNothing);
        expect(_inCard(find.text(name)), findsOneWidget);
        expect(find.text(_putBack), findsOneWidget);
        await tester.pump(const Duration(seconds: 6));
        await tester.pumpAndSettle();
      }
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('a label whose × fails comes back', (tester) async {
    final source = _Broken();
    await _pump(tester, source);
    await _open(tester, 'Mockup v3 review');
    final pills = _inReader(find.byType(LabelPill));
    final count = pills.evaluate().length;
    expect(count, greaterThan(0));
    source.broken = true;
    await tester.tap(
      find.descendant(of: pills.first, matching: find.byType(GestureDetector)),
    );
    await tester.pumpAndSettle();
    expect(pills, findsNWidgets(count));
    expect(find.text(_putBack), findsOneWidget);
  });

  testWidgets('a label picked that can’t be saved comes off again', (
    tester,
  ) async {
    final source = _Broken();
    await _pump(tester, source);
    await _open(tester, 'Mockup v3 review');
    final pills = _inReader(find.byType(LabelPill));
    final count = pills.evaluate().length;
    await tester.sendKeyEvent(LogicalKeyboardKey.keyL);
    await _settle(tester);
    source.broken = true;
    await tester.tap(_inPicker(find.text('Family')));
    await tester.pumpAndSettle();
    expect(pills, findsNWidgets(count));
    expect(find.text(_putBack), findsOneWidget);
    // A new one that can't be made.
    await tester.pump(const Duration(seconds: 6));
    await tester.enterText(_inPicker(find.byType(TextField)), 'Garden');
    await tester.pumpAndSettle();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(find.text(_putBack), findsOneWidget);
    expect(pills, findsNWidgets(count));
    expect(tester.takeException(), isNull);
  });

  group('original layout', () {
    setUp(() => originalPaper = (html, _) => const Text('As it was sent'));
    tearDown(() => originalPaper = null);

    testWidgets('one that can’t be made leaves the clean view', (tester) async {
      final source = _Broken(newsletter: true);
      await _pump(tester, source);
      await _open(tester, 'New autumn arrivals');
      expect(find.byType(OriginalView), findsNothing);
      source.broken = true;
      await tester.tap(find.text('Original'));
      await tester.pumpAndSettle();
      expect(find.byType(OriginalView), findsNothing);
      expect(
        find.textContaining('ceramics handmade in Faenza'),
        findsOneWidget,
      );
      expect(find.text(_notLoaded), findsOneWidget);
      expect(tester.takeException(), isNull);
      // It works once it can be made.
      source.broken = false;
      await tester.tap(find.text('Original'));
      await tester.pumpAndSettle();
      expect(find.text('As it was sent'), findsOneWidget);
    });
  });
}
