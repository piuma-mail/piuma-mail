import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/design/motion.dart';
import 'package:piuma_mail/design/theme.dart';
import 'package:piuma_mail/design/tokens.g.dart';
import 'package:piuma_mail/main.dart';
import 'package:piuma_mail/onboarding/add_account_screen.dart';
import 'package:piuma_mail/widgets/chip.dart';
import 'package:piuma_mail/widgets/segments.dart';
import 'package:piuma_mail/widgets/switch.dart';

/// WCAG's contrast between two opaque colors.
double _contrast(Color a, Color b) {
  final x = a.computeLuminance() + 0.05, y = b.computeLuminance() + 0.05;
  return x > y ? x / y : y / x;
}

void main() {
  testWidgets('switches, segments and chips take a tap on 48 pixels', (
    tester,
  ) async {
    var taps = 0;
    await tester.pumpWidget(
      PiumaApp(
        home: (_, _) => Scaffold(
          body: Column(
            children: [
              PiumaSwitch(
                value: false,
                label: 'switch',
                onChanged: (_) => taps++,
              ),
              PiumaSegments(
                label: 'segments',
                items: [
                  ('on', true, () => taps++),
                  ('off', false, () => taps++),
                ],
              ),
              PiumaChip(
                label: 'chip',
                selected: false,
                onChanged: (_) => taps++,
              ),
              ProtocolPicker(jmap: false, onChanged: (_) => taps++),
              ProtocolPicker(
                jmap: false,
                phone: true,
                onChanged: (_) => taps++,
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final all = find.byType(PiumaPressable);
    expect(all, findsNWidgets(8));
    for (var i = 0; i < 8; i++) {
      final box = tester.getRect(all.at(i));
      final reason = '$i: ${box.size}';
      expect(box.height, greaterThanOrEqualTo(48), reason: reason);
      expect(box.width, greaterThanOrEqualTo(48), reason: reason);
      // Its very edge counts, above and below what is drawn.
      taps = 0;
      await tester.tapAt(box.topCenter + const Offset(0, 1));
      await tester.tapAt(box.bottomCenter - const Offset(0, 1));
      expect(taps, 2, reason: reason);
    }
    // Drawn as small as before.
    expect(tester.getSize(find.byType(AnimatedContainer).first).height, 26);
  });

  for (final (name, c) in [
    ('light', PiumaColors.light),
    ('dark', PiumaColors.dark),
  ]) {
    test('a switch that is off, and the focus ring, show in $name', () {
      for (final under in [c.surface, c.bg]) {
        expect(_contrast(c.switchOff, under), greaterThanOrEqualTo(3));
        expect(_contrast(c.focus, under), greaterThanOrEqualTo(3));
      }
      // Its knob too.
      expect(
        _contrast(c.switchOff, const Color(0xFFFFFFFF)),
        greaterThanOrEqualTo(3),
      );
    });
  }

  test('initials read on every account color', () {
    for (final color in PiumaAccountColors.all) {
      expect(
        _contrast(inkOn(color), color),
        greaterThanOrEqualTo(4.5),
        reason: '$color',
      );
    }
    expect(inkOn(const Color(0xFFFFE08A)), isNot(const Color(0xFFFFFFFF)));
    expect(inkOn(const Color(0xFF10204A)), const Color(0xFFFFFFFF));
  });
}
