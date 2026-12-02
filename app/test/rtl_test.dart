import 'dart:convert';
import 'dart:io';

import 'package:flutter/gestures.dart' show PointerDeviceKind, kSecondaryButton;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart'
    show LogicalKeyboardKey, MethodCall, SystemChannels;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/compose/compose_pane.dart';
import 'package:piuma_mail/compose/quoting.dart'
    show quoteSource, readerSelection;
import 'package:piuma_mail/inbox/attach_preview.dart';
import 'package:piuma_mail/inbox/inbox_screen.dart';
import 'package:piuma_mail/inbox/mail_pager.dart';
import 'package:piuma_mail/inbox/message_body.dart';
import 'package:piuma_mail/inbox/message_list.dart';
import 'package:piuma_mail/inbox/phone_parts.dart' show ComposeFab;
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/readable.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/widgets/bidi.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

const _phone = Size(390, 844);
const _desktop = Size(1440, 900);

/// The inbox at [size], laid out right to left unless [rtl] is false,
/// with the demo's Arabic and Hebrew emails.
Future<DemoMailSource> _pump(
  WidgetTester tester, {
  Size size = _phone,
  bool rtl = true,
  bool dark = false,
  bool rtlMail = true,
  bool spoofed = false,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = DemoMailSource(
    now: _now,
    rightToLeft: rtlMail,
    spoofed: spoofed,
  );
  await tester.pumpWidget(
    PiumaApp(
      initialDark: dark,
      textDirection: rtl ? TextDirection.rtl : null,
      home: (_, _) =>
          InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
    ),
  );
  await tester.pump(const Duration(seconds: 2));
  await tester.pumpAndSettle();
  return source;
}

Finder _row(String subject) => find.descendant(
  of: find.byType(InboxRowTile),
  matching: find.text(subject),
);

Rect _rowRect(WidgetTester tester, String subject) => tester.getRect(
  find.ancestor(of: _row(subject), matching: find.byType(InboxRowTile)),
);

/// The direction [text] is laid out in, wherever it is drawn.
TextDirection _drawnDirection(WidgetTester tester, Finder text) {
  final paragraph = tester.renderObject<RenderParagraph>(
    find.descendant(of: text, matching: find.byType(RichText)).first,
  );
  return paragraph.textDirection;
}

/// Every text on screen, outside a message's body (the email's own text,
/// shown as written), that still holds a RIGHT-TO-LEFT OVERRIDE.
List<String> _bareOverrides(WidgetTester tester) => [
  for (final e
      in find
          .byWidgetPredicate((w) => w is RichText || w is EditableText)
          .evaluate())
    if (e.findAncestorWidgetOfExactType<MessageBody>() == null)
      switch (e.widget) {
        RichText(:final text) => text.toPlainText(),
        EditableText(:final controller) => controller.text,
        _ => '',
      },
].where((t) => t.contains('\u202E')).toList();

/// The body's paragraph holding [part].
Finder _richTextContaining(String part) => find.descendant(
  of: find.byType(MessageBody),
  matching: find.byWidgetPredicate(
    (w) => w is RichText && w.text.toPlainText().contains(part),
  ),
);

/// Clipboard writes, in order, for the test.
List<String> _clipboard(WidgetTester tester) {
  final copied = <String>[];
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
    SystemChannels.platform,
    (MethodCall call) async {
      if (call.method == 'Clipboard.setData') {
        copied.add((call.arguments as Map)['text'] as String);
      }
      if (call.method == 'Clipboard.hasStrings') {
        return <String, Object>{'value': copied.isNotEmpty};
      }
      return null;
    },
  );
  addTearDown(
    () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      null,
    ),
  );
  addTearDown(() => readerSelection.value = null);
  return copied;
}

/// [readable] in the reader, alone.
Future<void> _body(
  WidgetTester tester,
  Readable readable, {
  Widget Function(FoundDate date)? dateChip,
}) async {
  tester.view.physicalSize = _desktop;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    PiumaApp(
      home: (_, _) => Material(
        child: Padding(
          padding: const EdgeInsets.all(40),
          child: MessageBody(
            readable: readable,
            images: RemoteImages(DemoMailSource(now: _now)),
            showRemote: false,
            dateChip: dateChip,
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

/// Where the caret before UTF-16 unit [offset] of [paragraph] sits on
/// screen, halfway down the line.
Offset _at(WidgetTester tester, Finder paragraph, int offset) {
  final p = tester.renderObject<RenderParagraph>(paragraph);
  final position = TextPosition(offset: offset);
  final caret = p.getOffsetForCaret(position, Rect.zero);
  final height = p.getFullHeightForCaret(position);
  return p.localToGlobal(caret + Offset(0.5, height / 2));
}

/// Just past the end of [paragraph]'s text.
Offset _end(WidgetTester tester, Finder paragraph) {
  final p = tester.renderObject<RenderParagraph>(paragraph);
  final length = p.text.toPlainText().length;
  return _at(tester, paragraph, length) + const Offset(2, 0);
}

/// A mouse drag from [from] to [to], as on a desktop.
Future<void> _drag(WidgetTester tester, Offset from, Offset to) async {
  final mouse = await tester.startGesture(from, kind: PointerDeviceKind.mouse);
  await tester.pump();
  await mouse.moveTo(Offset.lerp(from, to, 0.5)!);
  await tester.pump();
  await mouse.moveTo(to);
  await tester.pump();
  await mouse.up();
  await tester.pumpAndSettle();
}

/// A mouse double click at [at], as on a desktop.
Future<void> _doubleClick(WidgetTester tester, Offset at) async {
  final mouse = await tester.startGesture(at, kind: PointerDeviceKind.mouse);
  await tester.pump();
  await mouse.up();
  await tester.pump(const Duration(milliseconds: 50));
  await mouse.down(at);
  await tester.pump();
  await mouse.up();
  await tester.pumpAndSettle();
}

/// Ctrl+C on the keyboard.
Future<void> _ctrlC(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

void main() {
  group('which way text reads', () {
    test('by its first strong letter', () {
      expect(firstStrongDirection('مرحبا Matteo'), TextDirection.rtl);
      expect(firstStrongDirection('שלום'), TextDirection.rtl);
      expect(firstStrongDirection('Hello مرحبا'), TextDirection.ltr);
      expect(firstStrongDirection('12:30 — مرحبا'), TextDirection.rtl);
      expect(firstStrongDirection('Ελληνικά'), TextDirection.ltr);
      expect(firstStrongDirection('日本語'), TextDirection.ltr);
      expect(firstStrongDirection('١٢٣ 456 !?'), isNull);
      expect(firstStrongDirection(''), isNull);
    });

    test('only L, R and AL letters are strong', () {
      // Arabic digits with the Arabic decimal and thousands separators
      // (AN), percent sign (ET), European digits and separators (EN, ES,
      // CS) don't decide.
      expect(firstStrongDirection('١٢٫٥ Hello'), TextDirection.ltr);
      expect(firstStrongDirection('١٬٠٠٠ Hello'), TextDirection.ltr);
      expect(firstStrongDirection('٪٥٠ off'), TextDirection.ltr);
      expect(
        firstStrongDirection('\u0600\u06DD 1.5 + 2 Go'),
        TextDirection.ltr,
      );
      expect(firstStrongDirection('\u{10D30}\u{10D39} ok'), TextDirection.ltr);
      // Punctuation goes by its own class: the Arabic comma (CS) and per
      // mille sign (ET) are neutral, the Arabic question mark (AL) and
      // Hebrew maqaf and geresh (R) are right to left.
      expect(firstStrongDirection('\u060C\u0609 Hello'), TextDirection.ltr);
      expect(firstStrongDirection('\u061F Hello'), TextDirection.rtl);
      expect(firstStrongDirection('\u05BE Hello'), TextDirection.rtl);
      expect(firstStrongDirection('\u05F3 Hello'), TextDirection.rtl);
      // A leading combining mark (NSM) or format character (BN) is skipped.
      expect(firstStrongDirection('\u064B\u0651 Hi'), TextDirection.ltr);
      expect(firstStrongDirection('\u0301\u200B مرحبا'), TextDirection.rtl);
      expect(firstStrongDirection('\u05B0Abc'), TextDirection.ltr);
      // Letters elsewhere: Syriac and Thaana are right to left, a
      // Devanagari spacing mark (L, not a letter) left to right.
      expect(firstStrongDirection('ܐܒ'), TextDirection.rtl);
      expect(firstStrongDirection('ހށ'), TextDirection.rtl);
      expect(firstStrongDirection('\u0903'), TextDirection.ltr);
      // A modifier letter that is ON, not L.
      expect(firstStrongDirection('\u02B9 مرحبا'), TextDirection.rtl);
    });

    test('marks decide, isolates do not', () {
      expect(firstStrongDirection('\u200F123 abc'), TextDirection.rtl);
      expect(firstStrongDirection('\u2068Anna\u2069 مرحبا'), TextDirection.rtl);
    });

    test('as the engine reads it for the mail it sends', () {
      // The same cases `core/src/bidi.rs` checks `first_strong_rtl`
      // against, so the composer and the sent message agree.
      final cases = jsonDecode(
        File('../core/tests/fixtures/first_strong.json').readAsStringSync(),
      ) as List<dynamic>;
      expect(cases.length, greaterThan(20));
      for (final c in cases.cast<List<dynamic>>()) {
        final want = switch (c[1] as String?) {
          'rtl' => TextDirection.rtl,
          'ltr' => TextDirection.ltr,
          _ => null,
        };
        expect(firstStrongDirection(c[0] as String), want, reason: c[0]);
      }
    });

    test('a subject skips its reply prefixes', () {
      expect(
        firstStrongDirection('Re: Fwd: مرحبا', subject: true),
        TextDirection.rtl,
      );
      expect(firstStrongDirection('Re: مرحبا'), TextDirection.ltr);
      expect(firstStrongDirection('Reunion', subject: true), TextDirection.ltr);
    });

    test('an email reads as its markup says, else as its text', () {
      Readable mail(List<BodyBlock> blocks) => Readable(blocks: blocks);
      const arabic = BodyBlock.text([BodySpan('مرحباً ماتيو')]);
      const english = BodyBlock.text([BodySpan('Hi Matteo')]);
      const marked = BodyBlock.text([BodySpan('Hi Matteo')], rtl: true);
      expect(readingDirection(mail([arabic, english])), TextDirection.rtl);
      expect(readingDirection(mail([english, arabic])), TextDirection.ltr);
      expect(readingDirection(mail([marked])), TextDirection.rtl);
      expect(
        readingDirection(
          mail([
            const BodyBlock.text([BodySpan('2026')]),
          ]),
        ),
        isNull,
      );
      expect(blockDirection(english, TextDirection.rtl), TextDirection.ltr);
      expect(blockDirection(marked, TextDirection.ltr), TextDirection.rtl);
      expect(
        blockDirection(
          const BodyBlock.text([BodySpan('—')]),
          TextDirection.rtl,
        ),
        TextDirection.rtl,
      );
    });

    testWidgets('names are isolated only where they could scramble', (
      tester,
    ) async {
      late String latinInLtr, arabicInLtr, latinInRtl;
      Widget probe(TextDirection d, void Function(BuildContext) read) =>
          Directionality(
            textDirection: d,
            child: Builder(
              builder: (context) {
                read(context);
                return const SizedBox();
              },
            ),
          );
      await tester.pumpWidget(
        probe(TextDirection.ltr, (c) {
          latinInLtr = bidiArg(c, 'Anna (work)');
          arabicInLtr = bidiArg(c, 'ليلى');
        }),
      );
      await tester.pumpWidget(
        probe(TextDirection.rtl, (c) => latinInRtl = bidiArg(c, 'Anna')),
      );
      expect(latinInLtr, 'Anna (work)');
      expect(arabicInLtr, '\u2068ليلى\u2069');
      expect(latinInRtl, '\u2068Anna\u2069');
      expect(isolate(''), '');
    });
  });

  group('direction controls in what senders wrote', () {
    test('are made harmless, one unit for one', () {
      expect(safeBidi('Bank\u202Egro.evil'), 'Bank\uFFFDgro.evil');
      expect(
        safeBidi('a\u202A\u202B\u202C\u202D b'),
        'a\uFFFD\uFFFD\uFFFD\uFFFD b',
      );
      expect(safeBidi('\u2066\u2067\u2068\u2069'), '\uFFFD\uFFFD\uFFFD\uFFFD');
      expect(safeBidi('\u200Ex\u200F\u061C'), '\u2060x\u2060\u2060');
      expect(safeBidi('שלום Anna'), 'שלום Anna');
      const s = '\u202Dab\u200F';
      expect(safeBidi(s).length, s.length);
    });

    testWidgets('a pop in a name cannot close its isolate early', (
      tester,
    ) async {
      late String ltr, rtl;
      Widget probe(TextDirection d, void Function(BuildContext) read) =>
          Directionality(
            textDirection: d,
            child: Builder(
              builder: (context) {
                read(context);
                return const SizedBox();
              },
            ),
          );
      const name = 'ليلى\u2069 \u202Eevil';
      await tester.pumpWidget(
        probe(TextDirection.ltr, (c) => ltr = bidiArg(c, name)),
      );
      await tester.pumpWidget(
        probe(TextDirection.rtl, (c) => rtl = bidiArg(c, 'Anna\u2069x')),
      );
      expect(ltr, '\u2068ليلى\uFFFD \uFFFDevil\u2069');
      expect(rtl, '\u2068Anna\uFFFDx\u2069');
      // Even left as is, Latin in a left-to-right sentence loses them.
      await tester.pumpWidget(
        probe(TextDirection.ltr, (c) => ltr = bidiArg(c, 'Ann\u202Ea')),
      );
      expect(ltr, 'Ann\uFFFDa');
      expect(isolate('a\u2069'), '\u2068a\uFFFD\u2069');
    });

    testWidgets('an override in a display name does not reorder it', (
      tester,
    ) async {
      await tester.pumpWidget(
        const Directionality(
          textDirection: TextDirection.ltr,
          child: BidiText('Bank\u202Egro.evil'),
        ),
      );
      final text = tester.widget<Text>(find.byType(Text));
      expect(text.data, 'Bank\uFFFDgro.evil');
      expect(text.textDirection, TextDirection.ltr);
    });

    testWidgets('a link\'s text keeps no override and is isolated', (
      tester,
    ) async {
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => Material(
            child: MessageBody(
              readable: const Readable(
                blocks: [
                  BodyBlock.text([
                    BodySpan('\u202EPay at '),
                    BodySpan(
                      'bank\u202Emoc.\u2069x',
                      link: 'https://evil.example/',
                      suspicious: true,
                    ),
                    BodySpan(' today'),
                  ]),
                ],
              ),
              images: RemoteImages(DemoMailSource(now: _now)),
              showRemote: false,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final body = _richTextContaining('today');
      final plain = tester.widget<RichText>(body).text.toPlainText();
      expect(plain, '\u202EPay at \u2068bank\uFFFDmoc.\uFFFDx\u2069 today');
    });

    // The sender's own isolate, written with the same characters around
    // it (WORD JOINERs) the reader once used to mark its own: they stay.
    const own = 'Pay \u2068\u2060here\u2060\u2069 at ';
    const linked = Readable(
      blocks: [
        BodyBlock.text([BodySpan('Hi \u2068\u2060you\u2060\u2069!')]),
        BodyBlock.text([
          BodySpan(own),
          BodySpan('bank.example', link: 'https://bank.example/'),
          BodySpan(' today'),
        ]),
      ],
    );
    const unlinked = Readable(
      blocks: [
        BodyBlock.text([BodySpan('$own\u2068x\u2069 today')]),
      ],
    );

    testWidgets('a drag quotes and copies the email\'s text as written', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, linked);
      // On screen the link is isolated…
      final second = _richTextContaining('today');
      expect(
        tester.widget<RichText>(second).text.toPlainText(),
        '$own\u2068bank.example\u2069 today',
      );
      // …a drag over both paragraphs picks the sender's words, a blank
      // line between them…
      final first = _richTextContaining('Hi');
      await _drag(tester, _at(tester, first, 0), _end(tester, second));
      expect(
        readerSelection.value,
        'Hi \u2068\u2060you\u2060\u2069!\n\n${own}bank.example today',
      );
      // …and Ctrl+C copies them, once.
      await _ctrlC(tester);
      expect(copied, [readerSelection.value]);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('part of a link is copied without the isolate around it', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, linked);
      final second = _richTextContaining('today');
      // From "bank" (after the reader's FSI) to the end.
      await _drag(
        tester,
        _at(tester, second, own.length + 1),
        _end(tester, second),
      );
      expect(readerSelection.value, 'bank.example today');
      // From before the sender's isolate (its characters have no width,
      // so the space before it) into the link.
      await _drag(tester, _at(tester, second, 3), _at(tester, second, 21));
      const part = ' \u2068\u2060here\u2060\u2069 at bank';
      expect(readerSelection.value, part);
      await _ctrlC(tester);
      expect(copied, [part]);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('without links, nothing is taken out', (tester) async {
      final copied = _clipboard(tester);
      await _body(tester, unlinked);
      final p = _richTextContaining('today');
      await _drag(tester, _at(tester, p, 0), _end(tester, p));
      const whole = '$own\u2068x\u2069 today';
      expect(readerSelection.value, whole);
      // Copy in the right-click menu.
      await tester.tapAt(
        _at(tester, p, 2),
        buttons: kSecondaryButton,
        kind: PointerDeviceKind.mouse,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Copy'));
      await tester.pumpAndSettle();
      expect(copied, [whole]);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('the right-click menu copies without the link isolates', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, linked);
      final second = _richTextContaining('today');
      await _drag(tester, _at(tester, second, 0), _end(tester, second));
      await tester.tapAt(
        _at(tester, second, 2),
        buttons: kSecondaryButton,
        kind: PointerDeviceKind.mouse,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Copy'));
      await tester.pumpAndSettle();
      expect(copied, ['${own}bank.example today']);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('on a phone, long press, Select all, Copy', (tester) async {
      final copied = _clipboard(tester);
      await _body(tester, linked);
      final second = _richTextContaining('today');
      await tester.longPressAt(_at(tester, second, 1));
      await tester.pumpAndSettle();
      expect(readerSelection.value, 'Pay');
      await tester.tap(find.text('Select all'));
      await tester.pumpAndSettle();
      const all = 'Hi \u2068\u2060you\u2060\u2069!\n\n${own}bank.example today';
      expect(readerSelection.value, all);
      await tester.tap(find.text('Copy'));
      await tester.pumpAndSettle();
      expect(copied, [all]);
    }, variant: TargetPlatformVariant.only(TargetPlatform.android));

    testWidgets('a long press on the sender\'s own isolate copies it', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, unlinked);
      final p = _richTextContaining('today');
      await tester.longPressAt(_at(tester, p, 1));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Select all'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Copy'));
      await tester.pumpAndSettle();
      expect(copied, ['$own\u2068x\u2069 today']);
    }, variant: TargetPlatformVariant.only(TargetPlatform.android));

    testWidgets('a spoofed subject opens with its override made visible', (
      tester,
    ) async {
      await _pump(
        tester,
        size: _desktop,
        rtl: false,
        rtlMail: false,
        spoofed: true,
      );
      expect(_bareOverrides(tester), isEmpty);
      await tester.tap(_row('Fattura \uFFFDtxt.exe'));
      await tester.pumpAndSettle();
      final subject = tester.widget<SelectableText>(
        find.byType(SelectableText).first,
      );
      expect(subject.data, 'Fattura \uFFFDtxt.exe');
      expect(_bareOverrides(tester), isEmpty);
    });

    testWidgets('newsletters show no override, from list to toast', (
      tester,
    ) async {
      await _pump(
        tester,
        size: _desktop,
        rtl: false,
        rtlMail: false,
        spoofed: true,
      );
      await tester.tap(find.text('Newsletters'));
      await tester.pumpAndSettle();
      expect(_bareOverrides(tester), isEmpty);
      await tester.tap(find.text('Issue \uFFFDfdp.exe').first);
      await tester.pumpAndSettle();
      expect(
        find.text('Banca\uFFFDgro.evil · issue@banca.example'),
        findsOneWidget,
      );
      expect(
        tester
            .widget<SelectableText>(
              find.byWidgetPredicate(
                (w) => w is SelectableText && w.data == 'Issue \uFFFDfdp.exe',
              ),
            )
            .data,
        isNotNull,
      );
      expect(_bareOverrides(tester), isEmpty);
      await tester.tap(find.text('Unsubscribe'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Always in Inbox'));
      await tester.pumpAndSettle();
      expect(
        find.text('Mail from Banca\uFFFDgro.evil now goes to the Inbox'),
        findsOneWidget,
      );
      expect(_bareOverrides(tester), isEmpty);
    });

    testWidgets('the trust confirmation shows the name as it is', (
      tester,
    ) async {
      tester.view.physicalSize = _phone;
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        PiumaApp(
          textDirection: TextDirection.rtl,
          home: (_, _) => Material(
            child: SingleChildScrollView(
              child: PrivacySheet(
                readable: const Readable(blocks: [], remoteImages: 1),
                sender: 'PayPal\u2069\u202E moc.liame',
                imagesShown: false,
                onLoadOnce: () {},
                onTrust: (_) {},
                onBlockImages: (_) {},
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final label = find.textContaining('Always trust');
      expect(label, findsOneWidget);
      final shown = tester.widget<Text>(label).data!;
      expect(shown, 'Always trust \u2068PayPal\uFFFD\uFFFD moc.liame\u2069');
    });
  });

  group('a right-to-left layout', () {
    testWidgets('mirrors the phone inbox', (tester) async {
      await _pump(tester, rtlMail: false);
      final row = _rowRect(tester, 'Dinner on Friday?');
      final subject = tester.getRect(_row('Dinner on Friday?'));
      // The text starts on the right, after the picture.
      expect(subject.right, greaterThan(row.center.dx));
      expect(subject.right, lessThan(row.right - 50));
      // The time sits at the left end of the name's line.
      final time = tester.getRect(
        find
            .descendant(
              of: find.ancestor(
                of: _row('Dinner on Friday?'),
                matching: find.byType(InboxRowTile),
              ),
              matching: find.text('09:42'),
            )
            .first,
      );
      expect(time.left, lessThan(row.center.dx));
      // Compose floats at the bottom left.
      expect(
        tester.getCenter(find.byType(ComposeFab)).dx,
        lessThan(_phone.width / 2),
      );
    });

    testWidgets('a swipe toward the reading end (left) archives', (
      tester,
    ) async {
      await _pump(tester, rtlMail: false);
      await tester.drag(_row('Dinner on Friday?'), const Offset(-220, 0));
      await tester.pumpAndSettle();
      expect(_row('Dinner on Friday?'), findsNothing);
      expect(find.text('Archived'), findsOneWidget);
    });

    testWidgets('a swipe to the right does not archive', (tester) async {
      await _pump(tester, rtlMail: false);
      await tester.drag(_row('Dinner on Friday?'), const Offset(220, 0));
      await tester.pumpAndSettle();
      expect(find.text('Archived'), findsNothing);
    });

    testWidgets('an open email turns to the next with a swipe right', (
      tester,
    ) async {
      await _pump(tester, rtlMail: false);
      final subjects = [
        for (final t in tester.widgetList<InboxRowTile>(
          find.byType(InboxRowTile),
        ))
          t.row.subject,
      ];
      await tester.tap(_row(subjects[1]));
      await tester.pumpAndSettle();
      String showing() =>
          tester.widget<MailPager>(find.byType(MailPager)).row.subject;
      expect(showing(), subjects[1]);
      await tester.fling(find.byType(MailPager), const Offset(300, 0), 1000);
      await tester.pumpAndSettle();
      expect(showing(), subjects[2]);
      await tester.fling(find.byType(MailPager), const Offset(-300, 0), 1000);
      await tester.pumpAndSettle();
      expect(showing(), subjects[1]);
    });

    testWidgets('the phone reader puts Back on the right', (tester) async {
      await _pump(tester, rtlMail: false);
      await tester.tap(_row('Dinner on Friday?'));
      await tester.pumpAndSettle();
      final back = find.bySemanticsLabel('Inbox').first;
      expect(tester.getCenter(back).dx, greaterThan(_phone.width / 2));
    });

    testWidgets('mirrors the desktop: sidebar on the right, reader on the '
        'left', (tester) async {
      await _pump(tester, size: _desktop, rtlMail: false);
      final list = tester.getRect(find.byType(MessageList));
      final compose = tester.getCenter(find.text('Compose'));
      expect(compose.dx, greaterThan(list.right));
      await tester.tap(_row('Dinner on Friday?'));
      await tester.pumpAndSettle();
      final body = tester.getRect(find.byType(MessageBody));
      expect(body.right, lessThan(list.left + 1));
    });

    testWidgets('settings rows start on the right', (tester) async {
      await _pump(tester, size: _desktop, rtlMail: false);
      await tester.tap(find.text('Settings'));
      await tester.pumpAndSettle();
      final title = tester.getRect(find.text('Appearance').last);
      expect(title.center.dx, greaterThan(_desktop.width / 2));
    });
  });

  group('mail reads its own way', () {
    testWidgets('Arabic and Hebrew rows in an English inbox', (tester) async {
      await _pump(tester, rtl: false);
      expect(
        _drawnDirection(tester, _row(DemoMailSource.arabicSubject)),
        TextDirection.rtl,
      );
      expect(
        _drawnDirection(tester, _row(DemoMailSource.hebrewSubject)),
        TextDirection.rtl,
      );
      expect(
        _drawnDirection(tester, _row('Dinner on Friday?')),
        TextDirection.ltr,
      );
      // Lined up with the other rows all the same.
      final row = _rowRect(tester, DemoMailSource.arabicSubject);
      final subject = tester.getRect(_row(DemoMailSource.arabicSubject));
      expect(subject.left, lessThan(row.center.dx));
    });

    testWidgets('an Arabic email opens right to left in an English app', (
      tester,
    ) async {
      await _pump(tester, size: _desktop, rtl: false);
      await tester.tap(_row(DemoMailSource.arabicSubject));
      await tester.pumpAndSettle();
      final body = _richTextContaining('هل يناسبك');
      expect(body, findsOneWidget);
      expect(
        tester.renderObject<RenderParagraph>(body).textDirection,
        TextDirection.rtl,
      );
      // The paragraph starts at the body's right edge.
      final column = tester.getRect(find.byType(MessageBody));
      expect(tester.getRect(body).right, closeTo(column.right, 2));
      // The quote's bar is on its right too.
      final quote = _richTextContaining('شكراً على الملفات');
      expect(tester.getRect(quote).right, lessThan(column.right - 10));
    });

    testWidgets('a Hebrew email keeps its English line left to right', (
      tester,
    ) async {
      await _pump(tester, size: _desktop, rtl: false);
      await tester.tap(_row(DemoMailSource.hebrewSubject));
      await tester.pumpAndSettle();
      final hebrew = _richTextContaining('הסדנה מתחילה');
      final english = _richTextContaining('Thanks for the files');
      expect(
        tester.renderObject<RenderParagraph>(hebrew).textDirection,
        TextDirection.rtl,
      );
      expect(
        tester.renderObject<RenderParagraph>(english).textDirection,
        TextDirection.ltr,
      );
      final column = tester.getRect(find.byType(MessageBody));
      expect(tester.getRect(english).left, closeTo(column.left, 2));
    });

    testWidgets('an English email reads left to right in an RTL app', (
      tester,
    ) async {
      await _pump(tester, size: _desktop, rtlMail: false);
      await tester.tap(_row('Dinner on Friday?'));
      await tester.pumpAndSettle();
      final body = _richTextContaining('Osteria del Ponte');
      expect(
        tester.renderObject<RenderParagraph>(body).textDirection,
        TextDirection.ltr,
      );
    });

    testWidgets('what is typed in compose reads its own way', (tester) async {
      await _pump(tester, rtl: false, rtlMail: false);
      await tester.tap(find.byType(ComposeFab));
      await tester.pumpAndSettle();
      final fields = find.descendant(
        of: find.byType(ComposePane),
        matching: find.byType(TextField),
      );
      final subject = fields.at(1);
      final body = fields.at(2);
      TextDirection? dir(Finder f) => tester.widget<TextField>(f).textDirection;
      expect(dir(body), TextDirection.ltr);
      await tester.enterText(body, 'مرحباً، أراك يوم الخميس');
      await tester.pump();
      expect(dir(body), TextDirection.rtl);
      await tester.enterText(subject, 'Re: موعد');
      await tester.pump();
      expect(dir(subject), TextDirection.rtl);
      await tester.enterText(body, 'Hello, مرحباً');
      await tester.pump();
      expect(dir(body), TextDirection.ltr);
    });
  });

  for (final dark in [false, true]) {
    final name = dark ? 'dark' : 'light';
    testWidgets('rtl phone inbox golden $name', (tester) async {
      await _pump(tester, dark: dark, rtlMail: false);
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/rtl_phone_inbox_$name.png'),
      );
    }, tags: ['golden']);

    testWidgets('rtl desktop reader golden $name', (tester) async {
      await _pump(tester, size: _desktop, dark: dark, rtlMail: false);
      await tester.tap(_row('Dinner on Friday?'));
      await tester.pumpAndSettle();
      await expectLater(
        find.byType(MaterialApp),
        matchesGoldenFile('goldens/rtl_desktop_reader_$name.png'),
      );
    }, tags: ['golden']);
  }

  for (final (kind, size) in [('desktop', _desktop), ('phone', _phone)]) {
    testWidgets('$kind PDF pages turn the same way by button and key', (
      tester,
    ) async {
      await _pump(tester, size: size, rtlMail: false);
      await tester.tap(find.text('Mockup v3 review').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('mockup-v3.pdf').first);
      await tester.pumpAndSettle();
      expect(find.byType(AttachPreview), findsOneWidget);
      final prev = find.bySemanticsLabel('Previous page');
      final next = find.bySemanticsLabel('Next page');
      // Physical, like the swipe and the arrow keys: previous on the
      // left pointing left, next on the right pointing right.
      expect(tester.getCenter(prev).dx, lessThan(tester.getCenter(next).dx));
      for (final button in [prev, next]) {
        final flipped = find.descendant(
          of: button,
          matching: find.byWidgetPredicate(
            (w) => w is Transform && w.transform.storage[0] < 0,
          ),
        );
        expect(flipped, findsNothing);
      }
      expect(find.text('Page 1 of 2'), findsOneWidget);
      await tester.tap(next);
      await tester.pumpAndSettle();
      expect(find.text('Page 2 of 2'), findsOneWidget);
      if (kind == 'desktop') {
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
        await tester.pumpAndSettle();
        expect(find.text('Page 1 of 2'), findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
        await tester.pumpAndSettle();
        expect(find.text('Page 2 of 2'), findsOneWidget);
      }
      await tester.tap(prev);
      await tester.pumpAndSettle();
      expect(find.text('Page 1 of 2'), findsOneWidget);
    });
  }

  testWidgets('rtl phone compose golden', (tester) async {
    await _pump(tester, rtlMail: false);
    await tester.tap(find.byType(ComposeFab));
    await tester.pumpAndSettle();
    await expectLater(
      find.byType(MaterialApp),
      matchesGoldenFile('goldens/rtl_phone_compose_light.png'),
    );
  }, tags: ['golden']);

  group('a selection over paragraphs', () {
    // Plain text as a server sends it, and the blocks the reader draws.
    const plain =
        'First line of the note.\n'
        '\n'
        'The middle paragraph, whole.\n'
        '\n'
        'Last words here.';
    const three = Readable(
      blocks: [
        BodyBlock.text([BodySpan('First line of the note.')]),
        BodyBlock.text([BodySpan('The middle paragraph, whole.')]),
        BodyBlock.text([BodySpan('Last words here.')]),
      ],
    );

    testWidgets('is copied and quoted with blank lines between them', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, three);
      final first = _richTextContaining('First');
      final last = _richTextContaining('Last');
      // From "line" to "Last words" (before " here").
      await _drag(tester, _at(tester, first, 6), _at(tester, last, 10));
      const picked =
          'line of the note.\n\nThe middle paragraph, whole.\n\nLast words';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      // A reply quotes just that, not the whole message.
      expect(quoteSource(plain, readerSelection.value, trim: true), picked);
      // Words that are not in the message still quote all of it.
      expect(
        quoteSource(plain, 'line of the note.\n\nLast words', trim: true),
        plain,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('within one paragraph, nothing is added', (tester) async {
      final copied = _clipboard(tester);
      await _body(tester, three);
      final middle = _richTextContaining('middle');
      await _drag(tester, _at(tester, middle, 4), _at(tester, middle, 20));
      expect(readerSelection.value, 'middle paragraph');
      await _ctrlC(tester);
      expect(copied, ['middle paragraph']);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    // Right to left, with a link in each paragraph: isolated on screen,
    // never in a copy or a quote.
    const arabicPlain =
        'مرحبا يا صديقي العزيز\n'
        '\n'
        'زر bank.example اليوم\n'
        '\n'
        'شكرا example.org جزيلا';
    const arabic = Readable(
      blocks: [
        BodyBlock.text([BodySpan('مرحبا يا صديقي العزيز')]),
        BodyBlock.text([
          BodySpan('زر '),
          BodySpan('bank.example', link: 'https://bank.example/'),
          BodySpan(' اليوم'),
        ]),
        BodyBlock.text([
          BodySpan('شكرا '),
          BodySpan('example.org', link: 'https://example.org/'),
          BodySpan(' جزيلا'),
        ]),
      ],
    );

    testWidgets('right to left, through links, without isolates', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, arabic);
      final first = _richTextContaining('مرحبا');
      final last = _richTextContaining('شكرا');
      expect(
        tester.widget<RichText>(last).text.toPlainText(),
        'شكرا \u2068example.org\u2069 جزيلا',
      );
      // From "صديقي" to the middle of the last link ("exam", after the
      // reader's FSI).
      await _drag(tester, _at(tester, first, 9), _at(tester, last, 10));
      const picked = 'صديقي العزيز\n\nزر bank.example اليوم\n\nشكرا exam';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      for (final c in ['\u2066', '\u2067', '\u2068', '\u2069']) {
        expect(copied.single, isNot(contains(c)));
      }
      expect(
        quoteSource(arabicPlain, readerSelection.value, trim: true),
        picked,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('on a phone, Select all copies every paragraph', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, arabic);
      await tester.longPressAt(_at(tester, _richTextContaining('مرحبا'), 1));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Select all'));
      await tester.pumpAndSettle();
      expect(readerSelection.value, arabicPlain);
      await tester.tap(find.text('Copy'));
      await tester.pumpAndSettle();
      expect(copied, [arabicPlain]);
      expect(
        quoteSource(arabicPlain, readerSelection.value, trim: true),
        arabicPlain,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.android));

    testWidgets('a list item copies as its marker and its words', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(
        tester,
        const Readable(
          blocks: [
            BodyBlock.text([BodySpan('Bring:')]),
            BodyBlock(
              kind: BlockKind.listItem,
              level: 1,
              marker: '•',
              spans: [BodySpan('bread')],
            ),
            BodyBlock(
              kind: BlockKind.listItem,
              level: 1,
              marker: '•',
              spans: [BodySpan('wine')],
            ),
          ],
        ),
      );
      final wine = _richTextContaining('wine');
      await _drag(
        tester,
        _at(tester, _richTextContaining('Bring'), 0),
        _end(tester, wine),
      );
      const picked = 'Bring:\n\n• bread\n\n• wine';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    // Right to left the marker sits on the right, after the words on
    // screen; a copy still starts with it, as the body's text does.
    const arabicList = Readable(
      blocks: [
        BodyBlock.text([BodySpan('أحضر معك:')]),
        BodyBlock(
          kind: BlockKind.listItem,
          level: 1,
          marker: '•',
          spans: [BodySpan('خبز طازج')],
        ),
        BodyBlock(
          kind: BlockKind.listItem,
          level: 1,
          marker: '•',
          spans: [
            BodySpan('حليب من '),
            BodySpan('shop.example', link: 'https://shop.example/'),
            BodySpan(' اليوم'),
          ],
        ),
      ],
    );
    const arabicListPlain =
        'أحضر معك:\n'
        '\n'
        '• خبز طازج\n'
        '• حليب من shop.example اليوم';

    testWidgets('right to left, a list item copies marker first', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, arabicList);
      final first = _richTextContaining('أحضر');
      final last = _richTextContaining('حليب');
      final length = tester
          .renderObject<RenderParagraph>(last)
          .text
          .toPlainText()
          .length;
      // From the first letter to the last one, on the left. (Past the
      // text, on its left, Flutter takes a point as before it.)
      await _drag(
        tester,
        _at(tester, first, 0) - const Offset(1, 0),
        _at(tester, last, length),
      );
      const picked = 'أحضر معك:\n\n• خبز طازج\n\n• حليب من shop.example اليوم';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      for (final c in ['\u2066', '\u2067', '\u2068', '\u2069']) {
        expect(copied.single, isNot(contains(c)));
      }
      // A reply quotes just that, not the whole message.
      expect(
        quoteSource(arabicListPlain, readerSelection.value, trim: true),
        picked,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('right to left, one list item from the line above', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, arabicList);
      final first = _richTextContaining('أحضر');
      final bread = _richTextContaining('خبز');
      // From the end of the line above, on its left, to the end of the
      // first item.
      await _drag(
        tester,
        _at(tester, first, 'أحضر معك:'.length),
        _at(tester, bread, 'خبز طازج'.length),
      );
      expect(readerSelection.value, '• خبز طازج');
      await _ctrlC(tester);
      expect(copied, ['• خبز طازج']);
      expect(
        quoteSource(arabicListPlain, readerSelection.value, trim: true),
        '• خبز طازج',
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    // A reply in a thread: the reader shows quoted lines without their
    // "> ", the body keeps it.
    const thread =
        'Sounds good, see below.\n'
        '\n'
        '> Quoted one, which runs\n'
        '> over two lines.\n'
        '>\n'
        '> Quoted two.\n'
        '>> Older words.';

    testWidgets('quoted paragraphs copy and quote without their marks', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, Readable.fromText(thread));
      final one = _richTextContaining('Quoted one');
      final older = _richTextContaining('Older');
      await _drag(tester, _at(tester, one, 0), _end(tester, older));
      const picked =
          'Quoted one, which runs\nover two lines.\n\nQuoted two.\n\n'
          'Older words.';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      expect(quoteSource(thread, readerSelection.value, trim: true), picked);
      // Words that are not in the message still quote all of it.
      expect(
        quoteSource(thread, 'Quoted one.\n\nQuoted two.', trim: true),
        thread,
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('a quoted paragraph over several lines', (tester) async {
      final copied = _clipboard(tester);
      await _body(tester, Readable.fromText(thread));
      final one = _richTextContaining('Quoted one');
      // From "runs" to "two" (before " lines.").
      await _drag(tester, _at(tester, one, 18), _at(tester, one, 31));
      const picked = 'runs\nover two';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      expect(quoteSource(thread, readerSelection.value, trim: true), picked);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('a date chip stays out of the selection', (tester) async {
      final copied = _clipboard(tester);
      const plain = 'Can we talk Friday at 10?\n\nThanks, Luca';
      await _body(
        tester,
        Readable(
          blocks: const [
            BodyBlock.text([BodySpan('Can we talk Friday at 10?')]),
            BodyBlock.text([BodySpan('Thanks, Luca')]),
          ],
          dates: [
            FoundDate(
              block: 0,
              start: 12,
              end: 24,
              at: DateTime(2026, 10, 16, 10),
              uid: 'friday',
            ),
          ],
        ),
        dateChip: (_) => const Text('Add Friday 10:00 to calendar'),
      );
      expect(find.text('Add Friday 10:00 to calendar'), findsOneWidget);
      final first = _richTextContaining('Can we');
      final last = _richTextContaining('Thanks');
      await _drag(tester, _at(tester, first, 0), _end(tester, last));
      expect(readerSelection.value, plain);
      await _ctrlC(tester);
      expect(copied, [plain]);
      expect(quoteSource(plain, readerSelection.value, trim: true), plain);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    // The reader draws "•" where the plain text body writes "* " or "- ".
    const list = Readable(
      blocks: [
        BodyBlock.text([BodySpan('Before you come:')]),
        BodyBlock(
          kind: BlockKind.listItem,
          level: 1,
          marker: '•',
          spans: [BodySpan('Buy fresh milk')],
        ),
        BodyBlock(
          kind: BlockKind.listItem,
          level: 1,
          marker: '•',
          spans: [BodySpan('Call Anna')],
        ),
      ],
    );
    const listPlain = 'Before you come:\n\n* Buy fresh milk\n- Call Anna';

    testWidgets('a double click on a list item copies just the word', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, list);
      final milk = _richTextContaining('Buy fresh');
      await _doubleClick(tester, _at(tester, milk, 1));
      expect(readerSelection.value, 'Buy');
      await _ctrlC(tester);
      expect(copied, ['Buy']);
      expect(quoteSource(listPlain, readerSelection.value, trim: true), 'Buy');
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('a list item from its first word copies no marker', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, list);
      final milk = _richTextContaining('Buy fresh');
      final anna = _richTextContaining('Call Anna');
      await _drag(tester, _at(tester, milk, 0), _end(tester, anna));
      // The marker of an item the selection comes into is copied.
      const picked = 'Buy fresh milk\n\n• Call Anna';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      expect(quoteSource(listPlain, readerSelection.value, trim: true), picked);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('a list item from the line above copies its marker', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      await _body(tester, list);
      final above = _richTextContaining('Before');
      final milk = _richTextContaining('Buy fresh');
      await _drag(
        tester,
        _at(tester, above, 'Before you '.length),
        _end(tester, milk),
      );
      const picked = 'come:\n\n• Buy fresh milk';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      // The body writes "* " for that marker: a reply still quotes just
      // the selection.
      expect(quoteSource(listPlain, readerSelection.value, trim: true), picked);
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    // An item that starts with a link starts with the isolate around it.
    const linkFirst = Readable(
      blocks: [
        BodyBlock.text([BodySpan('Links:')]),
        BodyBlock(
          kind: BlockKind.listItem,
          level: 1,
          marker: '•',
          spans: [
            BodySpan('shop.example', link: 'https://shop.example/'),
            BodySpan(' today'),
          ],
        ),
      ],
    );

    testWidgets('a list item that starts with a link', (tester) async {
      final copied = _clipboard(tester);
      await _body(tester, linkFirst);
      final above = _richTextContaining('Links');
      final item = _richTextContaining('today');
      // Into the item only as far as the isolate before the link: no
      // marker, and nothing of the item.
      await _drag(
        tester,
        _at(tester, above, 'Links:'.length),
        _at(tester, item, 1),
      );
      expect(readerSelection.value ?? '', isNot(contains('•')));
      expect(readerSelection.value ?? '', isEmpty);
      // The whole item from the line above: the marker comes first,
      // though its first character is the isolate.
      await _drag(
        tester,
        _at(tester, above, 'Links'.length),
        _end(tester, item),
      );
      const picked = ':\n\n• shop.example today';
      expect(readerSelection.value, picked);
      await _ctrlC(tester);
      expect(copied, [picked]);
      for (final c in ['\u2066', '\u2067', '\u2068', '\u2069']) {
        expect(copied.single, isNot(contains(c)));
      }
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

    testWidgets('a selection that starts with ">" quotes just itself', (
      tester,
    ) async {
      // An HTML mail's text, where ">" is the sender's, not a quote.
      const plain = 'Survey results:\n\n>50% of users said yes.';
      await _body(
        tester,
        const Readable(
          blocks: [
            BodyBlock.text([BodySpan('Survey results:')]),
            BodyBlock.text([BodySpan('>50% of users said yes.')]),
          ],
        ),
      );
      final line = _richTextContaining('users');
      await _drag(
        tester,
        _at(tester, line, 0),
        _at(tester, line, '>50% of users'.length),
      );
      expect(readerSelection.value, '>50% of users');
      expect(
        quoteSource(plain, readerSelection.value, trim: true),
        '>50% of users',
      );
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));
  });
}
