import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/compose/compose_pane.dart';
import 'package:piuma_mail/design/motion.dart' show PiumaPressable;
import 'package:piuma_mail/inbox/inbox_screen.dart';
import 'package:piuma_mail/inbox/message_list.dart' show OutboxTile;
import 'package:piuma_mail/inbox/phone_parts.dart' show ComposeFab;
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/settings/settings_screen.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

Future<DemoMailSource> _pump(
  WidgetTester tester, {
  bool dark = false,
  DemoMailSource? demo,
}) async {
  tester.view.physicalSize = const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = demo ?? DemoMailSource(now: _now);
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) =>
          InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
    ),
  );
  await tester.pump(const Duration(seconds: 2));
  await tester.pumpAndSettle();
  await tester.tap(find.text('Compose'));
  await tester.pumpAndSettle();
  return source;
}

/// Compose on the phone, as `PhoneCompose`, from Work.
Future<void> _pumpPhone(
  WidgetTester tester, {
  bool dark = false,
  Size size = const Size(390, 844),
  DemoMailSource? demo,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = demo ?? DemoMailSource(now: _now);
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      home: (_, _) =>
          InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
    ),
  );
  await tester.pump(const Duration(seconds: 2));
  await tester.pumpAndSettle();
  await tester.tap(find.byType(ComposeFab));
  await tester.pumpAndSettle();
  await _fromWork(tester);
}

/// The demo, suggesting [count] people for whatever is typed.
class _ManyPeople extends DemoMailSource {
  _ManyPeople(this.count) : super(now: _now);

  final int count;

  @override
  Future<List<Contact>> suggestRecipients(
    String typed, {
    int limit = 6,
  }) async => [
    for (var i = 1; i <= count && i <= limit; i++)
      Contact(name: 'Amme Person $i', email: 'amme$i@studio.it'),
  ];
}

/// The demo, noting what it is asked to suggest; what is typed in [slow]
/// is answered only once its completer completes.
class _AskedPeople extends DemoMailSource {
  _AskedPeople() : super(now: _now);

  final asked = <String>[];
  final slow = <String, Completer<void>>{};

  @override
  Future<List<Contact>> suggestRecipients(String typed, {int limit = 6}) async {
    asked.add(typed);
    await slow[typed]?.future;
    return super.suggestRecipients(typed, limit: limit);
  }
}

/// Types in To on a Pixel-sized phone, keyboard up, with [count] matches.
Future<void> _suggestMany(WidgetTester tester, int count) async {
  await _pumpPhone(
    tester,
    dark: true,
    size: const Size(412, 915),
    demo: _ManyPeople(count),
  );
  tester.view.viewInsets = const FakeViewPadding(bottom: 320);
  await tester.showKeyboard(_field(0));
  await tester.enterText(_field(0), 'amm');
  await tester.pump(suggestDelay);
  await tester.pumpAndSettle();
}

Finder _field(int i) => find
    .descendant(of: find.byType(ComposePane), matching: find.byType(TextField))
    .at(i);

/// Sends from the Work account.
Future<void> _fromWork(WidgetTester tester) async {
  await tester.tap(find.text('Personal · matteo@posta.it'));
  await tester.pumpAndSettle();
  await tester.tap(find.text('matteo@studio.it').last);
  await tester.pumpAndSettle();
}

Future<Draft> _sendNow(WidgetTester tester, DemoMailSource source) async {
  await tester.tap(find.text('Send'));
  await tester.pump(const Duration(seconds: 11));
  await tester.pumpAndSettle();
  return source.sent.single;
}

Future<void> _write(WidgetTester tester, {String to = 'luca@studio.it'}) async {
  await tester.enterText(_field(0), '$to,');
  await tester.enterText(_field(1), 'Mockups approved');
  await tester.enterText(_field(2), 'We start Monday.');
  await tester.pump();
}

void main() {
  test('addresses', () {
    expect(isEmailAddress('luca@studio.it'), isTrue);
    expect(isEmailAddress('Luca Bianchi <luca@studio.it>'), isTrue);
    expect(isEmailAddress('luca'), isFalse);
    expect(isEmailAddress('luca@studio'), isFalse);
    expect(isEmailAddress('a b@studio.it'), isFalse);
  });

  testWidgets('Compose opens in place of the reader', (tester) async {
    await _pump(tester);
    expect(find.text('New message'), findsOneWidget);
    expect(find.text('Matteo · matteo@posta.it'), findsNothing);
    expect(find.text('Personal · matteo@posta.it'), findsOneWidget);
    expect(find.text('You can undo send for 10 seconds'), findsOneWidget);
  });

  testWidgets('a typed address becomes a chip', (tester) async {
    await _pump(tester);
    await tester.enterText(_field(0), 'Luca Bianchi <luca@studio.it>;');
    await tester.pump();
    expect(
      find.descendant(
        of: find.byType(ComposePane),
        matching: find.text('Luca Bianchi'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('typing in To suggests people, Enter picks the first', (
    tester,
  ) async {
    await _pump(tester);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'gi');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('giulia.romano@posta.it'), findsOneWidget);
    expect(find.text('g.bassi@studio.it'), findsOneWidget);
    expect(find.text('sara@studio.it'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('g.bassi@studio.it'), findsNothing);
    expect(
      find.descendant(
        of: find.byType(ComposePane),
        matching: find.text('Giorgio Bassi'),
      ),
      findsOneWidget,
    );
    // Someone already there is not offered again.
    await tester.enterText(_field(0), 'g');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('giulia.romano@posta.it'), findsOneWidget);
    expect(find.text('g.bassi@studio.it'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('giulia.romano@posta.it'), findsNothing);
  });

  // `ComposeSuggest` (A3): the accounts' contacts come after the people
  // written to and before those who only wrote, one row per address with
  // its label, tagged "Contact".
  testWidgets('contacts are suggested with their label', (tester) async {
    await _pump(tester);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'gi');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    final rows = [
      'giulia.romano@posta.it',
      'gianni@lumen.example.org · work',
      'gianni.ferraro@example.net · home',
      'g.bassi@studio.it',
    ];
    final tops = [for (final r in rows) tester.getTopLeft(find.text(r)).dy];
    expect(tops, [...tops]..sort());
    expect(find.text('Contact'), findsNWidgets(2));
    expect(find.text('Wrote to you'), findsOneWidget);
    // The start of a word of the card's organization finds them too.
    await tester.enterText(_field(0), 'lumen');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('gianni@lumen.example.org · work'), findsOneWidget);
    expect(find.text('gianni.ferraro@example.net · home'), findsOneWidget);
    // Picked, the address goes in without its label.
    await tester.tap(find.text('gianni@lumen.example.org · work'));
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(ComposePane),
        matching: find.text('Gianni Ferraro'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('without contacts the suggestions are as before', (tester) async {
    final source = await _pump(tester);
    for (final id in [...source.contacts.keys]) {
      source.contacts[id] = const ContactsStatus(state: ContactsState.off);
    }
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'gi');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('Contact'), findsNothing);
    expect(find.textContaining('gianni'), findsNothing);
    expect(find.text('giulia.romano@posta.it'), findsOneWidget);
    expect(find.text('g.bassi@studio.it'), findsOneWidget);
  });

  testWidgets('on the phone contacts read Contact', (tester) async {
    await _pumpPhone(tester);
    await tester.showKeyboard(_field(0));
    // Three whole rows show at most (issue #36): the people written to
    // and the two addresses of the card.
    await tester.enterText(_field(0), 'gi');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('Contact'), findsNWidgets(2));
    expect(find.text('gianni@lumen.example.org · work'), findsOneWidget);
    expect(find.text('gianni.ferraro@example.net · home'), findsOneWidget);
    await tester.enterText(_field(0), 'gio');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('Wrote to you'), findsOneWidget);
  });

  testWidgets('on the phone suggestions sit inline above Subject', (
    tester,
  ) async {
    await _pumpPhone(tester);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'gio');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(find.text('Subject'), findsOneWidget);
    expect(find.text('Wrote to'), findsNothing);
    await tester.tap(find.text('Giorgio Bassi'));
    await tester.pumpAndSettle();
    expect(find.text('Subject'), findsOneWidget);
    expect(find.text('g.bassi@studio.it'), findsNothing);
  });

  for (final phone in [false, true]) {
    for (final dark in [false, true]) {
      for (final field in [0, 1, 2]) {
        testWidgets(
          'own address suggestions ${phone ? 'phone' : 'desktop'} ${dark ? 'dark' : 'light'} field $field',
          (tester) async {
            phone
                ? await _pumpPhone(tester, dark: dark)
                : await _pump(tester, dark: dark);
            if (field > 0) {
              await tester.tap(find.text('Cc  Bcc'));
              await tester.pumpAndSettle();
            }
            await tester.showKeyboard(_field(field));
            await tester.enterText(_field(field), 'matteo@');
            await tester.pump(suggestDelay);
            await tester.pumpAndSettle();
            expect(find.text('matteo@studio.it'), findsOneWidget);
            expect(find.text('Subject'), findsOneWidget);
            await expectLater(
              find.byType(MaterialApp),
              matchesGoldenFile(
                'goldens/compose_own_${phone ? 'phone' : 'desktop'}_${['to', 'cc', 'bcc'][field]}_${dark ? 'dark' : 'light'}.png',
              ),
            );
            if (phone) {
              await tester.tap(find.text('matteo@studio.it'));
            } else {
              await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
              await tester.sendKeyEvent(LogicalKeyboardKey.enter);
            }
            await tester.pumpAndSettle();
            expect(find.text('matteo@studio.it'), findsNothing);
            // The suggestion becomes a chip in the field being edited.
            final input = tester.widget<TextField>(_field(field));
            expect(input.controller!.text, isEmpty);
            expect(input.focusNode!.hasFocus, isTrue);
            final subject = field == 0 ? 1 : 3;
            await tester.tap(find.text('Subject'));
            await tester.pumpAndSettle();
            tester.testTextInput.enterText('Focus stays in Subject');
            await tester.pumpAndSettle();
            expect(
              tester.widget<TextField>(_field(subject)).controller!.text,
              'Focus stays in Subject',
            );
          },
        );
      }
    }
  }

  testWidgets('inline Bcc suggestions fit above the phone keyboard', (
    tester,
  ) async {
    await _pumpPhone(tester);
    await tester.tap(find.text('Cc  Bcc'));
    await tester.pumpAndSettle();
    tester.view.viewInsets = const FakeViewPadding(bottom: 300);
    await tester.showKeyboard(_field(2));
    await tester.enterText(_field(2), 'matteo@');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.text('Subject'), findsOneWidget);
    expect(find.text('Personal').hitTestable(), findsOneWidget);
    await tester.tap(find.text('Personal'));
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(_field(2)).controller!.text, isEmpty);
    await tester.ensureVisible(find.text('Subject'));
    await tester.tap(find.text('Subject'));
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('Typing after Bcc');
    await tester.pumpAndSettle();
    expect(
      tester.widget<TextField>(_field(3)).controller!.text,
      'Typing after Bcc',
    );
  });

  // The suggestion list shows whole rows, never one cut by its bottom edge
  // (issue #36).
  for (final count in [3, 6]) {
    testWidgets('phone: $count suggestions show only whole rows', (
      tester,
    ) async {
      await _suggestMany(tester, count);
      expect(tester.takeException(), isNull);
      // What the list shows: its own rect, cut by every scroll view
      // around it and by the keyboard.
      final rows = find.ancestor(
        of: find.text('amme1@studio.it'),
        matching: find.byType(PiumaPressable),
      );
      var visible = Offset.zero & const Size(412, 915 - 320);
      for (final view in tester.widgetList(
        find.ancestor(of: rows.first, matching: find.byType(Scrollable)),
      )) {
        visible = visible.intersect(tester.getRect(find.byWidget(view)));
      }
      var whole = 0;
      for (var i = 1; i <= count; i++) {
        final row = find.ancestor(
          of: find.text('amme$i@studio.it'),
          matching: find.byType(PiumaPressable),
        );
        if (row.evaluate().isEmpty) continue;
        final rect = tester.getRect(row.first);
        if (!rect.overlaps(visible)) continue;
        expect(
          visible.expandToInclude(rect),
          visible,
          reason: 'row $i at $rect is cut by the list at $visible',
        );
        whole++;
      }
      expect(whole, count == 3 ? 3 : greaterThanOrEqualTo(1));
    });
  }

  testWidgets('phone three suggestions golden', (tester) async {
    await _suggestMany(tester, 3);
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_compose_suggest_three_dark.png'),
    );
  }, tags: ['golden']);

  // A tap on another field turns what is typed into a chip and moves there,
  // even though the new chip pushes that field down (issue #9).
  for (final phone in [true, false]) {
    for (final (from, to) in [
      ('To', 'Subject'),
      ('To', 'body'),
      ('Cc', 'Subject'),
      ('Bcc', 'body'),
    ]) {
      testWidgets('${phone ? 'phone: ' : ''}a tap on $to after typing in '
          '$from keeps the address and writes in $to', (tester) async {
        phone ? await _pumpPhone(tester) : await _pump(tester);
        if (from != 'To') {
          await tester.tap(find.text('Cc  Bcc'));
          await tester.pumpAndSettle();
        }
        final input = from == 'To' ? 0 : (from == 'Cc' ? 1 : 2);
        final subject = from == 'To' ? 1 : 3;
        await tester.showKeyboard(_field(input));
        await tester.pumpAndSettle();
        tester.testTextInput.enterText('someone.with.a.long.name@example.com');
        await tester.pumpAndSettle();
        EditableTextState editing() => tester.state(
          find.descendant(
            of: _field(input),
            matching: find.byType(EditableText),
          ),
        );
        final before = editing();
        tester.testTextInput.log.clear();
        // A finger (a mouse on the desktop) rests for a moment: frames pass
        // between down and up, and the chip may move the field meanwhile.
        final finger = await tester.startGesture(
          tester.getCenter(_field(to == 'Subject' ? subject : subject + 1)),
          kind: phone ? PointerDeviceKind.touch : PointerDeviceKind.mouse,
        );
        await tester.pump(const Duration(milliseconds: 80));
        await tester.pump(const Duration(milliseconds: 80));
        await finger.up();
        await tester.pumpAndSettle();
        // The keyboard is handed over before the typed text leaves the
        // field: no edit for the old field reaches it while it switches.
        final calls = [for (final c in tester.testTextInput.log) c.method];
        expect(calls, contains('TextInput.setClient'));
        expect(
          calls.takeWhile((m) => m != 'TextInput.setClient'),
          isNot(contains('TextInput.setEditingState')),
        );
        tester.testTextInput.enterText('My subject');
        await tester.pumpAndSettle();
        expect(find.text('someone.with.a.long.name@example.com'), findsOne);
        final fields = tester
            .widgetList<TextField>(
              find.descendant(
                of: find.byType(ComposePane),
                matching: find.byType(TextField),
              ),
            )
            .toList();
        expect(fields[input].controller!.text, isEmpty);
        // The chip didn't rebuild the field it was typed in.
        expect(editing(), same(before));
        expect(
          fields[to == 'Subject' ? subject : subject + 1].controller!.text,
          startsWith('My subject'),
        );
        expect(tester.takeException(), isNull);
      });
    }
  }

  // A tap on a row's label, not just on its field, moves there; what was
  // typed in a recipient field still becomes a chip (issue #9).
  for (final phone in [true, false]) {
    for (final (from, to) in [
      ('To', 'Subject'),
      ('Subject', 'To'),
      ('To', 'Cc'),
      ('Cc', 'Bcc'),
      ('Bcc', 'Subject'),
    ]) {
      testWidgets('${phone ? 'phone: ' : ''}a tap on the $to label after '
          'typing in $from writes in $to', (tester) async {
        phone ? await _pumpPhone(tester) : await _pump(tester);
        final copies = {from, to}.any((f) => f == 'Cc' || f == 'Bcc');
        if (copies) {
          await tester.tap(find.text('Cc  Bcc'));
          await tester.pumpAndSettle();
        }
        final rows = copies
            ? ['To', 'Cc', 'Bcc', 'Subject']
            : ['To', 'Subject'];
        const address = 'someone@example.com';
        await tester.showKeyboard(_field(rows.indexOf(from)));
        await tester.pumpAndSettle();
        tester.testTextInput.enterText(
          from == 'Subject' ? 'My subject' : address,
        );
        await tester.pumpAndSettle();
        await tester.tap(
          find.descendant(
            of: find.byType(ComposePane),
            matching: find.text(to),
          ),
          kind: phone ? PointerDeviceKind.touch : PointerDeviceKind.mouse,
        );
        await tester.pumpAndSettle();
        tester.testTextInput.enterText(
          to == 'Subject' ? 'My subject' : 'next@example.com',
        );
        await tester.pumpAndSettle();
        String text(String row) => tester
            .widget<TextField>(_field(rows.indexOf(row)))
            .controller!
            .text;
        if (from == 'Subject') {
          expect(text('Subject'), 'My subject');
        } else {
          expect(find.text(address), findsOne);
          expect(text(from), isEmpty);
        }
        expect(text(to), to == 'Subject' ? 'My subject' : 'next@example.com');
        expect(tester.takeException(), isNull);
      });
    }
  }

  testWidgets('phone: a long chip ends in an ellipsis before Cc Bcc', (
    tester,
  ) async {
    await _pumpPhone(tester);
    const long = 'someone.with.a.really.long.name@example.com,';
    await tester.enterText(_field(0), long);
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    final chip = find.text(long.substring(0, long.length - 1));
    final text = tester.renderObject<RenderParagraph>(chip);
    expect(text.didExceedMaxLines, isTrue);
    expect(
      tester.getRect(chip).right,
      lessThan(tester.getRect(find.text('Cc  Bcc')).left),
    );
  });

  testWidgets('suggestions are asked for once typing pauses', (tester) async {
    final source = _AskedPeople();
    await _pump(tester, demo: source);
    await tester.showKeyboard(_field(0));
    for (final typed in ['g', 'gi', 'giu']) {
      await tester.enterText(_field(0), typed);
      await tester.pump(suggestDelay ~/ 2);
    }
    expect(source.asked, isEmpty);
    await tester.pump(suggestDelay);
    expect(source.asked, ['giu']);
    await tester.pumpAndSettle();
    expect(find.text('giulia.romano@posta.it'), findsOneWidget);
    // Cleared before the wait is over: nothing is asked.
    await tester.enterText(_field(0), 'sar');
    await tester.enterText(_field(0), '');
    await tester.pump(suggestDelay * 2);
    expect(source.asked, ['giu']);
    expect(find.text('giulia.romano@posta.it'), findsNothing);
  });

  testWidgets('Enter before typing pauses asks for no suggestions', (
    tester,
  ) async {
    final source = _AskedPeople();
    await _pump(tester, demo: source);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'giulia.romano@posta.it');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump(suggestDelay * 2);
    await tester.pumpAndSettle();
    expect(source.asked, isEmpty);
    expect(tester.widget<TextField>(_field(0)).controller!.text, isEmpty);
    // The address is in To, with no list of people over the field.
    expect(find.text('giulia.romano@posta.it'), findsOneWidget);
    expect(find.text('Wrote to'), findsNothing);
  });

  testWidgets('compose closed while typing asks for no suggestions', (
    tester,
  ) async {
    final source = _AskedPeople();
    await _pump(tester, demo: source);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'giu');
    await tester.pumpWidget(const SizedBox());
    await tester.pump(suggestDelay * 2);
    expect(source.asked, isEmpty);
  });

  testWidgets('a slow answer never replaces a newer one', (tester) async {
    final source = _AskedPeople();
    final gi = source.slow['gi'] = Completer<void>();
    await _pump(tester, demo: source);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'gi');
    await tester.pump(suggestDelay);
    await tester.enterText(_field(0), 'sar');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    expect(source.asked, ['gi', 'sar']);
    expect(find.text('sara@studio.it'), findsOneWidget);
    gi.complete();
    await tester.pumpAndSettle();
    expect(find.text('sara@studio.it'), findsOneWidget);
    expect(find.text('giulia.romano@posta.it'), findsNothing);
  });

  testWidgets('a tap on a suggestion adds that person', (tester) async {
    final source = await _pump(tester);
    await _fromWork(tester);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'sar');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    await tester.tap(find.text('sara@studio.it'));
    await tester.pumpAndSettle();
    await tester.enterText(_field(1), 'Hello');
    await tester.enterText(_field(2), 'Hi Sara');
    await tester.pump();
    expect((await _sendNow(tester, source)).to, [
      'Sara Conti <sara@studio.it>',
    ]);
  });

  testWidgets('a right-to-left message goes as it reads in compose', (
    tester,
  ) async {
    final source = await _pump(tester);
    await _write(tester);
    // Digits and an isolated Latin name don't decide: the first strong
    // letter is Hebrew, so the body reads right to left, and the engine
    // (`core/src/bidi.rs`, same rule and table) sends it so.
    const body = '10:30 \u2068Anna\u2069 שלום,\nZoom מחר';
    await tester.enterText(_field(2), body);
    await tester.pump();
    expect(
      tester.widget<TextField>(_field(2)).textDirection,
      TextDirection.rtl,
    );
    final d = await _sendNow(tester, source);
    // The app sends the text as typed: the engine marks its direction.
    expect(d.body, body);
  });

  testWidgets('the message leaves after the Undo window', (tester) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pump();
    expect(find.byType(ComposePane), findsNothing);
    expect(
      find.descendant(
        of: find.byType(SnackBar),
        matching: find.text('Sending…'),
      ),
      findsOneWidget,
    );
    await tester.pump(const Duration(seconds: 9));
    expect(source.sent, isEmpty);
    await tester.pump(const Duration(seconds: 2));
    await tester.pump();
    expect(source.sent, hasLength(1));
    final d = source.sent.single;
    expect(d.accountId, 1);
    expect(d.to, ['luca@studio.it']);
    expect(d.subject, 'Mockups approved');
    expect(d.body, 'We start Monday.');
    await tester.pumpAndSettle();
  });

  testWidgets('Undo brings the message back', (tester) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    await tester.tap(find.text('Undo'));
    await tester.pumpAndSettle();
    expect(find.byType(ComposePane), findsOneWidget);
    expect(find.text('Mockups approved'), findsOneWidget);
    await tester.pump(const Duration(seconds: 15));
    expect(source.sent, isEmpty);
  });

  testWidgets('a wrong address stops the send', (tester) async {
    final source = await _pump(tester);
    await _write(tester, to: 'luca');
    await tester.tap(find.text('Send'));
    await tester.pump();
    expect(find.text('“luca” is not an email address.'), findsOneWidget);
    expect(find.byType(ComposePane), findsOneWidget);
    await tester.pump(const Duration(seconds: 15));
    expect(source.sent, isEmpty);
  });

  testWidgets('a refused send reopens the message with the reason', (
    tester,
  ) async {
    final source = await _pump(tester);
    source.failNextSend = const SendException(SendError.rejected, '550 no');
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pump(const Duration(seconds: 11));
    await tester.pumpAndSettle();
    expect(find.byType(ComposePane), findsOneWidget);
    expect(find.textContaining('refused the message'), findsOne);
    expect(find.text('Mockups approved'), findsOneWidget);
    // Back in compose, out of the outbox: nothing goes on its own.
    expect(await source.outbox(null), isEmpty);
    expect(source.sent, isEmpty);
  });

  testWidgets('a send that can\'t reach the server waits in the Outbox', (
    tester,
  ) async {
    final source = await _pump(tester);
    source.failNextSend = const SendException(SendError.unreachable);
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pump(const Duration(seconds: 11));
    await tester.pumpAndSettle();
    expect(find.byType(ComposePane), findsNothing);
    expect(
      find.text('In the Outbox · it goes once you’re back online'),
      findsOneWidget,
    );
    final waiting = await source.outbox(null);
    expect(waiting.single.subject, 'Mockups approved');
    expect(waiting.single.state, OutboxState.waiting);
    source.goOnline();
    await tester.pumpAndSettle();
    expect(source.sent.single.subject, 'Mockups approved');
  });

  /// Writes another message, from compose closed.
  Future<void> writeAnother(WidgetTester tester, String subject) async {
    await tester.tap(find.text('Compose'));
    await tester.pumpAndSettle();
    await tester.enterText(_field(0), 'sara@studio.it,');
    await tester.enterText(_field(1), subject);
    await tester.enterText(_field(2), 'Another one.');
    await tester.pump();
  }

  testWidgets('two sends inside the Undo window both go out', (tester) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    await writeAnother(tester, 'Second thoughts');
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    // Both wait out their windows, on disk, each with its own row.
    final waiting = await source.outbox(null);
    expect(waiting.map((o) => o.subject), [
      'Mockups approved',
      'Second thoughts',
    ]);
    expect(waiting.every((o) => o.undo), isTrue);
    expect(source.sent, isEmpty);
    await tester.pump(const Duration(seconds: 11));
    await tester.pumpAndSettle();
    expect(source.sent.map((d) => d.subject), [
      'Mockups approved',
      'Second thoughts',
    ]);
    expect(await source.outbox(null), isEmpty);
  });

  testWidgets('each message in its Undo window can be taken back', (
    tester,
  ) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    await writeAnother(tester, 'Second thoughts');
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));

    // The toast's Undo takes back the second.
    await tester.tap(find.text('Undo'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    expect(find.byType(ComposePane), findsOneWidget);
    expect(find.text('Second thoughts'), findsWidgets);
    await tester.tap(find.byTooltip('Discard draft'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));

    // The first, its toast gone, from its row in the Outbox.
    expect(find.byType(OutboxTile), findsOneWidget);
    await tester.tap(find.byType(OutboxTile));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    expect(find.byType(ComposePane), findsOneWidget);
    expect(find.text('Mockups approved'), findsWidgets);

    await tester.pump(const Duration(seconds: 15));
    await tester.pumpAndSettle();
    expect(source.sent, isEmpty);
    expect(await source.outbox(null), isEmpty);
  });

  testWidgets('closing the window in the Undo window loses nothing', (
    tester,
  ) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    await writeAnother(tester, 'Second thoughts');
    await tester.tap(find.text('Send'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    // The inbox goes away inside the window.
    await tester.pumpWidget(const SizedBox());
    expect((await source.outbox(null)).length, 2, reason: 'kept, on disk');
    await tester.pump(const Duration(seconds: 11));
    expect(source.sent.map((d) => d.subject), [
      'Mockups approved',
      'Second thoughts',
    ]);
  });

  testWidgets('closing a written message keeps it in Drafts', (tester) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.tap(find.byTooltip('Close'));
    await tester.pumpAndSettle();
    expect(find.byType(ComposePane), findsNothing);
    expect(find.text('Draft saved'), findsOneWidget);
    expect(source.drafts.single.subject, 'Mockups approved');
  });

  testWidgets(
    'discarding a brand-new never-saved draft closes compose quietly',
    (tester) async {
      final source = await _pump(tester);
      expect(find.byType(ComposePane), findsOneWidget);
      await tester.tap(find.byTooltip('Discard draft'));
      await tester.pumpAndSettle();
      expect(find.byType(ComposePane), findsNothing);
      expect(find.text('Draft discarded'), findsNothing);
      expect(source.drafts, isEmpty);
    },
  );

  testWidgets('discarding a saved draft deletes it with undo', (tester) async {
    final source = await _pump(tester);
    await _write(tester);
    await tester.pump(const Duration(seconds: 4));
    await tester.pumpAndSettle();
    expect(source.drafts, isNotEmpty);

    await tester.tap(find.byTooltip('Discard draft'));
    await tester.pumpAndSettle();
    expect(find.byType(ComposePane), findsNothing);
    expect(source.drafts, isEmpty);
    expect(find.text('Draft discarded'), findsOneWidget);

    await tester.tap(find.text('Undo'));
    await tester.pumpAndSettle();
    expect(find.byType(ComposePane), findsOneWidget);
    expect(source.drafts, isNotEmpty);
  });

  testWidgets('the From account brings its signature for new emails', (
    tester,
  ) async {
    final source = await _pump(tester);
    // Personal has a signature for replies only.
    expect(find.text('Signature · No signature'), findsOneWidget);
    await _fromWork(tester);
    expect(find.text('Signature · Work'), findsOneWidget);
    expect(find.text('Matteo Neri'), findsOneWidget);
    expect(find.text('+39 333 000 0000 · studiolumen.it'), findsOneWidget);
    await _write(tester);
    final sent = await _sendNow(tester, source);
    expect(sent.signatureId, 1);
  });

  testWidgets('the chip switches signature, or leaves it out', (tester) async {
    final source = await _pump(tester);
    await _fromWork(tester);
    await tester.tap(find.text('Signature · Work'));
    await tester.pumpAndSettle();
    expect(find.text('Manage signatures…'), findsOneWidget);
    expect(find.text('Replies'), findsOneWidget);
    await tester.tap(find.text('Short'));
    await tester.pumpAndSettle();
    expect(find.text('Signature · Short'), findsOneWidget);
    expect(find.text('Matteo Neri'), findsNothing);

    await tester.tap(find.text('Signature · Short'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('No signature'));
    await tester.pumpAndSettle();
    expect(find.text('Signature · No signature'), findsOneWidget);
    await _write(tester);
    final sent = await _sendNow(tester, source);
    expect(sent.signatureId, isNull);
  });

  testWidgets('changing account goes back to its own signature', (
    tester,
  ) async {
    await _pump(tester);
    await _fromWork(tester);
    await tester.tap(find.text('Signature · Work'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Short'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Work · matteo@studio.it'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('teo@icloud.com').last);
    await tester.pumpAndSettle();
    // iCloud has none: nothing to pick, nothing added.
    expect(find.textContaining('Signature ·'), findsNothing);
    expect(find.textContaining('The signature follows'), findsNothing);
  });

  testWidgets('Manage signatures opens Settings on the one in use', (
    tester,
  ) async {
    await _pump(tester);
    await _fromWork(tester);
    await tester.tap(find.text('Signature · Work'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Manage signatures…'));
    await tester.pumpAndSettle();
    final settings = tester.widget<SettingsScreen>(find.byType(SettingsScreen));
    expect(settings.section, SettingsSection.writing);
    expect(settings.signature, 1);
  });

  testWidgets('on the phone the chip opens the signature sheet', (
    tester,
  ) async {
    await _pumpPhone(tester);
    await tester.tap(find.text('Signature · Work'));
    await tester.pumpAndSettle();
    expect(find.text('Manage'), findsOneWidget);
    expect(
      find.text(
        'The signature switches automatically when you change the “From” '
        'account.',
      ),
      findsOneWidget,
    );
    expect(find.text('Manage signatures…'), findsNothing);
    await tester.tap(find.bySemanticsLabel('Short'));
    await tester.pumpAndSettle();
    expect(find.text('Signature · Short'), findsOneWidget);
    expect(find.text('Manage'), findsNothing);

    await tester.tap(find.text('Signature · Short'));
    await tester.pumpAndSettle();
    await tester.tap(find.bySemanticsLabel('No signature'));
    await tester.pumpAndSettle();
    expect(find.text('Signature · No signature'), findsOneWidget);
  });

  for (final dark in [false, true]) {
    final name = dark ? 'dark' : 'light';
    testWidgets('phone signature sheet golden $name', (tester) async {
      await _pumpPhone(tester, dark: dark);
      await tester.tap(find.text('Signature · Work'));
      await tester.pumpAndSettle();
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/phone_signature_$name.png'),
      );
    }, tags: ['golden']);
  }

  for (final dark in [false, true]) {
    final name = dark ? 'dark' : 'light';
    testWidgets('compose golden $name', (tester) async {
      await _pump(tester, dark: dark);
      await _fromWork(tester);
      await tester.enterText(_field(0), 'Luca Bianchi <luca@studio.it>,');
      await tester.enterText(_field(0), 'Sara Conti <sara@studio.it>,');
      await tester.enterText(_field(1), 'Mockups approved: let’s go');
      await tester.enterText(
        _field(2),
        'Hi Luca, hi Sara,\n\n'
        'I went through v3 and I think we’re there. One request: let’s keep '
        'the two-line preview in the list on desktop too, it reads much '
        'better.\n\nWe start on the prototype Monday.',
      );
      // Leave no caret blinking in the screenshot.
      FocusManager.instance.primaryFocus?.unfocus();
      await tester.pumpAndSettle();
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/compose_$name.png'),
      );
    }, tags: ['golden']);
  }

  for (final dark in [false, true]) {
    final name = dark ? 'dark' : 'light';
    testWidgets('recipient suggestions golden $name', (tester) async {
      await _pump(tester, dark: dark);
      await _fromWork(tester);
      await tester.showKeyboard(_field(0));
      await tester.enterText(_field(0), 'Luca Bianchi <luca@studio.it>,');
      await tester.enterText(_field(0), 'gi');
      await tester.pump(suggestDelay);
      await tester.pumpAndSettle();
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/compose_suggest_$name.png'),
      );
    }, tags: ['golden']);
  }

  testWidgets('phone recipient suggestions golden', (tester) async {
    await _pumpPhone(tester);
    await tester.showKeyboard(_field(0));
    await tester.enterText(_field(0), 'gi');
    await tester.pump(suggestDelay);
    await tester.pumpAndSettle();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/phone_compose_suggest_light.png'),
    );
  }, tags: ['golden']);

  testWidgets('signature list golden', (tester) async {
    await _pump(tester);
    await _fromWork(tester);
    await tester.enterText(
      _field(2),
      'Hi Luca,\nthe final files are attached.',
    );
    FocusManager.instance.primaryFocus?.unfocus();
    await tester.tap(find.text('Signature · Work'));
    await tester.pumpAndSettle();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/compose_signature_light.png'),
    );
  }, tags: ['golden']);
}
