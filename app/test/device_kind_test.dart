import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/mail/device_kind.dart';

void main() {
  tearDown(() => debugDefaultTargetPlatformOverride = null);

  test('a phone, a tablet or a computer, by the screen', () {
    for (final touch in [TargetPlatform.android, TargetPlatform.iOS]) {
      debugDefaultTargetPlatformOverride = touch;
      expect(deviceKind(const Size(412, 915)), 'phone');
      // Turned on its side a phone is still one.
      expect(deviceKind(const Size(932, 430)), 'phone');
      expect(deviceKind(const Size(599, 960)), 'phone');
      expect(deviceKind(const Size(600, 960)), 'tablet');
      expect(deviceKind(const Size(1180, 820)), 'tablet');
    }
    for (final desk in [
      TargetPlatform.linux,
      TargetPlatform.macOS,
      TargetPlatform.windows,
    ]) {
      debugDefaultTargetPlatformOverride = desk;
      expect(deviceKind(const Size(1440, 900)), 'laptop');
      expect(deviceKind(const Size(412, 915)), 'laptop');
    }
    debugDefaultTargetPlatformOverride = null;
  });

  testWidgets('asked for nothing, it measures the screen', (tester) async {
    // The test's own: 800 × 600.
    expect(deviceKind(), 'tablet');
  });
}
