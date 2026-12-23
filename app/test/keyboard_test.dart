import 'dart:ui' show PointerDeviceKind, Tristate;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/compose/compose_pane.dart';
import 'package:piuma_mail/design/focus_ring.dart';
import 'package:piuma_mail/design/motion.dart';
import 'package:piuma_mail/inbox/inbox_screen.dart';
import 'package:piuma_mail/mail/demo_source.dart';
import 'package:piuma_mail/mail/mail_source.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/onboarding/add_account_screen.dart';
import 'package:piuma_mail/settings/settings_screen.dart';
import 'package:piuma_mail/widgets/switch.dart';

final _now = DateTime(2026, 10, 15, 10, 30);

/// The controls with a ring around them now.
Iterable<RenderFocusRing> _rings(WidgetTester tester) => tester
    .renderObjectList<RenderFocusRing>(find.byType(FocusRing))
    .where((r) => r.show);

/// Presses Tab until [what] (or something in it) has the focus.
Future<void> _tabTo(WidgetTester tester, Finder what, {int most = 60}) async {
  for (var i = 0; i < most; i++) {
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    final at = FocusManager.instance.primaryFocus?.context as Element?;
    if (at == null) continue;
    for (final e in what.evaluate()) {
      if (e == at) return;
      var inside = false;
      at.visitAncestorElements((a) => !(inside = a == e));
      if (inside) return;
    }
  }
  fail('Tab never reaches $what');
}

Finder _pressable(String label) => find.byWidgetPredicate(
  (w) => w is PiumaPressable && w.semanticLabel == label,
);

Future<DemoMailSource> _show(
  WidgetTester tester,
  Widget Function(DemoMailSource source) home,
) async {
  tester.view.physicalSize = const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final source = DemoMailSource(now: _now);
  await tester.pumpWidget(PiumaApp(home: (_, _) => home(source)));
  await _settle(tester);
  return source;
}

/// Lets what enters run its timer and finish.
Future<void> _settle(WidgetTester tester) async {
  await tester.pumpAndSettle();
  await tester.pump(const Duration(milliseconds: 300));
  await tester.pumpAndSettle();
}

/// Touches first or keys first, as the focus sees it.
void _highlight(FocusHighlightStrategy strategy) {
  FocusManager.instance.highlightStrategy = strategy;
  addTearDown(
    () => FocusManager.instance.highlightStrategy =
        FocusHighlightStrategy.automatic,
  );
}

void main() {
  group('a pressable', () {
    Future<List<String>> two(
      WidgetTester tester, {
      bool enabled = true,
      Map<ShortcutActivator, VoidCallback> around = const {},
    }) async {
      final pressed = <String>[];
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => Scaffold(
            body: CallbackShortcuts(
              bindings: around,
              child: Column(
                children: [
                  for (final name in ['one', 'two'])
                    PiumaPressable(
                      onTap: enabled ? () => pressed.add(name) : null,
                      semanticLabel: name,
                      child: const SizedBox(width: 80, height: 40),
                    ),
                ],
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      return pressed;
    }

    testWidgets('takes the focus with Tab, and Enter and Space press it', (
      tester,
    ) async {
      final pressed = await two(tester);
      await _tabTo(tester, _pressable('one'));
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
      expect(pressed, ['one', 'one', 'one']);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      expect(pressed.last, 'two');
    });

    testWidgets('presses once while a key is held', (tester) async {
      final pressed = await two(tester);
      await _tabTo(tester, _pressable('one'));
      await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
      expect(pressed, ['one']);
    });

    testWidgets('comes before what Enter means around it, but leaves '
        'shortcuts alone', (tester) async {
      var around = 0;
      final pressed = await two(
        tester,
        around: {
          const SingleActivator(LogicalKeyboardKey.enter): () => around++,
          const SingleActivator(LogicalKeyboardKey.enter, control: true): () =>
              around += 10,
        },
      );
      await _tabTo(tester, _pressable('one'));
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect((pressed.length, around), (1, 0));
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      expect((pressed.length, around), (1, 10));
    });

    testWidgets('shows its ring for the keyboard only', (tester) async {
      _highlight(FocusHighlightStrategy.automatic);
      await two(tester);
      expect(_rings(tester), isEmpty);
      await _tabTo(tester, _pressable('one'));
      expect(_rings(tester), hasLength(1));
      // A finger or the mouse: the ring goes, and none comes with it.
      await tester.tap(_pressable('two'));
      await tester.pumpAndSettle();
      expect(_rings(tester), isEmpty);
    });

    testWidgets('a mouse click never draws a ring', (tester) async {
      _highlight(FocusHighlightStrategy.alwaysTraditional);
      final pressed = await two(tester);
      await tester.tap(_pressable('one'), kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
      expect(pressed, ['one']);
      expect(_rings(tester), isEmpty);
    });

    /// Asks for [ActivateIntent] from a pressable with a focusable child.
    Future<List<String>> activate(
      WidgetTester tester, {
      required bool enabled,
      required bool child,
    }) async {
      final pressed = <String>[];
      final inside = FocusNode();
      addTearDown(inside.dispose);
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => Actions(
            actions: {
              ActivateIntent: CallbackAction<ActivateIntent>(
                onInvoke: (_) => pressed.add('around'),
              ),
              ButtonActivateIntent: CallbackAction<ButtonActivateIntent>(
                onInvoke: (_) => pressed.add('around'),
              ),
            },
            child: Center(
              child: PiumaPressable(
                semanticLabel: 'one',
                onTap: enabled ? () => pressed.add('one') : null,
                child: Focus(
                  focusNode: inside,
                  child: const SizedBox(width: 80, height: 40),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      if (child) {
        inside.requestFocus();
      } else {
        inside.parent!.requestFocus();
      }
      await tester.pumpAndSettle();
      final at = FocusManager.instance.primaryFocus!;
      expect(at == inside, child);
      Actions.maybeInvoke(at.context!, const ActivateIntent());
      Actions.maybeInvoke(at.context!, const ButtonActivateIntent());
      return pressed;
    }

    testWidgets('answers ActivateIntent only for itself', (tester) async {
      expect(await activate(tester, enabled: true, child: false), [
        'one',
        'one',
      ]);
      expect(await activate(tester, enabled: true, child: true), [
        'around',
        'around',
      ]);
      expect(await activate(tester, enabled: false, child: true), [
        'around',
        'around',
      ]);
    });

    testWidgets('too small for a ring inside it, draws none', (tester) async {
      _highlight(FocusHighlightStrategy.alwaysTraditional);
      await tester.pumpWidget(
        PiumaApp(
          home: (_, _) => Center(
            child: ClipRect(
              child: PiumaPressable(
                semanticLabel: 'one',
                onTap: () {},
                child: const SizedBox(width: 4, height: 4),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await _tabTo(tester, _pressable('one'));
      expect(_rings(tester), hasLength(1));
      expect(tester.takeException(), isNull);
    });

    testWidgets('is passed over while it does nothing', (tester) async {
      await two(tester, enabled: false);
      for (var i = 0; i < 4; i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pump();
        expect(_rings(tester), isEmpty);
      }
    });
  });

  testWidgets('Settings: a section opens and a switch turns from the keys', (
    tester,
  ) async {
    final source = await _show(
      tester,
      (source) =>
          SettingsScreen(source: source, onBack: () {}, onAddAccount: () {}),
    );
    await _tabTo(tester, _pressable('Privacy & security'));
    expect(_rings(tester), hasLength(1));
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await _settle(tester);
    expect(find.byType(PrivacyPage), findsOneWidget);

    final before = (await source.privacySettings()).blockImages;
    await _tabTo(
      tester,
      find.byWidgetPredicate(
        (w) => w is PiumaSwitch && w.label == 'Block remote images',
      ),
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await _settle(tester);
    expect((await source.privacySettings()).blockImages, !before);
  });

  testWidgets('Compose: Cc opens and the form goes on from the keys', (
    tester,
  ) async {
    await _show(
      tester,
      (source) =>
          InboxScreen(source: source, onAddAccount: () {}, now: () => _now),
    );
    await tester.pump(const Duration(seconds: 2));
    await _settle(tester);
    await tester.tap(find.text('Compose'));
    await _settle(tester);
    final pane = find.byType(ComposePane);
    expect(pane, findsOneWidget);
    final fields = find.descendant(of: pane, matching: find.byType(TextField));
    final before = fields.evaluate().length;
    final cc = find.descendant(of: pane, matching: _pressable('Cc  Bcc'));
    await _tabTo(tester, cc);
    expect(_rings(tester), hasLength(1));
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await _settle(tester);
    expect(fields.evaluate().length, greaterThan(before));
  });

  testWidgets('Add account: a provider and the server type from the keys', (
    tester,
  ) async {
    await _show(
      tester,
      (source) => AddAccountScreen(
        source: source,
        onDone: (_) {},
        now: () => _now,
        preset: const AccountPreset(name: 'Work', email: 'matteo@studio.it'),
      ),
    );
    final jmap = _pressable('JMAP');
    await _tabTo(tester, jmap);
    expect(_rings(tester), hasLength(1));
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await _settle(tester);
    expect(find.bySemanticsLabel('JMAP server'), findsWidgets);
    // The account's color too, which has no word on it.
    final color = find.descendant(
      of: find.byWidgetPredicate(
        (w) => w is Semantics && w.properties.label == 'Account color',
      ),
      matching: find.byType(PiumaPressable),
    );
    await _tabTo(tester, color.at(2));
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await _settle(tester);
    expect(
      tester.getSemantics(color.at(2)).flagsCollection.isSelected,
      Tristate.isTrue,
    );
  });
}
