import 'dart:async';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/compose/compose_pane.dart';
import 'package:piuma_mail/compose/rich_body.dart';
import 'package:piuma_mail/inbox/inbox_screen.dart';
import 'package:piuma_mail/inbox/phone_parts.dart' show ComposeFab;
import 'package:piuma_mail/inbox/tablet_parts.dart' show touchDevice;
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';

// What is being written is never replaced, saved over, sent twice or lost:
// whatever arrives late, however slow a save is, however the window changes.

final _now = DateTime(2026, 10, 15, 10, 30);

const _desktop = Size(1440, 900);
const _narrow = Size(800, 900);
const _phone = Size(390, 844);

/// The demo, as slow as a test asks: each call waits for its completer.
class _Slow extends DemoMailSource {
  _Slow() : super(now: _now);

  Completer<void>? saving, opening, answering, sending;

  /// Every draft given to save, and every one given to send.
  final saves = <Draft>[], sends = <Draft>[];
  int discards = 0;

  /// The next send fails before it is queued.
  Object? failQueue;

  @override
  Future<DraftCopy> saveDraft(Draft draft) async {
    saves.add(draft);
    await saving?.future;
    return super.saveDraft(draft);
  }

  @override
  Future<void> discardDraft(DraftCopy copy) {
    discards++;
    return super.discardDraft(copy);
  }

  @override
  Future<Draft> openDraft(MailRow row) async {
    await opening?.future;
    return super.openDraft(row);
  }

  @override
  Future<MailEnvelope?> envelope(MailRow row) async {
    await answering?.future;
    return super.envelope(row);
  }

  @override
  Future<int> sendWithUndo(Draft draft, Duration window) async {
    sends.add(draft);
    await sending?.future;
    if (failQueue case final e?) {
      failQueue = null;
      throw e;
    }
    return super.sendWithUndo(draft, window);
  }
}

void _resize(WidgetTester tester, Size size) {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
}

Future<_Slow> _pump(
  WidgetTester tester, {
  Size size = _desktop,
  _Slow? source,
}) async {
  _resize(tester, size);
  addTearDown(tester.view.reset);
  final s = source ?? _Slow();
  await tester.pumpWidget(
    PiumaApp(
      initialDark: false,
      home: (_, _) =>
          InboxScreen(source: s, onAddAccount: () {}, now: () => _now),
    ),
  );
  await tester.pump(const Duration(seconds: 2));
  await tester.pumpAndSettle();
  return s;
}

Finder _field(int i) => find
    .descendant(of: find.byType(ComposePane), matching: find.byType(TextField))
    .at(i);

TextEditingController _controller(WidgetTester tester, int i) =>
    tester.widget<TextField>(_field(i)).controller!;

String _text(WidgetTester tester, int i) => _controller(tester, i).text;

Future<void> _compose(WidgetTester tester) async {
  final button = [
    find.byType(ComposeFab),
    find.text('Compose'),
    find.bySemanticsLabel('Compose'),
  ].firstWhere((f) => f.evaluate().isNotEmpty);
  await tester.tap(button);
  await tester.pumpAndSettle();
}

Future<void> _write(
  WidgetTester tester, {
  String to = 'luca@studio.it',
  String subject = 'Mockups approved',
  String body = 'We start Monday.',
}) async {
  await _compose(tester);
  await tester.enterText(_field(0), '$to,');
  await tester.enterText(_field(1), subject);
  await tester.enterText(_field(2), body);
  await tester.pump();
}

Future<void> _close(WidgetTester tester) async {
  await tester.tap(find.byTooltip('Close'));
  await tester.pumpAndSettle();
}

Future<_Slow> _withDraft() async {
  final source = _Slow();
  await source.saveDraft(
    const Draft(
      accountId: 1,
      to: ['luca@studio.it'],
      subject: 'Ideas for the trip',
      body: 'Lisbon in March?',
    ),
  );
  source.saves.clear();
  return source;
}

void main() {
  group('what arrives late', () {
    testWidgets('a refused send waits for the message being written', (
      tester,
    ) async {
      final source = await _pump(tester);
      source.failNextSend = const SendException(SendError.rejected, '550 no');
      await _write(tester);
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      await _write(tester, to: 'sara@studio.it', subject: 'Second', body: 'B');
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();

      // The second is as it was; the first waits in the Outbox, on disk.
      expect(_text(tester, 1), 'Second');
      expect(_text(tester, 2), 'B');
      expect(find.textContaining('refused the message'), findsOne);
      final waiting = await source.outbox(null);
      expect(waiting.single.subject, 'Mockups approved');

      await _close(tester);
      expect(_text(tester, 1), 'Mockups approved');
      expect(_text(tester, 2), 'We start Monday.');
      expect(await source.outbox(null), isEmpty);
      expect(source.drafts.single.subject, 'Second');
    });

    testWidgets('a send that can’t be queued waits too, in Drafts', (
      tester,
    ) async {
      final source = await _pump(tester);
      source
        ..sending = Completer()
        ..failQueue = StateError('the disk is full');
      await _write(tester);
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle();
      await _write(tester, subject: 'Second', body: 'B');
      source.sending!.complete();
      await tester.pumpAndSettle();

      expect(_text(tester, 1), 'Second');
      expect(source.drafts.map((d) => d.subject), ['Mockups approved']);
      await _close(tester);
      expect(_text(tester, 1), 'Mockups approved');

      // It goes on from that copy: sent, it leaves none behind.
      source.sending = null;
      await tester.tap(find.text('Send'));
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();
      expect(source.sent.single.subject, 'Mockups approved');
      expect(source.drafts.map((d) => d.subject), ['Second']);
    });

    testWidgets('a draft slow to open never replaces what is typed', (
      tester,
    ) async {
      final source = await _pump(tester, source: await _withDraft());
      source.opening = Completer();
      await tester.tap(find.text('Drafts'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Ideas for the trip'));
      await tester.pumpAndSettle();
      await _write(tester);
      source.opening!.complete();
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Mockups approved');
      expect(_text(tester, 2), 'We start Monday.');

      await _close(tester);
      expect(_text(tester, 1), 'Ideas for the trip');
    });

    testWidgets('a reply slow to open never replaces what is typed', (
      tester,
    ) async {
      final source = await _pump(tester);
      source.answering = Completer();
      await tester.tap(find.text('Dinner on Friday?').first);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.keyR);
      await tester.pumpAndSettle();
      expect(find.byType(ComposePane), findsNothing);
      await _write(tester);
      source.answering!.complete();
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Mockups approved');

      await _close(tester);
      expect(_text(tester, 1), contains('Dinner on Friday?'));
    });

    testWidgets('Compose pressed again keeps what is written', (tester) async {
      final source = await _pump(tester);
      await _write(tester);
      await tester.tap(find.text('Compose'));
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Mockups approved');
      await _close(tester);
      expect(find.byType(ComposePane), findsNothing);
      expect(source.drafts.single.subject, 'Mockups approved');
    });

    testWidgets('Undo while another is written keeps both', (tester) async {
      final source = await _pump(tester);
      await _write(tester);
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      await _write(tester, subject: 'Second', body: 'B');
      await tester.tap(find.text('Undo'));
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Second');
      // Out of the Outbox, it is in Drafts until its turn.
      expect(await source.outbox(null), isEmpty);
      expect(source.drafts.map((d) => d.subject), ['Mockups approved']);
      await _close(tester);
      expect(_text(tester, 1), 'Mockups approved');
      await tester.pump(const Duration(seconds: 15));
      expect(source.sent, isEmpty);
    });
  });

  group('what waits its turn', () {
    /// Asks for a reply, which comes only once [_Slow.answering] does.
    Future<void> askReply(WidgetTester tester, _Slow source) async {
      source.answering = Completer();
      await tester.tap(find.text('Dinner on Friday?').first);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.keyR);
      await tester.pumpAndSettle();
    }

    testWidgets('opens in the order it came, however slow the first', (
      tester,
    ) async {
      final source = await _pump(tester);
      await askReply(tester, source);
      await _write(tester);
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      await _write(tester, subject: 'Second', body: 'B');
      // The first, back from the Outbox, takes its time to be kept.
      final keeping = source.saving = Completer<void>();
      await tester.tap(find.text('Undo'));
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      source.answering!.complete();
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Second');

      // The one closed is saved a moment later: its toast doesn't let the
      // reply past the first.
      final closing = source.saving = Completer<void>();
      await _close(tester);
      source.saving = null;
      closing.complete();
      await tester.pumpAndSettle();
      expect(find.text('Draft saved'), findsOneWidget);
      expect(find.byType(ComposePane), findsNothing);
      keeping.complete();
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Mockups approved');
      await _close(tester);
      expect(_text(tester, 1), contains('Dinner on Friday?'));
      // Its Undo window ends; it was taken back.
      await tester.pump(const Duration(seconds: 11));
      expect(source.sent, isEmpty);
    });

    testWidgets('opens even when the one before it is gone', (tester) async {
      final source = await _pump(tester);
      await askReply(tester, source);
      source.failNextSend = const SendException(SendError.rejected, '550 no');
      await _write(tester);
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      await _compose(tester);
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();
      source.answering!.complete();
      await tester.pumpAndSettle();
      // Taken out of the Outbox meanwhile, by another window.
      await source.reopenOutgoing((await source.outbox(null)).single.id);
      await tester.pumpAndSettle();

      await _close(tester);
      expect(_text(tester, 1), contains('Dinner on Friday?'));
    });
  });

  group('saving', () {
    testWidgets('the first change to an opened draft is saved', (tester) async {
      final source = await _pump(tester, source: await _withDraft());
      await tester.tap(find.text('Drafts'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Ideas for the trip'));
      await tester.pumpAndSettle();
      await tester.enterText(_field(2), 'Lisbon in April?');
      await tester.pump(autosaveDelay);
      await tester.pumpAndSettle();
      expect(source.drafts.single.body, 'Lisbon in April?');
    });

    testWidgets('what is typed during a save is saved after it', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester, body: 'One');
      source.saving = Completer();
      await tester.pump(autosaveDelay);
      expect(source.saves.single.body, 'One');
      await tester.enterText(_field(2), 'One two');
      source.saving!.complete();
      source.saving = null;
      await tester.pump();
      // Closed before the next pause: the end of that save didn't make it
      // look saved.
      await _close(tester);
      expect(source.saves.last.body, 'One two');
      expect(source.drafts.single.body, 'One two');
    });

    testWidgets('a failed save is still to be saved', (tester) async {
      final source = await _pump(tester);
      source.failDraftSaves = true;
      await _write(tester);
      await tester.pump(autosaveDelay);
      await tester.pumpAndSettle();
      expect(find.text('Not saved'), findsOneWidget);
      source.failDraftSaves = false;
      await _close(tester);
      expect(source.drafts.single.subject, 'Mockups approved');
    });

    testWidgets('taken off the screen, what was typed is saved', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester);
      await tester.pumpWidget(const SizedBox());
      await tester.pumpAndSettle();
      expect(source.drafts.single.body, 'We start Monday.');
    });

    testWidgets('closing without edits after Undo send still saves the draft', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester);
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      await tester.tap(find.text('Undo'));
      await tester.pumpAndSettle();
      expect(_text(tester, 1), 'Mockups approved');

      await _close(tester);
      expect(find.text('Draft saved'), findsOneWidget);
      expect(source.drafts.single.subject, 'Mockups approved');
      expect(source.drafts.single.body, 'We start Monday.');
      await tester.pump(const Duration(seconds: 11));
      expect(source.sent, isEmpty);
    });

    testWidgets(
      'closing without edits after Undo send keeps edits made after autosave',
      (tester) async {
        final source = await _pump(tester);
        await _write(tester, body: 'First version.');
        await tester.pump(autosaveDelay);
        await tester.pumpAndSettle();
        expect(source.drafts.single.body, 'First version.');

        await tester.enterText(_field(2), 'First version, with more.');
        await tester.pump();
        await tester.tap(find.text('Send'));
        await tester.pumpAndSettle(const Duration(milliseconds: 100));
        await tester.tap(find.text('Undo'));
        await tester.pumpAndSettle();
        expect(_text(tester, 2), 'First version, with more.');

        await _close(tester);
        expect(find.text('Draft saved'), findsOneWidget);
        expect(source.drafts.single.body, 'First version, with more.');
        await tester.pump(const Duration(seconds: 11));
        expect(source.sent, isEmpty);
      },
    );

    testWidgets(
      'taken off screen after a refused send reopens still saves the draft',
      (tester) async {
        final source = await _pump(tester);
        source.failNextSend = const SendException(SendError.rejected, '550 no');
        await _write(tester);
        await tester.tap(find.text('Send'));
        await tester.pump(const Duration(seconds: 11));
        await tester.pumpAndSettle();
        expect(_text(tester, 1), 'Mockups approved');

        await tester.pumpWidget(const SizedBox());
        await tester.pumpAndSettle();
        expect(source.drafts.single.body, 'We start Monday.');
      },
    );

    testWidgets(
      'closing without edits after Reopen from failed save saves once possible',
      (tester) async {
        final source = await _pump(tester);
        source.failDraftSaves = true;
        await _write(tester);
        await tester.pump(autosaveDelay);
        await tester.pumpAndSettle();
        await _close(tester);
        expect(find.text('Draft not saved'), findsOneWidget);
        await tester.tap(find.text('Reopen'));
        await tester.pumpAndSettle();

        source.failDraftSaves = false;
        await _close(tester);
        expect(find.text('Draft saved'), findsOneWidget);
        expect(source.drafts.single.subject, 'Mockups approved');
      },
    );

    testWidgets('discarding an unsaved non-empty draft offers Undo', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester);
      await tester.tap(find.byTooltip('Discard draft'));
      await tester.pumpAndSettle();
      expect(find.byType(ComposePane), findsNothing);
      expect(find.text('Draft discarded'), findsOneWidget);

      await tester.tap(find.text('Undo'));
      await tester.pumpAndSettle();
      expect(find.byType(ComposePane), findsOneWidget);
      expect(_text(tester, 1), 'Mockups approved');
      expect(_text(tester, 2), 'We start Monday.');
      expect(source.drafts.single.body, 'We start Monday.');
    });
  });

  group('ending', () {
    testWidgets('Send twice during a save sends once, with the last words', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester, body: 'One');
      source.saving = Completer();
      await tester.pump(autosaveDelay);
      await tester.tap(find.text('Send'));
      await tester.pump();
      await tester.enterText(_field(2), 'One two');
      await tester.tap(find.text('Send'));
      await tester.pump();
      // No other save starts after the one it waits for.
      await tester.pump(autosaveDelay * 2);
      expect(source.saves, hasLength(1));
      expect(source.sends, isEmpty);
      source.saving!.complete();
      await tester.pump(const Duration(seconds: 1));
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();
      expect(source.sends, hasLength(1));
      expect(source.sent.single.body, 'One two');
      expect(source.sent.single.copy, isNotNull);
      expect(source.drafts, isEmpty);
    });

    testWidgets('Send then Discard only sends', (tester) async {
      final source = await _pump(tester);
      await _write(tester);
      source.saving = Completer();
      await tester.pump(autosaveDelay);
      await tester.tap(find.text('Send'));
      await tester.pump();
      await tester.tap(find.byTooltip('Discard draft'));
      await tester.tap(find.byTooltip('Close'));
      await tester.pump();
      source.saving!.complete();
      await tester.pump(const Duration(seconds: 1));
      expect(source.discards, 0);
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();
      expect(source.sent.single.subject, 'Mockups approved');
      expect(source.saves, hasLength(1));
    });

    testWidgets('Discard during a save leaves no copy and sends nothing', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester);
      source.saving = Completer();
      await tester.pump(autosaveDelay);
      await tester.tap(find.byTooltip('Discard draft'));
      await tester.pump();
      await tester.tap(find.text('Send'));
      await tester.pump();
      source.saving!.complete();
      await tester.pumpAndSettle();
      expect(find.byType(ComposePane), findsNothing);
      expect(source.drafts, isEmpty);
      expect(source.sends, isEmpty);
      await tester.pump(autosaveDelay * 2);
      expect(source.drafts, isEmpty);
    });

    testWidgets('a send that can’t go leaves saving on', (tester) async {
      final source = await _pump(tester);
      await _write(tester, to: 'luca@studio');
      await tester.tap(find.text('Send'));
      await tester.pumpAndSettle();
      expect(source.sends, isEmpty);
      await tester.enterText(_field(2), 'We start Tuesday.');
      await tester.pump(autosaveDelay);
      await tester.pumpAndSettle();
      expect(source.drafts.single.body, 'We start Tuesday.');
    });

    testWidgets('another sender keeps the copy’s own account', (tester) async {
      final source = await _pump(tester, source: await _withDraft());
      final copy = source.drafts.single.copy!;
      await tester.tap(find.text('Drafts'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Ideas for the trip'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Personal · matteo@posta.it'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('matteo@studio.it').last);
      await tester.pumpAndSettle(const Duration(milliseconds: 100));
      await tester.tap(find.text('Send'));
      await tester.pump(const Duration(milliseconds: 100));
      expect(source.sends.single.accountId, 2);
      expect(source.sends.single.copy, copy);
      expect(copy.accountId, 1);
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();
    });
  });

  group('the window changes', () {
    for (final (name, sizes) in [
      ('a window', [_narrow, _phone, _narrow, _desktop]),
      ('from the phone’s layout', [_desktop, _phone]),
      ('a tablet turned', [const Size(820, 1180), const Size(1180, 820)]),
    ]) {
      testWidgets('$name resized while typing keeps the message', (
        tester,
      ) async {
        touchDevice = name == 'a tablet turned';
        addTearDown(() => touchDevice = false);
        final before = pickFiles;
        addTearDown(() => pickFiles = before);
        pickFiles = () async => [
          XFile.fromData(
            Uint8List(2048),
            name: 'plan.pdf',
            path: 'plan.pdf',
            length: 2048,
          ),
        ];
        final start = switch (name) {
          'from the phone’s layout' => _phone,
          'a tablet turned' => sizes.last,
          _ => _desktop,
        };
        final source = await _pump(tester, size: start);
        await _write(tester);
        await tester.tap(find.byTooltip('Attach file'));
        await tester.pumpAndSettle();
        expect(find.text('plan.pdf'), findsOneWidget);
        // Bold words, and some of them selected.
        final body = _controller(tester, 2) as RichBodyController;
        body.marks = const [BodyMark(BodyMarkKind.bold, 0, 2)];
        await tester.showKeyboard(_field(2));
        body.selection = const TextSelection(baseOffset: 3, extentOffset: 8);
        await tester.pump();
        final pane = tester.state(find.byType(ComposePane));
        final marks = body.marks;

        for (final size in sizes) {
          _resize(tester, size);
          await tester.pump();
          await tester.pump(const Duration(milliseconds: 100));
          expect(tester.takeException(), isNull);
          expect(tester.state(find.byType(ComposePane)), same(pane));
          expect(_text(tester, 1), 'Mockups approved');
          final now = _controller(tester, 2) as RichBodyController;
          expect(now.text, 'We start Monday.');
          expect(now.marks, marks);
          expect(now.selection.start, 3);
          expect(now.selection.end, 8);
          expect(find.text('luca@studio.it'), findsWidgets);
          expect(find.text('plan.pdf'), findsOneWidget);
          // The keyboard still writes in the body.
          expect(tester.testTextInput.hasAnyClients, isTrue);
          expect(tester.widget<TextField>(_field(2)).focusNode!.hasFocus, true);
        }

        // The save planned before the change still comes.
        await tester.pump(autosaveDelay);
        await tester.pumpAndSettle();
        expect(source.saves, hasLength(1));
        final saved = source.drafts.single;
        expect(saved.body, 'We start Monday.');
        expect(saved.files.single.name, 'plan.pdf');
        expect(saved.marks, marks);

        // Typing goes on, on the same copy.
        tester.testTextInput.enterText('We start Tuesday.');
        await tester.pump(autosaveDelay);
        await tester.pumpAndSettle();
        expect(source.drafts.single.body, 'We start Tuesday.');
      });
    }

    testWidgets('an address not finished yet stays being typed', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester);
      await tester.showKeyboard(_field(0));
      tester.testTextInput.enterText('sara@stu');
      await tester.pump();
      for (final size in [_narrow, _phone, _desktop]) {
        _resize(tester, size);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 100));
        expect(tester.takeException(), isNull);
        expect(_text(tester, 0), 'sara@stu');
        expect(_controller(tester, 0).selection.baseOffset, 8);
        expect(tester.widget<TextField>(_field(0)).focusNode!.hasFocus, true);
      }
      tester.testTextInput.enterText('sara@studio.it,');
      await tester.pump(autosaveDelay);
      await tester.pumpAndSettle();
      expect(source.drafts.single.to, ['luca@studio.it', 'sara@studio.it']);
    });

    testWidgets('a save running while it is resized is not lost', (
      tester,
    ) async {
      final source = await _pump(tester);
      await _write(tester, body: 'One');
      source.saving = Completer();
      await tester.pump(autosaveDelay);
      _resize(tester, _phone);
      await tester.pump();
      await tester.enterText(_field(2), 'One two');
      _resize(tester, _narrow);
      await tester.pump();
      source.saving!.complete();
      await tester.pump(autosaveDelay);
      await tester.pumpAndSettle();
      // One copy, with the last words.
      expect(source.drafts.single.body, 'One two');
    });

    testWidgets('suggestions of the layout left behind go', (tester) async {
      await _pump(tester);
      await _compose(tester);
      await tester.showKeyboard(_field(0));
      await tester.enterText(_field(0), 'gi');
      await tester.pump(suggestDelay);
      await tester.pumpAndSettle();
      expect(find.text('giulia.romano@posta.it'), findsOneWidget);
      _resize(tester, _phone);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.text('giulia.romano@posta.it'), findsNothing);
      expect(_text(tester, 0), endsWith('gi'));
      await tester.enterText(_field(0), 'giu');
      await tester.pump(suggestDelay);
      await tester.pumpAndSettle();
      expect(find.text('giulia.romano@posta.it'), findsOneWidget);
    });
  });
}
